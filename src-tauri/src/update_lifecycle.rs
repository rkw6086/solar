//! One atomic admission gate for native installation and application exit.
//! Downloads do not hold this gate; replacing the installed app does.
use std::sync::{
    Arc, LazyLock,
    atomic::{AtomicU8, Ordering},
};

const RUNNING: u8 = 0;
const INSTALLING: u8 = 1;
const QUITTING: u8 = 2;

static LIFECYCLE: LazyLock<Arc<Lifecycle>> = LazyLock::new(|| Arc::new(Lifecycle::new()));

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum QuitAction {
    /// This request admitted quitting and should start the ordinary drain.
    StartDrain,
    /// Quitting or a designated restart was already admitted.
    ExitNow,
    /// Native replacement owns the gate; the application must stay alive.
    HoldForInstaller,
}

struct Lifecycle {
    state: AtomicU8,
}

impl Lifecycle {
    fn new() -> Self {
        Self {
            state: AtomicU8::new(RUNNING),
        }
    }

    fn try_begin_install(self: &Arc<Self>) -> Result<NativeInstallGuard, String> {
        match self
            .state
            .compare_exchange(RUNNING, INSTALLING, Ordering::SeqCst, Ordering::SeqCst)
        {
            Ok(_) => Ok(NativeInstallGuard {
                lifecycle: Arc::clone(self),
            }),
            Err(INSTALLING) => Err("Solar is already installing an update.".into()),
            Err(_) => Err("Solar is closing. Reopen it before installing an update.".into()),
        }
    }

    fn request_quit(&self) -> QuitAction {
        // One compare-and-exchange orders competing quit/install requests.
        // There is no separate check which can race with installer admission.
        match self
            .state
            .compare_exchange(RUNNING, QUITTING, Ordering::SeqCst, Ordering::SeqCst)
        {
            Ok(_) => QuitAction::StartDrain,
            Err(INSTALLING) => QuitAction::HoldForInstaller,
            Err(_) => QuitAction::ExitNow,
        }
    }

    fn begin_restart(&self) {
        // A designated restart follows installation or its recovery flow.
        // Guard drop must not undo this transition.
        self.state.store(QUITTING, Ordering::SeqCst);
    }
}

/// Owns native replacement even if the async caller stops awaiting its worker.
/// Move it into the blocking installer; return it with the result so normal
/// callers can retain it until the designated restart has been admitted.
#[must_use = "Keep the guard alive until native installation and restart handoff finish"]
pub(crate) struct NativeInstallGuard {
    lifecycle: Arc<Lifecycle>,
}

impl Drop for NativeInstallGuard {
    fn drop(&mut self) {
        let _ = self.lifecycle.state.compare_exchange(
            INSTALLING,
            RUNNING,
            Ordering::SeqCst,
            Ordering::SeqCst,
        );
    }
}

pub(crate) fn try_begin_install() -> Result<NativeInstallGuard, String> {
    LIFECYCLE.try_begin_install()
}

pub(crate) fn request_quit() -> QuitAction {
    LIFECYCLE.request_quit()
}

pub(crate) fn begin_restart() {
    LIFECYCLE.begin_restart();
}

