//! Presentation belongs to a human lease. A viewer can only show the Sprite's
//! own browser and resize its page, never name a host process, profile or window.
use super::{
    BrowserSession, NO_PAGE, Slot, ToolContext, browser_executable, failure, managed_subdirectory,
};
use serde_json::{Value, json};
use tokio::time::{Duration, timeout};

pub(super) fn desktop_available(context: &ToolContext) -> bool {
    // An X11/Wayland connection is an additional permission. Never inject one
    // into a filesystem-protected process or a container.
    context.local_access == crate::LocalAccess::UserAccount
        && (!cfg!(target_os = "linux")
            || ["DISPLAY", "WAYLAND_DISPLAY"]
                .iter()
                .any(|key| std::env::var_os(key).is_some_and(|s| !s.is_empty())))
}

pub(super) fn version(value: &Value) -> Option<String> {
    let number = value.as_str()?.rsplit('/').next()?;
    (!number.is_empty()
        && number.len() <= 48
        && number.bytes().all(|c| c.is_ascii_digit() || c == b'.'))
    .then(|| number.to_owned())
}

impl BrowserSession {
    pub(super) async fn resize(&mut self, width: u32, height: u32) -> Result<(), String> {
        if !(320..=2560).contains(&width) || !(240..=1600).contains(&height) {
            return Err(failure("invalid_request"));
        }
        if (width, height) != (self.width, self.height) {
            if self.session_id.is_empty() {
                self.call("Solar.resize", json!({ "width":width, "height":height }))
                    .await
                    .map(|_| ())
            } else {
                self.resize_chrome(width, height).await
            }
            .map_err(|_| failure("resize_unavailable"))?;
            self.viewport_revision += 1;
            self.width = width;
            self.height = height;
        }
        Ok(())
    }

    async fn present(&mut self, enabled: bool) -> Result<(), String> {
        #[cfg(test)]
        eprintln!(
            "Solar browser window request: enabled={enabled}, headed={}",
            self.headed
        );
        // A cancelled/ambiguous show must still count as visible at release.
        if enabled {
            self.foreground = true;
        }
        if self.session_id.is_empty() {
            self.call("Solar.setForeground", json!({"enabled":enabled}))
                .await
                .map(|_| ())
        } else {
            self.present_chrome(enabled).await
        }
        .map_err(|_| failure("foreground_unavailable"))?;
        self.viewport_revision += 1;
        self.foreground = enabled;
        Ok(())
    }
}

impl Slot {
    pub(super) async fn set_foreground(&mut self, enabled: bool) -> Result<(), String> {
        let session = self.session.as_mut().ok_or(NO_PAGE)?;
        if !session.can_present {
            return Err(failure("foreground_unavailable"));
        }
        if session.session_id.is_empty() || session.headed == enabled {
            return session.present(enabled).await;
        }
        let (width, height) = (session.width, session.height);
        if !enabled {
            session.present(false).await?;
        }

        let mut next = match self
            .alternate
            .take()
            .and_then(|mut saved| matches!(saved._child.try_wait(), Ok(None)).then_some(saved))
        {
            Some(saved) => saved,
            _ => {
                let context = self.context.as_ref().ok_or(NO_PAGE)?;
                if crate::shell_scope::fingerprint(context)? != session.scope {
                    return Err(failure("foreground_unavailable"));
                }
                let path = managed_subdirectory(
                    &context.data_directory,
                    if enabled {
                        "browser-foreground"
                    } else {
                        "browser"
                    },
                )?;
                BrowserSession::launch_executable(
                    &path,
                    context,
                    session.scope.clone(),
                    session.generation,
                    &browser_executable()?,
                    enabled,
                )
                .await
                .map_err(|_| failure("window_start_failed"))?
            }
        };
        next.resize(width, height).await?;
        if enabled {
            next.present(true).await?;
        }
        self.alternate = self.session.replace(next);
        Ok(())
    }

    // Leave the current document available for handback, even in a headed
    // profile. If the desktop refuses to hide it, drop the process instead.
    pub(super) async fn end_presentation(&mut self) {
        if let Some(session) = self.session.as_mut()
            && (session.foreground || session.headed)
            && !matches!(
                timeout(Duration::from_secs(4), session.present(false)).await,
                Ok(Ok(()))
            )
        {
            self.session = self.alternate.take();
        }
    }
}
