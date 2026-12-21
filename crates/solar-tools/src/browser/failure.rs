//! Keep renderer messages, URLs and input out of tool failures. Only local,
//! well-known messages and their category can reach a client or diagnostics.
use std::{collections::HashMap, sync::LazyLock};

static MESSAGES: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("errors.json")).expect("valid built-in browser messages")
});

pub fn failure(code: &str) -> String {
    let code = if MESSAGES.contains_key(code) {
        code
    } else {
        "browser_failed"
    };
    format!("Browser [{code}] {}", MESSAGES[code])
}

/// Only accept an exact, locally generated failure when recording a category
/// or deciding whether a message can be forwarded to a paired user.
pub fn browser_failure_kind(error: &str) -> Option<&'static str> {
    let (code, text) = error.strip_prefix("Browser [")?.split_once("] ")?;
    let (&category, &message) = MESSAGES.get_key_value(code)?;
    (text == message).then_some(category)
}

pub(super) fn command_timeout(method: &str) -> String {
    failure(match method {
        "Page.navigate"
        | "Page.navigateToHistoryEntry"
        | "Page.reload"
        | "Solar.back"
        | "Solar.forward"
        | "Solar.reload" => "navigation_timeout",
        "Page.captureScreenshot" => "snapshot_timeout",
        _ => "renderer_timeout",
    })
}

pub(super) fn navigation_failure(reason: &str) -> String {
    failure(match reason {
        "net::ERR_NAME_NOT_RESOLVED" | "net::ERR_NAME_RESOLUTION_FAILED" => "navigation_dns",
        "net::ERR_CONNECTION_REFUSED"
        | "net::ERR_ADDRESS_UNREACHABLE"
        | "net::ERR_CONNECTION_CLOSED"
        | "net::ERR_CONNECTION_RESET"
        | "net::ERR_CONNECTION_FAILED" => "navigation_connection",
        "net::ERR_INTERNET_DISCONNECTED" => "navigation_offline",
        "net::ERR_TIMED_OUT" | "net::ERR_CONNECTION_TIMED_OUT" => "navigation_timeout",
        "net::ERR_TOO_MANY_REDIRECTS" => "navigation_redirect",
        "net::ERR_ABORTED" => "navigation_cancelled",
        e if e.starts_with("net::ERR_CERT_") => "navigation_certificate",
        e if e.starts_with("net::ERR_SSL_") => "navigation_tls",
        _ => "navigation_failed",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn timeouts_name_the_phase_without_reflecting_browser_data() {
        for (method, code) in [
            ("Page.navigate", "navigation_timeout"),
            ("Solar.reload", "navigation_timeout"),
            ("Page.captureScreenshot", "snapshot_timeout"),
            ("Runtime.evaluate", "renderer_timeout"),
            ("private input", "renderer_timeout"),
        ] {
            assert_eq!(browser_failure_kind(&command_timeout(method)), Some(code));
        }
    }
    #[test]
    fn browser_errors_only_relay_known_reasons() {
        for &code in MESSAGES.keys() {
            let message = failure(code);
            assert_eq!(browser_failure_kind(&message), Some(code));
            assert_eq!(browser_failure_kind(&format!("{message} private")), None);
        }
        assert_eq!(failure("private"), failure("browser_failed"));
        assert_eq!(
            navigation_failure("net::ERR_CERT_INVALID"),
            failure("navigation_certificate")
        );
        assert_eq!(navigation_failure("private"), failure("navigation_failed"));
        assert!(!failure("navigation_failed").contains("blocked"));
    }
}
