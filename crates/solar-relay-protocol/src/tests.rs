use super::*;

const RELAY: &str = "https://relay.example.net";

#[test]
fn signed_envelope_is_readable_only_by_its_destination() {
    let sender = Identity::generate(Role::Client);
    let recipient = Identity::generate(Role::Sprite);
    let unrelated = Identity::generate(Role::Sprite);
    let message = Payload::Chat {
        text: "private text".into(),
        conversation_id: None,
        attachments: vec![Attachment {
            name: "private.png".into(),
            data: URL_SAFE_NO_PAD.encode(b"private image"),
            media_type: Some("image/png".into()),
        }],
        attachment_transfers: Vec::new(),
    };

    let envelope = sender.seal(recipient.public(), RELAY, &message).unwrap();
    let wire = serde_json::to_string(&envelope).unwrap();
    assert!(!wire.contains("private"));
    let ciphertext = URL_SAFE_NO_PAD.decode(&envelope.ciphertext).unwrap();
    assert!(age::decrypt(&unrelated.encryption_secret, &ciphertext).is_err());
    assert!(age::decrypt(&sender.encryption_secret, &ciphertext).is_err());
    assert!(envelope.verify(sender.public(), RELAY).is_ok());
    assert_eq!(
        recipient.open(&envelope, sender.public(), RELAY).unwrap(),
        message
    );
    assert!(unrelated.open(&envelope, sender.public(), RELAY).is_err());
    assert!(
        recipient
            .open(&envelope, unrelated.public(), RELAY)
            .is_err()
    );
    assert!(
        recipient
            .open(&envelope, sender.public(), "https://other.test")
            .is_err()
    );

    let mut altered_recipient = envelope.clone();
    altered_recipient.to = unrelated.public().id.clone();
    assert!(altered_recipient.verify(sender.public(), RELAY).is_err());
    let mut altered_id = envelope.clone();
    altered_id.id = Uuid::new_v4().to_string();
    assert!(altered_id.verify(sender.public(), RELAY).is_err());
    let mut altered_ciphertext = envelope;
    altered_ciphertext.ciphertext.push('A');
    assert!(altered_ciphertext.verify(sender.public(), RELAY).is_err());
    altered_ciphertext.ciphertext = URL_SAFE_NO_PAD.encode(b"this is not an age encrypted file");
    altered_ciphertext.signature = sender.sign(&altered_ciphertext.signing_bytes(RELAY));
    assert!(matches!(
        altered_ciphertext.verify(sender.public(), RELAY),
        Err(Error::InvalidEnvelope)
    ));
}

#[test]
fn enrollment_authenticates_full_device_records_and_membership() {
    let owner = Identity::generate(Role::Owner);
    let sprite = Identity::generate(Role::Sprite);
    let substitute = Identity::generate(Role::Sprite);

    let mut claim = owner.claim("one-time-token".into(), RELAY).unwrap();
    assert!(claim.verify(RELAY).is_ok());
    assert!(sprite.claim("one-time-token".into(), RELAY).is_err());
    claim.token.push('X');
    assert!(claim.verify(RELAY).is_err());

    let member = owner
        .membership(sprite.public().clone(), true, 1, RELAY)
        .unwrap();
    let mut forged = member.clone();
    forged.device.recipient = substitute.public().recipient.clone();
    assert!(forged.verify(owner.public(), RELAY).is_err());
    let mut forged = member.clone();
    forged.active = false;
    assert!(forged.verify(owner.public(), RELAY).is_err());
    let revoke = owner
        .membership(sprite.public().clone(), false, 2, RELAY)
        .unwrap();
    assert!(revoke.verify(owner.public(), RELAY).is_ok());

    let mut roster = Roster {
        owner: owner.public().clone(),
        members: vec![member],
    };
    assert!(roster.verify(owner.public(), RELAY).is_ok());
    roster.members.push(revoke);
    assert!(roster.verify(owner.public(), RELAY).is_err());
}

#[test]
fn request_signature_is_bound_to_the_relay_path_method_body_and_time() {
    let sender = Identity::generate(Role::Client);
    let time = 1_800_000_000;
    let path = "/base/v1/messages?limit=2";
    let data = b"{\"example\":true}";
    let auth = sender.authorize(RELAY, "POST", path, data, time);
    let verify = |relay, method, path, body, now| {
        auth.verify(sender.public(), relay, method, path, body, now)
    };
    assert!(verify(RELAY, "POST", path, data, time).is_ok());
    assert!(verify("https://wrong.test", "POST", path, data, time).is_err());
    assert!(verify(RELAY, "GET", path, data, time).is_err());
    assert!(verify(RELAY, "POST", "/base/v1/messages?limit=3", data, time).is_err());
    assert!(verify(RELAY, "POST", path, b"{}", time).is_err());
    assert!(verify(RELAY, "POST", path, data, time + 120).is_ok());
    assert!(verify(RELAY, "POST", path, data, time + 121).is_err());
    assert!(verify(RELAY, "POST", path, data, time - 121).is_err());
}

#[test]
fn request_signing_frame_is_stable() {
    let request = RequestAuth {
        device: "device-a".into(),
        time: 1_800_000_000,
        nonce: "c1f52c45-4456-4f94-84ac-db22252cc765".into(),
        signature: String::new(),
    };
    let frame = request.signing_bytes(
        RELAY,
        "POST",
        "/v1/messages?limit=2",
        br#"{"example":true}"#,
    );
    assert_eq!(
        URL_SAFE_NO_PAD.encode(Sha256::digest(frame)),
        "I0cNakt7vhsk4YXlAGkak5wltGbgpP8uUPTmbLmayLE"
    );
}

#[test]
fn serialized_identity_keeps_the_corresponding_public_and_private_keys() {
    let identity = Identity::generate(Role::Sprite);
    let stored = serde_json::to_vec(&identity).unwrap();
    let loaded: Identity = serde_json::from_slice(&stored).unwrap();
    assert!(loaded.validate().is_ok());
    assert_eq!(identity.public(), loaded.public());
    let owner = Identity::generate(Role::Owner);
    let envelope = owner.seal(loaded.public(), RELAY, &Payload::Ping).unwrap();
    assert_eq!(
        loaded.open(&envelope, owner.public(), RELAY).unwrap(),
        Payload::Ping
    );

    let mut altered = loaded;
    altered.public.recipient = owner.public().recipient.clone();
    assert!(altered.validate().is_err());
}

#[test]
fn payload_wire_uses_camel_case_and_defaults_for_optional_inputs() {
    let chat: Payload = serde_json::from_str(r#"{"type":"chat","text":"Hello"}"#).unwrap();
    assert_eq!(
        chat,
        Payload::Chat {
            text: "Hello".into(),
            conversation_id: None,
            attachments: Vec::new(),
            attachment_transfers: Vec::new(),
        }
    );
    let result = Payload::ChatResult {
        request_id: "request".into(),
        conversation_id: None,
        text: "result".into(),
        error: None,
    };
    assert_eq!(
        serde_json::to_value(result).unwrap(),
        serde_json::json!({
            "type": "chatResult",
            "requestId": "request",
            "text": "result",
        })
    );
}
