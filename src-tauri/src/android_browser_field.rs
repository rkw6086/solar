//! Android's Autofill Framework needs a native field. The input is requested by
//! an explicit user gesture, never by a page, a Sprite or a background task.
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, WebviewWindow};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Field {
    #[serde(skip_serializing)]
    id: String,
    origin: String,
    kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

impl Field {
    fn validate(&self) -> bool {
        let Ok(url) = url::Url::parse(&self.origin) else {
            return false;
        };
        url.scheme() == "https"
            && url.origin().ascii_serialization() == self.origin
            && self.origin.len() <= 300
            && !self.id.is_empty()
            && self.id.len() <= 128
            && matches!(
                self.kind.as_str(),
                "username"
                    | "password"
                    | "email"
                    | "otp"
                    | "text"
                    | "tel"
                    | "url"
                    | "search"
                    | "number"
            )
            && self.name.as_ref().is_none_or(|name| {
                name.len() <= 64
                    && name.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
            })
    }
}

#[tauri::command]
pub(crate) async fn android_browser_field(
    app: AppHandle,
    window: WebviewWindow,
    field: Field,
) -> Result<Option<String>, String> {
    if window.label() != "main" || !field.validate() {
        return Err("Select a field on a secure page first.".into());
    }
    #[cfg(target_os = "android")]
    {
        #[derive(Deserialize)]
        struct Entered {
            value: Option<String>,
        }
        let answer: Entered = crate::android_notifications::call(&app, "browserField", field)
            .await
            .map_err(|_| "Couldn’t open Android’s input field.")?;
        Ok(answer.value.filter(|v| !v.is_empty() && v.len() <= 8192))
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = app;
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_https_origins_and_simple_field_hints_reach_android() {
        let mut field = Field {
            id: "opaque".into(),
            kind: "password".into(),
            name: Some("login.pass".into()),
            origin: "https://example.org:8443".into(),
        };
        assert!(field.validate());
        assert!(serde_json::to_value(&field).unwrap().get("id").is_none());
        for invalid in [
            "https://example.org/login",
            "https://example.org?state=secret",
            "http://example.org",
            "https://user@example.org",
            "javascript:alert(1)",
        ] {
            field.origin = invalid.into();
            assert!(!field.validate());
        }
        field.origin = "https://example.org".into();
        field.name = Some("email\npassword".into());
        assert!(!field.validate());
    }
}