pub(crate) fn is_quitting() -> bool {
    LIFECYCLE.state.load(Ordering::SeqCst) == QUITTING
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn updater_lifecycle_install_wins_before_quit() {
        let lifecycle = Arc::new(Lifecycle::new());
        let guard = lifecycle.try_begin_install().unwrap();
        let quitting = Arc::clone(&lifecycle);
        assert_eq!(
            std::thread::spawn(move || quitting.request_quit())
                .join()
                .unwrap(),
            QuitAction::HoldForInstaller
        );
        assert_eq!(lifecycle.state.load(Ordering::SeqCst), INSTALLING);
        assert!(lifecycle.try_begin_install().is_err());

        drop(guard);
        assert_eq!(lifecycle.state.load(Ordering::SeqCst), RUNNING);
        assert_eq!(lifecycle.request_quit(), QuitAction::StartDrain);
        assert_eq!(lifecycle.request_quit(), QuitAction::ExitNow);
    }

    #[test]
    fn updater_lifecycle_quit_wins_before_install() {
        let lifecycle = Arc::new(Lifecycle::new());
        assert_eq!(lifecycle.request_quit(), QuitAction::StartDrain);
        let installing = Arc::clone(&lifecycle);
        assert!(
            std::thread::spawn(move || installing.try_begin_install().is_err())
                .join()
                .unwrap()
        );
        assert_eq!(lifecycle.state.load(Ordering::SeqCst), QUITTING);
        assert_eq!(lifecycle.request_quit(), QuitAction::ExitNow);
    }

    #[test]
    fn updater_lifecycle_guard_drop_preserves_designated_restart() {
        let lifecycle = Arc::new(Lifecycle::new());
        let guard = lifecycle.try_begin_install().unwrap();
        lifecycle.begin_restart();
        drop(guard);
        assert_eq!(lifecycle.state.load(Ordering::SeqCst), QUITTING);
        assert_eq!(lifecycle.request_quit(), QuitAction::ExitNow);
        assert!(lifecycle.try_begin_install().is_err());
    }

    #[test]
    fn updater_lifecycle_worker_keeps_admission_until_guard_drops() {
        // Deterministic barriers exercise a guard moved into a worker after its
        // initiating caller has relinquished ownership; no timing sleeps.
        let lifecycle = Arc::new(Lifecycle::new());
        let guard = lifecycle.try_begin_install().unwrap();
        let (ready_tx, ready_rx) = mpsc::channel();
        let (finish_tx, finish_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let _guard = guard;
            ready_tx.send(()).unwrap();
            finish_rx.recv().unwrap();
        });
        ready_rx.recv().unwrap();
        assert_eq!(lifecycle.request_quit(), QuitAction::HoldForInstaller);
        assert!(lifecycle.try_begin_install().is_err());
        finish_tx.send(()).unwrap();
        worker.join().unwrap();
        assert_eq!(lifecycle.request_quit(), QuitAction::StartDrain);
    }

    #[test]
    fn updater_lifecycle_panicking_worker_releases_installation() {
        let lifecycle = Arc::new(Lifecycle::new());
        let guard = lifecycle.try_begin_install().unwrap();
        assert!(
            std::thread::spawn(move || {
                let _guard = guard;
                panic!("synthetic installer failure");
            })
            .join()
            .is_err()
        );
        let recovered = lifecycle.try_begin_install().unwrap();
        drop(recovered);
        assert_eq!(lifecycle.state.load(Ordering::SeqCst), RUNNING);
    }

    #[tokio::test]
    async fn updater_lifecycle_cancelling_waiter_does_not_release_running_worker() {
        let lifecycle = Arc::new(Lifecycle::new());
        let guard = lifecycle.try_begin_install().unwrap();
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (finish_tx, finish_rx) = mpsc::channel();
        let (dropped_tx, dropped_rx) = tokio::sync::oneshot::channel();
        let waiter = tokio::spawn(async move {
            tokio::task::spawn_blocking(move || {
                let guard = guard;
                started_tx.send(()).unwrap();
                finish_rx.recv().unwrap();
                drop(guard);
                dropped_tx.send(()).unwrap();
            })
            .await
            .unwrap();
        });
        started_rx.await.unwrap();
        waiter.abort();
        assert!(waiter.await.unwrap_err().is_cancelled());
        assert_eq!(lifecycle.state.load(Ordering::SeqCst), INSTALLING);
        assert_eq!(lifecycle.request_quit(), QuitAction::HoldForInstaller);
        assert!(lifecycle.try_begin_install().is_err());

        finish_tx.send(()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), dropped_rx)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(lifecycle.request_quit(), QuitAction::StartDrain);
    }
}
