//! An explicit, one-use fill for the current manual viewer. No form values
//! or selectors are discoverable by the viewer or the Sprite's tools.
use super::{BrowserSession, failure};
use serde_json::{Value, json};

pub(super) struct Focus {
    pub(super) id: String,
    origin: String,
    document: String,
}

impl BrowserSession {
    pub(super) fn field_input_enabled(&self, document: &str, origin: &str) -> bool {
        origin.starts_with("https://")
            && self.pending.is_none()
            && self.approved.as_deref() != Some(document)
            && !self.declined.contains(document)
    }

    pub(super) async fn focused_field(
        &mut self,
        document: &str,
        origin: &str,
    ) -> Result<Option<(Focus, Value)>, String> {
        if !self.field_input_enabled(document, origin) {
            return Ok(None);
        }
        let id = uuid::Uuid::new_v4().to_string();
        let args = json!({"id": id, "origin": origin});
        let expression = format!("{}({args})", include_str!("field.js"));
        let metadata = self.evaluate_for_document(document, &expression).await?;
        let Some(field) = describe(&id, origin, &metadata) else {
            return Ok(None);
        };
        let focus = Focus {
            id,
            origin: origin.to_owned(),
            document: document.to_owned(),
        };
        Ok(Some((focus, json!({"field":field}))))
    }

    pub(super) async fn fill_field(
        &mut self,
        document: &str,
        origin: &str,
        focus: Focus,
        text: String,
    ) -> Result<Value, String> {
        if !self.field_input_enabled(document, origin)
            || focus.document != document
            || focus.origin != origin
        {
            return Err(failure("field_changed"));
        }
        if text.len() > 65_536 || text.contains('\0') {
            return Err(failure("invalid_request"));
        }
        let args = json!({"id":focus.id, "origin":origin, "text":text});
        let expression = format!("{}({args})", include_str!("field.js"));
        if self.evaluate_for_document(document, &expression).await? != true {
            return Err(failure("field_changed"));
        }
        Ok(json!({"filled":true}))
    }
}

// The native browser supplies the origin, Solar creates the token. Drop all
// page metadata except a known input kind and an optional short identifier.
fn describe(id: &str, origin: &str, metadata: &Value) -> Option<Value> {
    let kind = metadata["kind"].as_str()?;
    if !matches!(
        kind,
        "text" | "password" | "username" | "email" | "otp" | "tel" | "number" | "search" | "url"
    ) {
        return None;
    }
    let mut field = json!({"id":id, "origin":origin, "kind":kind});
    if let Some(name) = metadata["name"].as_str()
        && name.len() <= 64
        && name.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
    {
        field["name"] = json!(name);
    }
    Some(field)
}

