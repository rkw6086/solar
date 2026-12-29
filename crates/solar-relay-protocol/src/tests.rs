use super::*;

const RELAY: &str = "https://relay.example.net";

#[test]
fn signed_envelope_is_readable_only_by_its_destination() {
    let sender = Identity::generate(Role::Client);
    let recipient = Identity::generate(Role::Orbit);
    let unrelated = Identity::generate(Role::Orbit);
    let message = Payload::Chat {
        text: "private text".into(),
        conversation_id: None,
        recipient_orbit_id: None,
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
    let orbit = Identity::generate(Role::Orbit);
    let substitute = Identity::generate(Role::Orbit);

    let mut claim = owner.claim("one-time-token".into(), RELAY).unwrap();
    assert!(claim.verify(RELAY).is_ok());
    assert!(orbit.claim("one-time-token".into(), RELAY).is_err());
    claim.token.push('X');
    assert!(claim.verify(RELAY).is_err());

    let member = owner
        .membership(orbit.public().clone(), true, 1, RELAY)
        .unwrap();
    let mut forged = member.clone();
    forged.device.recipient = substitute.public().recipient.clone();
    assert!(forged.verify(owner.public(), RELAY).is_err());
    let mut forged = member.clone();
    forged.active = false;
    assert!(forged.verify(owner.public(), RELAY).is_err());
    let revoke = owner
        .membership(orbit.public().clone(), false, 2, RELAY)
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
fn client_approvals_require_the_exact_request_and_active_issuer_chain() {
    let owner = Identity::generate(Role::Owner);
    let approver = Identity::generate(Role::Client);
    let next = Identity::generate(Role::Client);
    let applicant = Identity::generate(Role::Client);
    let now = 1_800_000_000;
    let owner_grant = owner
        .membership(approver.public().clone(), true, 1, RELAY)
        .unwrap();
    let next_request = next
        .pairing_request(&owner.public().id, RELAY, now)
        .unwrap();
    let next_grant = approver
        .delegated_membership(owner.public(), &owner_grant, &next_request, RELAY, now)
        .unwrap();
    let request = applicant
        .pairing_request(&owner.public().id, RELAY, now)
        .unwrap();
    let applicant_grant = next
        .delegated_membership(owner.public(), &next_grant, &request, RELAY, now)
        .unwrap();
    let mut roster = Roster {
        owner: owner.public().clone(),
        members: vec![
            owner_grant.clone(),
            next_grant.clone(),
            applicant_grant.clone(),
        ],
    };
    roster.verify(owner.public(), RELAY).unwrap();
    assert_eq!(roster.active_members().count(), 3);

    let result = PairingResult {
        owner: owner.public().clone(),
        expires_at: request.expires_at,
        status: PairingStatus::Approved,
        membership: Some(applicant_grant.clone()),
        issuer_chain: vec![next_grant, owner_grant],
    };
    assert_eq!(
        result.verify(&request, owner.public(), RELAY, now).unwrap(),
        Some(&applicant_grant)
    );
    let other_request = applicant
        .pairing_request(&owner.public().id, RELAY, now)
        .unwrap();
    assert!(
        result
            .verify(&other_request, owner.public(), RELAY, now)
            .is_err()
    );
    let mut forged = result.clone();
    forged.issuer_chain.swap(0, 1);
    assert!(forged.verify(&request, owner.public(), RELAY, now).is_err());
    forged.issuer_chain.pop();
    assert!(forged.verify(&request, owner.public(), RELAY, now).is_err());

    roster.members[0] = owner
        .membership(approver.public().clone(), false, 2, RELAY)
        .unwrap();
    roster.verify(owner.public(), RELAY).unwrap();
    assert_eq!(roster.active_members().count(), 0);
    roster.members[0] = owner
        .membership(approver.public().clone(), true, 3, RELAY)
        .unwrap();
    roster.verify(owner.public(), RELAY).unwrap();
    assert_eq!(roster.active_members().count(), 1);
    assert!(roster.active_device(&applicant.public().id).is_none());

    roster.members[2].revision = 2;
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
    let identity = Identity::generate(Role::Orbit);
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
            recipient_orbit_id: None,
            attachments: Vec::new(),
            attachment_transfers: Vec::new(),
        }
    );
    assert_eq!(
        serde_json::to_value(chat).unwrap(),
        serde_json::json!({"type": "chat", "text": "Hello"})
    );
    let addressed = Payload::Chat {
        text: "Please reply".into(),
        conversation_id: Some("team-id".into()),
        recipient_orbit_id: Some("orbit-id".into()),
        attachments: Vec::new(),
        attachment_transfers: Vec::new(),
    };
    let raw = serde_json::json!({
        "type": "chat", "text": "Please reply", "conversationId": "team-id", "recipientOrbitId": "orbit-id"
    });
    assert_eq!(serde_json::to_value(&addressed).unwrap(), raw);
    assert_eq!(serde_json::from_value::<Payload>(raw).unwrap(), addressed);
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

#[test]
fn pairing_links_share_one_https_format_without_exposing_claim_tokens_in_debug() {
    let owner = Identity::generate(Role::Owner);
    let owner_id = &owner.public().id;
    let token = URL_SAFE_NO_PAD.encode([17; 32]);
    let audience = "https://relay.example.net/solar/team";
    let owner_url = owner_link(audience, owner_id).unwrap();
    assert_eq!(owner_url, format!("{audience}/setup#owner={owner_id}"));
    assert_eq!(
        PairingLink::parse(&owner_url, false).unwrap(),
        PairingLink::Owner {
            audience: audience.into(),
            owner_id: owner_id.clone()
        }
    );
    let claim_url = claim_link(audience, &token).unwrap();
    let claim = PairingLink::parse(&claim_url, false).unwrap();
    assert_eq!(claim.audience(), audience);
    assert!(!format!("{claim:?}").contains(&token));
    assert_eq!(
        claim,
        PairingLink::Claim {
            audience: audience.into(),
            token
        }
    );
    assert_eq!(
        PairingLink::parse(" https://RELAY.example.net/solar/team/setup ", false).unwrap(),
        PairingLink::Relay {
            audience: audience.into()
        }
    );
    assert!(PairingLink::parse("http://localhost:8080", false).is_err());
    assert!(PairingLink::parse("http://[::1]:8080", true).is_ok());
    for invalid in [
        "http://relay.example.net",
        "https://user:pass@relay.example.net",
        "https://relay.example.net?token=unexpected",
        "https://relay.example.net/#unexpected=true",
        "https://relay.example.net/setup#claim=too-short",
        "https://relay.example.net/setup#owner=too-short",
    ] {
        assert!(PairingLink::parse(invalid, true).is_err(), "{invalid}");
    }
}

#[test]
fn pairing_request_proof_and_display_code_bind_the_owner_applicant_and_relay() {
    let owner = Identity::generate(Role::Owner);
    let other_owner = Identity::generate(Role::Owner);
    let client = Identity::generate(Role::Client);
    let now = 1_800_000_000;
    let request = client
        .pairing_request(&owner.public().id, RELAY, now)
        .unwrap();
    assert!(request.verify(owner.public(), RELAY, now).is_ok());
    let code = request.short_code(RELAY);
    assert_eq!(code, pairing_code(RELAY, owner.public(), &request));
    assert_eq!(code.len(), 19);
    assert_ne!(code, pairing_code(RELAY, other_owner.public(), &request));
    assert_ne!(code, request.short_code("https://untrusted.test"));
    assert!(request.verify(other_owner.public(), RELAY, now).is_err());
    assert!(
        request
            .verify(owner.public(), "https://untrusted.test", now)
            .is_err()
    );
    assert!(
        request
            .verify(owner.public(), RELAY, request.expires_at)
            .is_err()
    );

    let mut forged = request.clone();
    forged.id = Uuid::new_v4().to_string();
    assert_ne!(code, forged.short_code(RELAY));
    assert!(forged.verify(owner.public(), RELAY, now).is_err());
    let mut forged = request;
    forged.expires_at += 1;
    assert!(forged.verify(owner.public(), RELAY, now).is_err());
}

#[test]
fn pairing_approval_requires_the_pinned_owner_and_exact_applicant_certificate() {
    let owner = Identity::generate(Role::Owner);
    let other_owner = Identity::generate(Role::Owner);
    let client = Identity::generate(Role::Client);
    let other_client = Identity::generate(Role::Client);
    let now = 1_800_000_000;
    let discovery = PairingDiscovery {
        public_url: RELAY.into(),
        owner: Some(owner.public().clone()),
    };
    assert_eq!(
        discovery
            .verified_owner(RELAY, Some(&owner.public().id))
            .unwrap(),
        Some(owner.public())
    );
    assert!(
        discovery
            .verified_owner(RELAY, Some(&other_owner.public().id))
            .is_err()
    );
    let mut substituted = discovery;
    substituted.owner.as_mut().unwrap().recipient = other_owner.public().recipient.clone();
    assert!(
        substituted
            .verified_owner(RELAY, Some(&owner.public().id))
            .is_err()
    );

    let request = client
        .pairing_request(&owner.public().id, RELAY, now)
        .unwrap();
    let mut approval = PairingResult {
        issuer_chain: Vec::new(),
        owner: owner.public().clone(),
        expires_at: request.expires_at,
        status: PairingStatus::Approved,
        membership: Some(
            owner
                .membership(client.public().clone(), true, 1, RELAY)
                .unwrap(),
        ),
    };
    assert!(
        approval
            .verify(&request, owner.public(), RELAY, now)
            .unwrap()
            .is_some()
    );
    assert!(
        approval
            .verify(&request, other_owner.public(), RELAY, now)
            .is_err()
    );
    approval.membership = Some(
        owner
            .membership(other_client.public().clone(), true, 1, RELAY)
            .unwrap(),
    );
    assert!(
        approval
            .verify(&request, owner.public(), RELAY, now)
            .is_err()
    );
    approval.membership = Some(
        other_owner
            .membership(client.public().clone(), true, 1, RELAY)
            .unwrap(),
    );
    assert!(
        approval
            .verify(&request, owner.public(), RELAY, now)
            .is_err()
    );
}

#[test]
fn desktop_targets_use_existing_orbit_request_payloads_without_changing_headless_json() {
    let status = Payload::Status {
        conversation_id: None,
        before: None,
        limit: Some(24),
    };
    let plain = serde_json::json!({ "type": "status", "limit": 24 });
    assert_eq!(serde_json::to_value(&status).unwrap(), plain);

    let addressed = Payload::for_orbit("orbit-one".into(), status.clone()).unwrap();
    let wire = serde_json::to_value(&addressed).unwrap();
    assert_eq!(
        wire,
        serde_json::json!({
            "type": "forOrbit", "orbitId": "orbit-one", "payload": plain,
        })
    );
    let decoded: Payload = serde_json::from_value(wire).unwrap();
    assert_eq!(
        decoded.orbit_request().unwrap(),
        Some(("orbit-one", &status))
    );
    assert_eq!(status.orbit_request().unwrap(), None);
    assert!(Payload::for_orbit("../orbit-one".into(), Payload::Ping).is_err());
    assert!(Payload::for_orbit("orbit-two".into(), addressed.clone()).is_err());
    let invalid = Payload::ForOrbit {
        orbit_id: "orbit-two".into(),
        payload: Box::new(addressed),
    };
    assert!(invalid.orbit_request().is_err());
    assert!(Payload::for_orbit("orbit-one".into(), Payload::Discover { expires_at: 100 }).is_err());
}

#[test]
fn paired_hosts_encrypt_their_inventory_and_correlate_it_to_discovery() {
    let client = Identity::generate(Role::Client);
    let host = Identity::generate(Role::Owner);
    let outsider = Identity::generate(Role::Client);
    let request = client
        .seal(host.public(), RELAY, &Payload::Discover { expires_at: 100 })
        .unwrap();
    assert_eq!(
        host.open(&request, client.public(), RELAY).unwrap(),
        Payload::Discover { expires_at: 100 }
    );

    let inventory = Payload::HostInventory {
        request_id: request.id.clone(),
        host_name: "Example personal desktop".into(),
        version: "1.0.9".into(),
        orbits: vec![
            HostedOrbit {
                id: "orbit-one".into(),
                name: "Private research Orbit".into(),
                role: "Research".into(),
                color: "#aabbcc".into(),
                avatar_seed: "research".into(),
            },
            HostedOrbit {
                id: "orbit-two".into(),
                name: "Private notes Orbit".into(),
                role: "Notes".into(),
                color: "#ccbbdd".into(),
                avatar_seed: "notes".into(),
            },
        ],
    };
    let response = host.seal(client.public(), RELAY, &inventory).unwrap();
    let wire = serde_json::to_string(&response).unwrap();
    assert!(!wire.contains("Private research Orbit") && !wire.contains("Example personal desktop"));
    assert!(outsider.open(&response, host.public(), RELAY).is_err());
    let decoded = client.open(&response, host.public(), RELAY).unwrap();
    assert_eq!(decoded.response_to(), Some(request.id.as_str()));
    assert_eq!(decoded, inventory);
    assert_eq!(
        Payload::HostActivity {
            orbit_ids: vec!["orbit-one".into()]
        }
        .response_to(),
        None
    );
}

#[test]
fn a_full_push_is_encrypted_and_does_not_need_a_pending_request() {
    let host = Identity::generate(Role::Owner);
    let client = Identity::generate(Role::Client);
    let snapshot = Payload::HostSnapshot {
        host_name: "Example desktop".into(),
        version: "1.0.9".into(),
        orbits: Vec::new(),
        expires_at: 100,
    };
    let envelope = host.seal(client.public(), RELAY, &snapshot).unwrap();
    assert!(
        !serde_json::to_string(&envelope)
            .unwrap()
            .contains("Example desktop")
    );
    let decoded = client.open(&envelope, host.public(), RELAY).unwrap();
    assert_eq!(decoded.response_to(), None);
    assert_eq!(decoded, snapshot);
}

#[test]
fn attention_details_are_visible_only_to_the_intended_recipient() {
    let host = Identity::generate(Role::Owner);
    let viewer = Identity::generate(Role::Client);
    let outsider = Identity::generate(Role::Client);
    let notice = Payload::HostAttention {
        items: vec![RelayAttention {
            id: "approval:private-approval".into(),
            orbit: HostedOrbit {
                id: "private-orbit".into(),
                name: "Private Orbit".into(),
                role: "Helper".into(),
                color: "#8899aa".into(),
                avatar_seed: "private-seed".into(),
            },
            conversation_id: "private-thread".into(),
            kind: "approval".into(),
            title: "Private notice".into(),
            created_at: "2026-12-06T00:00:00Z".into(),
        }],
        approval_ids: Some(vec!["private-approval".into()]),
        sampled_at: 1_800_000_000_000,
    };
    let envelope = host.seal(viewer.public(), RELAY, &notice).unwrap();
    let wire = serde_json::to_string(&envelope).unwrap();
    assert!(!wire.contains("Private notice") && !wire.contains("private-thread"));
    assert!(outsider.open(&envelope, host.public(), RELAY).is_err());
    let decoded = viewer.open(&envelope, host.public(), RELAY).unwrap();
    assert_eq!(decoded.response_to(), None);
    assert_eq!(decoded, notice);
}

#[test]
fn worker_settings_are_direct_encrypted_requests_with_a_write_only_key() {
    let worker = Identity::generate(Role::Orbit);
    let secret = "test-only-orbit-credential";
    let draft: ContainerSettingsUpdate = serde_json::from_value(serde_json::json!({
        "name":"Nova","role":"Research","tasks":"","personality":"Kind","instructions":"Verify.",
        "color":"#8290bd","avatarSeed":null,"autonomy":"workspace","revision":"old",
        "baseUrl":"https://provider.example/v1", "providerKind":"litellm","model":"alpha",
        "connected":false,"apiKey":secret
    }))
    .unwrap();
    draft.validate().unwrap();
    let response = serde_json::to_string(&draft.settings).unwrap();
    assert!(!response.contains(secret) && !response.contains("apiKey"));
    let command = Payload::ContainerSettings {
        orbit_id: worker.public().id.clone(),
        expires_at: 100,
        update: Some(Box::new(draft)),
    };
    assert!(!format!("{command:?}").contains(secret));
    assert!(!command.is_orbit_request());
    assert!(Payload::for_orbit("desktop".into(), command.clone()).is_err());
    assert!(Payload::for_team("team".into(), command.clone()).is_err());
    for role in [Role::Owner, Role::Client] {
        let client = Identity::generate(role);
        let envelope = client.seal(worker.public(), RELAY, &command).unwrap();
        assert!(!serde_json::to_string(&envelope).unwrap().contains(secret));
        assert_eq!(
            worker.open(&envelope, client.public(), RELAY).unwrap(),
            command
        );
        assert!(
            Identity::generate(Role::Client)
                .open(&envelope, client.public(), RELAY)
                .is_err()
        );
    }
}

#[test]
fn a_revealed_value_is_a_private_response_and_cannot_be_routed_as_an_action() {
    let viewer = Identity::generate(Role::Client);
    let host = Identity::generate(Role::Owner);
    let request = Payload::Secret {
        orbit_id: "one".into(),
        expires_at: 30,
        action: SecretAction::Reveal {
            id: "entry".into(),
            revision: "current".into(),
            kind: SecretKind::File,
        },
    };
    assert!(Payload::for_team("team".into(), request.clone()).is_err());
    let request = Payload::for_orbit("one".into(), request).unwrap();
    let envelope = viewer.seal(host.public(), RELAY, &request).unwrap();
    assert_eq!(
        host.open(&envelope, viewer.public(), RELAY).unwrap(),
        request
    );
    for content in [
        SecretContent::Password {
            value: "private-fixture".into(),
        },
        SecretContent::Text {
            value: "private-fixture".into(),
        },
        SecretContent::File {
            name: "private-fixture.pem".into(),
            data: "private-fixture-contents".into(),
        },
    ] {
        let reply = Payload::SecretValue {
            request_id: envelope.id.clone(),
            orbit_id: "one".into(),
            id: "entry".into(),
            revision: "current".into(),
            content,
        };
        assert_eq!(reply.response_to(), Some(envelope.id.as_str()));
        assert!(!reply.is_orbit_request());
        assert!(!format!("{reply:?}").contains("private-fixture"));
        let sent = host.seal(viewer.public(), RELAY, &reply).unwrap();
        assert!(
            !serde_json::to_string(&sent)
                .unwrap()
                .contains("private-fixture")
        );
        assert_eq!(viewer.open(&sent, host.public(), RELAY).unwrap(), reply);
    }
}

#[test]
fn secret_changes_and_codes_stay_with_the_target_user_and_out_of_debug() {
    let client = Identity::generate(Role::Client);
    let host = Identity::generate(Role::Owner);
    let sample = "disposable-private-seed";
    let request = Payload::Secret {
        orbit_id: "one".into(),
        expires_at: 30,
        action: SecretAction::Change(Box::new(SecretChange::Save {
            id: None,
            revision: None,
            name: "KEY".into(),
            kind: SecretKind::Password,
            file_name: None,
            data_base64: None,
            value: Some(sample.into()),
        })),
    };
    assert!(Payload::for_team("team".into(), request.clone()).is_err());
    let request = Payload::for_orbit("one".into(), request).unwrap();
    assert!(!format!("{request:?}").contains(sample));
    let sent = client.seal(host.public(), RELAY, &request).unwrap();
    assert!(!serde_json::to_string(&sent).unwrap().contains(sample));
    assert_eq!(host.open(&sent, client.public(), RELAY).unwrap(), request);
    let reply = Payload::SecretResult {
        orbit_id: "one".into(),
        request_id: sent.id.clone(),
        code: Some(SecretCode {
            value: "818204".into(),
            expires_at: 30,
        }),
    };
    assert_eq!(reply.response_to(), Some(sent.id.as_str()));
    assert!(!format!("{reply:?}").contains("818204"));
    let sent = host.seal(client.public(), RELAY, &reply).unwrap();
    assert_eq!(client.open(&sent, host.public(), RELAY).unwrap(), reply);
    assert!(
        serde_json::from_value::<SecretChange>(serde_json::json!({
            "action":"save","kind":"text","name":"KEY","value":sample,"orbitIds":["other"]
        }))
        .is_err()
    );
}

#[test]
fn agent_role_is_distinct_and_cannot_claim_or_delegate() {
    let owner = Identity::generate(Role::Owner);
    let client = Identity::generate(Role::Client);
    let agent = Identity::generate(Role::Agent);
    assert!(Role::Agent.is_agent());
    assert!(!Role::Agent.is_user());
    assert!(!Role::Agent.is_orbit());
    assert!(Role::Owner.is_user() && Role::Client.is_user());
    assert!(agent.claim("one-time-token".into(), RELAY).is_err());
    let member = owner
        .membership(agent.public().clone(), true, 1, RELAY)
        .unwrap();
    assert!(member.verify(owner.public(), RELAY).is_ok());
    let request = agent
        .pairing_request(&owner.public().id, RELAY, 1_800_000_000)
        .unwrap();
    let issuer = owner
        .membership(client.public().clone(), true, 1, RELAY)
        .unwrap();
    assert!(
        agent
            .delegated_membership(owner.public(), &issuer, &request, RELAY, 1_800_000_000)
            .is_err()
    );
    let roster = Roster {
        owner: owner.public().clone(),
        members: vec![member, issuer],
    };
    assert!(roster.verify(owner.public(), RELAY).is_ok());
    assert_eq!(
        roster
            .active_device(&agent.public().id)
            .map(|device| device.role),
        Some(Role::Agent)
    );
}

#[test]
fn renamed_clients_can_read_and_reply_to_a_sprite_era_host_without_changing_signatures() {
    let client = Identity::generate(Role::Client);
    let host = Identity::generate(Role::Owner);
    let request = client
        .seal(host.public(), RELAY, &Payload::Discover { expires_at: 100 })
        .unwrap();
    assert!(request.verify(client.public(), RELAY).is_ok());

    let inventory = Payload::HostInventory {
        request_id: request.id.clone(),
        host_name: "Studio Mac".into(),
        version: "1.0.9".into(),
        orbits: vec![
            HostedOrbit {
                id: "nova".into(),
                name: "Nova".into(),
                role: "Research".into(),
                color: "#aabbcc".into(),
                avatar_seed: "nova".into(),
            },
            HostedOrbit {
                id: "halo".into(),
                name: "Halo".into(),
                role: "Notes".into(),
                color: "#ccbbdd".into(),
                avatar_seed: "halo".into(),
            },
            HostedOrbit {
                id: "atlas".into(),
                name: "Atlas".into(),
                role: "Code".into(),
                color: "#ddeeff".into(),
                avatar_seed: "atlas".into(),
            },
        ],
    };
    let sprite_reply = host
        .seal_sprite(client.public(), RELAY, &inventory)
        .unwrap();
    assert!(sprite_reply.verify(host.public(), RELAY).is_ok());
    let (decoded, legacy) = client
        .open_dialect(&sprite_reply, host.public(), RELAY)
        .unwrap();
    assert!(legacy);
    assert_eq!(decoded, inventory);

    let chat = Payload::for_orbit(
        "nova".into(),
        Payload::Chat {
            text: "Hello from the phone".into(),
            conversation_id: None,
            recipient_orbit_id: None,
            attachments: vec![],
            attachment_transfers: vec![],
        },
    )
    .unwrap();
    let sprite_chat = client.seal_sprite(host.public(), RELAY, &chat).unwrap();
    assert!(sprite_chat.verify(client.public(), RELAY).is_ok());
    let (decoded, legacy) = host
        .open_dialect(&sprite_chat, client.public(), RELAY)
        .unwrap();
    assert!(legacy);
    assert_eq!(decoded, chat);

    let mut tampered = sprite_reply.clone();
    tampered.signature = request.signature.clone();
    assert!(client.open(&tampered, host.public(), RELAY).is_err());
}
