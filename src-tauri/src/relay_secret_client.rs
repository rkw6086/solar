use super::{RelayRemote, require_main, sprite_call};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use solar_relay_protocol::{Payload, Role, SecretAction, SecretChange, SecretContent, SecretKind};
use tauri::{State, WebviewWindow};
use zeroize::Zeroizing;

const UNCONFIRMED: &str = "Solar couldn’t confirm the change. Refresh Secrets before trying again.";
const NO_CODE: &str = "Solar couldn’t get a current code. Try again.";
const NO_VALUE: &str =
    "Solar couldn’t read this secret. Refresh Secrets and check access on the host.";
const FILE_LIMIT: usize = 2 * 1024 * 1024;

// Never forward arbitrary text from the peer or a transport error into the
// editor. All messages are fixed strings and carry no secret or filename.
fn change_error(error: &str) -> &'static str {
    const SAFE: &[&str] = &[
        "Enter a valid Base32 setup key or a 30-second otpauth://totp/ link.",
        "A vault entry already uses that name.",
        "Use a name of up to 48 letters, numbers, or underscores, starting with a letter.",
        "This secret changed or is no longer available. Refresh Secrets and try again.",
        "Enter a text value of up to 64 KiB without null characters.",
        "Choose a non-empty vault file of 2 MiB or smaller.",
        "Choose a file with an ordinary filename.",
        "Enter a new value or file for this vault entry.",
        "Solar's secrets vault can hold up to 128 entries.",
        "This Sprite is unavailable on this Relay.",
    ];
    SAFE.iter()
        .copied()
        .find(|s| *s == error)
        .unwrap_or(UNCONFIRMED)
}

async fn request(
    remote: &RelayRemote,
    host_id: &str,
    sprite_id: &str,
    action: SecretAction,
) -> Result<Payload, String> {
    let (session, peer) = remote.target(host_id, sprite_id).await?;
    if session.is_team(&peer.id, sprite_id) || (peer.role == Role::Sprite && peer.id != sprite_id) {
        return Err("This Sprite is unavailable on this Relay.".into());
    }
    sprite_call(
        &session,
        &peer,
        sprite_id,
        Payload::Secret {
            sprite_id: sprite_id.into(),
            expires_at: chrono::Utc::now().timestamp() + 30,
            action,
        },
    )
    .await
}

#[tauri::command]
pub(crate) async fn relay_remote_change_secret(
    window: WebviewWindow,
    remote: State<'_, RelayRemote>,
    host_id: String,
    sprite_id: String,
    change: SecretChange,
) -> Result<(), String> {
    require_main(&window)?;
    let reply = request(
        &remote,
        &host_id,
        &sprite_id,
        SecretAction::Change(Box::new(change)),
    )
    .await
    .map_err(|e| change_error(&e))?;
    match reply {
        Payload::SecretResult {
            sprite_id: actual,
            code: None,
            ..
        } if actual == sprite_id => Ok(()),
        _ => Err(UNCONFIRMED.into()),
    }
}

fn current_code(reply: Payload, expected: &str, now: i64) -> Result<String, String> {
    match reply {
        Payload::SecretResult {
            sprite_id,
            code: Some(mut code),
            ..
        } if sprite_id == expected
            && code.expires_at == (now / 30 + 1) * 30
            && matches!(code.value.len(), 6 | 8)
            && code.value.bytes().all(|b| b.is_ascii_digit()) =>
        {
            Ok(std::mem::take(&mut code.value))
        }
        _ => Err(NO_CODE.into()),
    }
}

#[tauri::command]
pub(crate) async fn relay_remote_secret_code(
    window: WebviewWindow,
    remote: State<'_, RelayRemote>,
    host_id: String,
    sprite_id: String,
    secret_id: String,
    revision: String,
) -> Result<String, String> {
    require_main(&window)?;
    let reply = request(
        &remote,
        &host_id,
        &sprite_id,
        SecretAction::Code {
            id: secret_id,
            revision,
        },
    )
    .await
    .map_err(|_| NO_CODE)?;
    current_code(reply, &sprite_id, chrono::Utc::now().timestamp())
}

// Correlate against the exact card the user opened, in addition to the
// authenticated sender and request ID checked by the mailbox.
fn checked_content(
    reply: Payload,
    target: &str,
    expected_id: &str,
    expected_revision: &str,
) -> Result<SecretContent, String> {
    match reply {
        Payload::SecretValue {
            sprite_id,
            id,
            revision,
            content,
            ..
        } if sprite_id == target && id == expected_id && revision == expected_revision => {
            Ok(content)
        }
        _ => Err(NO_VALUE.into()),
    }
}

async fn read(
    remote: &RelayRemote,
    host_id: &str,
    sprite_id: &str,
    secret_id: String,
    revision: String,
    kind: SecretKind,
) -> Result<SecretContent, String> {
    let action = SecretAction::Reveal {
        id: secret_id.clone(),
        revision: revision.clone(),
        kind,
    };
    let reply = request(remote, host_id, sprite_id, action)
        .await
        .map_err(|_| NO_VALUE)?;
    checked_content(reply, sprite_id, &secret_id, &revision)
}