// Intercept a reserved test domain in the disposable Chrome session before
// any network request. The page has a real HTTPS origin in Chromium. No
// trust store changes or exceptions to Solar's origin checks are needed.
#[cfg(all(test, unix))]
pub(super) async fn exercise_form(broker: &crate::ToolBroker, sprite: &str) {
    use super::BrowserInput::*;
    use base64::{Engine, engine::general_purpose::STANDARD};
    use std::time::Duration;
    use tokio::time::timeout;
    const ORIGIN: &str = "https://solar-field.test";
    let html = r#"<!doctype html>
        <link rel="icon" href="data:,">
        <form onsubmit="event.preventDefault();window.submitted=true">
          <input name="login.key" id="pw" type="password" value="already-filled">
          <input name="code" id="otp" autocomplete="one-time-code">
        </form><iframe srcdoc="<input>"></iframe>
        <script>window.inputs=0;pw.addEventListener('input',()=>window.inputs++);pw.focus();</script>"#;
    timeout(Duration::from_secs(10), async {
        let mut slot = broker.browser.existing(sprite).await.unwrap();
        let session = slot.session.as_mut().unwrap();
        session.call("Fetch.enable",json!({"patterns":[{"urlPattern":format!("{ORIGIN}/*")}]})).await.unwrap();
        session.next_id += 1;
        let message = json!({"id":session.next_id,"sessionId":session.session_id,
            "method":"Page.navigate","params":{"url":format!("{ORIGIN}/login")}});
        session.send(&message).await.unwrap();
        loop {
            let event = session.socket.receive().await.unwrap();
            if event["method"]=="Fetch.requestPaused" && event["sessionId"]==session.session_id {
                assert_eq!(event["params"]["request"]["url"], format!("{ORIGIN}/login"));
                session.call("Fetch.fulfillRequest",json!({
                    "requestId":event["params"]["requestId"],"responseCode":200,
                    "responseHeaders":[{"name":"Content-Type","value":"text/html"}],
                    "body":STANDARD.encode(html)
                })).await.unwrap();
                break;
            }
        }
        session.call("Fetch.disable",json!({})).await.unwrap();
        loop {
            if session.evaluate("location.origin==='https://solar-field.test' && document.activeElement===window.pw && document.readyState==='complete'").await == Ok(json!(true)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    }).await.expect("Synthetic secure form did not open");
    let (lease, frame) = broker.browser_take_over(sprite).await.unwrap().into_parts();
    let value = serde_json::to_value(frame).unwrap();
    assert_eq!(value["fieldInputEnabled"], true);
    let input = async |event| {
        broker
            .browser_input(sprite, &lease, value["documentId"].as_str().unwrap(), event)
            .await
    };
    let evaluate = async |script: &str| {
        let mut slot = broker.browser.existing(sprite).await.unwrap();
        slot.session
            .as_mut()
            .unwrap()
            .evaluate(script)
            .await
            .unwrap()
    };
    let target = input(FocusedField).await.unwrap();
    let fill = |field: &Value, origin: &str| FillField {
        field_id: field["field"]["id"].as_str().unwrap().into(),
        origin: origin.into(),
        text: "synthetic-selected".into(),
    };
    assert_eq!(target["field"]["kind"], "password");
    assert_eq!(target["field"]["name"], "login.key");
    assert_eq!(target["field"]["origin"], ORIGIN);
    assert!(!target.to_string().contains("already-filled"));
    assert_eq!(
        evaluate("!(Symbol.for('solar.manualField') in window)").await,
        true
    );
    broker.browser_frame(sprite, &lease).await.unwrap();
    assert_eq!(
        input(fill(&target, ORIGIN)).await.unwrap(),
        json!({"filled":true})
    );
    assert!(input(fill(&target, ORIGIN)).await.is_err());
    assert_eq!(
        evaluate("pw.value==='synthetic-selected' && inputs===1 && !window.submitted").await,
        true
    );
    let second = input(FocusedField).await.unwrap();
    assert!(input(fill(&second, "https://wrong.test")).await.is_err());
    let third = input(FocusedField).await.unwrap();
    evaluate("otp.focus();true").await;
    assert!(input(fill(&third, ORIGIN)).await.is_err());
    let code = input(FocusedField).await.unwrap();
    assert_eq!(code["field"]["kind"], "otp");
    evaluate("otp.style.opacity=0;true").await;
    assert!(input(fill(&code, ORIGIN)).await.is_err());
    assert_eq!(input(FocusedField).await.unwrap(), Value::Null);
    evaluate(
        "document.querySelector('iframe').contentDocument.querySelector('input').focus();true",
    )
    .await;
    assert_eq!(input(FocusedField).await.unwrap(), Value::Null);
    evaluate("pw.focus();true").await;
    let fourth = input(FocusedField).await.unwrap();
    evaluate("const clone=pw.cloneNode();pw.replaceWith(clone);clone.focus();true").await;
    assert!(input(fill(&fourth, ORIGIN)).await.is_err());
    broker.browser_release(sprite, &lease).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_identity_is_never_chosen_by_the_page() {
        let id = "opaque";
        let origin = "https://trusted.test";
        let mut metadata = json!({"id":"wrong", "origin":"https://elsewhere.test", "kind":"password",
            "name":"login.key", "value":"secret", "label":"untrusted"});
        let expected = json!({"id":id,"origin":origin,"kind":"password","name":"login.key"});
        assert_eq!(describe(id, origin, &metadata), Some(expected));
        for name in ["", "1234", "a#b", "a\n", "α", &"a".repeat(65)] {
            metadata["name"] = json!(name);
            assert_eq!(
                describe(id, origin, &metadata),
                Some(json!({"id":id,"origin":origin,"kind":"password"}))
            );
        }
        metadata["kind"] = json!("file");
        assert!(describe(id, origin, &metadata).is_none());
        assert!(describe(id, origin, &Value::Null).is_none());
    }
}