fn text_value(mut content: SecretContent, kind: SecretKind) -> Result<String, String> {
    match (kind, &mut content) {
        (SecretKind::Password, SecretContent::Password { value })
        | (SecretKind::Text, SecretContent::Text { value })
            if !value.is_empty() && value.len() <= 64 * 1024 && !value.contains('\0') =>
        {
            Ok(std::mem::take(value))
        }
        _ => Err(NO_VALUE.into()),
    }
}

fn file_bytes(content: &SecretContent) -> Result<(&str, Zeroizing<Vec<u8>>), String> {
    let SecretContent::File { name, data } = content else {
        return Err(NO_VALUE.into());
    };
    if !super::valid_filename(name) || name.contains(':') || data.len() > FILE_LIMIT.div_ceil(3) * 4
    {
        return Err(NO_VALUE.into());
    }
    let bytes = Zeroizing::new(STANDARD.decode(data).map_err(|_| NO_VALUE)?);
    if bytes.is_empty() || bytes.len() > FILE_LIMIT {
        return Err(NO_VALUE.into());
    }
    Ok((name, bytes))
}

#[tauri::command]
pub(crate) async fn relay_remote_reveal_secret(
    window: WebviewWindow,
    remote: State<'_, RelayRemote>,
    host_id: String,
    sprite_id: String,
    secret_id: String,
    revision: String,
    kind: SecretKind,
) -> Result<String, String> {
    require_main(&window)?;
    if !matches!(kind, SecretKind::Text | SecretKind::Password) {
        return Err(NO_VALUE.into());
    }
    let content = read(&remote, &host_id, &sprite_id, secret_id, revision, kind).await?;
    text_value(content, kind)
}

#[tauri::command]
pub(crate) async fn relay_remote_download_secret(
    window: WebviewWindow,
    remote: State<'_, RelayRemote>,
    host_id: String,
    sprite_id: String,
    secret_id: String,
    revision: String,
) -> Result<bool, String> {
    require_main(&window)?;
    let content = read(
        &remote,
        &host_id,
        &sprite_id,
        secret_id,
        revision,
        SecretKind::File,
    )
    .await?;
    let (name, bytes) = file_bytes(&content)?;
    crate::secret_download::save(&window, name, &bytes).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use solar_relay_protocol::SecretCode;

    #[test]
    fn a_value_is_bound_to_the_selected_sprite_card_revision_and_type() {
        let sample = "private fixture";
        let response = || Payload::SecretValue {
            request_id: "test".into(),
            sprite_id: "sprite".into(),
            id: "entry".into(),
            revision: "fresh".into(),
            content: SecretContent::Password {
                value: sample.into(),
            },
        };
        let get = || checked_content(response(), "sprite", "entry", "fresh").unwrap();
        assert_eq!(text_value(get(), SecretKind::Password).unwrap(), sample);
        for kind in [SecretKind::Text, SecretKind::File, SecretKind::Otp] {
            assert_eq!(text_value(get(), kind).unwrap_err(), NO_VALUE);
        }
        assert!(file_bytes(&get()).is_err());
        for (sprite, id, revision) in [
            ("other", "entry", "fresh"),
            ("sprite", "other", "fresh"),
            ("sprite", "entry", "stale"),
        ] {
            assert_eq!(
                checked_content(response(), sprite, id, revision).unwrap_err(),
                NO_VALUE
            );
        }
    }

    #[test]
    fn download_accepts_only_bounded_files_with_a_safe_basename() {
        let file = |name: &str, data: &str| SecretContent::File {
            name: name.into(),
            data: data.into(),
        };
        let binary = b"synthetic\0\xff";
        let encoded = STANDARD.encode(binary);
        let accepted = file("key.txt", &encoded);
        let (name, bytes) = file_bytes(&accepted).unwrap();
        assert_eq!(name, "key.txt");
        assert_eq!(bytes.as_slice(), binary);
        for name in ["", "..", "bad\nname", "C:foo", "a\\b", "../key.txt"] {
            assert!(file_bytes(&file(name, &encoded)).is_err());
        }
        for data in [
            String::new(),
            "invalid%".into(),
            STANDARD.encode(vec![0; FILE_LIMIT + 1]),
        ] {
            assert!(file_bytes(&file("key.txt", &data)).is_err());
        }
    }

    #[test]
    fn accepts_only_current_codes_for_the_expected_sprite() {
        let reply = |value: &str| Payload::SecretResult {
            request_id: "test".into(),
            sprite_id: "one".into(),
            code: Some(SecretCode {
                value: value.into(),
                expires_at: 120,
            }),
        };
        assert_eq!(current_code(reply("001234"), "one", 119).unwrap(), "001234");
        for (name, now, code) in [
            ("one", 120, "123456"),
            ("one", 89, "123456"),
            ("two", 119, "123456"),
            ("one", 119, "hidden"),
        ] {
            assert_eq!(current_code(reply(code), name, now).unwrap_err(), NO_CODE);
        }
        assert_eq!(change_error("unexpected sensitive error"), UNCONFIRMED);
    }
}
