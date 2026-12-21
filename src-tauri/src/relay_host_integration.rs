use super::*;
use crate::engine::ProviderDraft;
use solar_providers::{ProviderKind, ProviderProfile};
use solar_relay_client::{Trust, active_device, journal::Receipt};
use solar_relay_protocol::Identity;
use std::{path::Path, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::{sleep, timeout},
};

const DOCUMENT_TEXT: &str = "Encrypted remote attachment fixture.";
const FILE_TEXT: &str = "The paired user approved this write.";
const MODEL_REPLY: &str = "The desktop Sprite completed this approved request.";

struct Fixture {
    host: RelayHost,
    owner: Relay,
    client: Relay,
    trust: Trust,
    owner_data: std::path::PathBuf,
    journal: Journal,
}

impl Fixture {
    async fn round_trip(&mut self, payload: Payload) -> Option<Payload> {
        let sent = self
            .client
            .identity
            .seal(
                self.owner.identity.public(),
                &self.client.audience,
                &payload,
            )
            .unwrap();
        self.client.post("/v1/messages", &sent).await.unwrap();

        let roster = self
            .owner
            .roster(&self.owner_data, &self.trust)
            .await
            .unwrap();
        let inbox = self.owner.inbox().await.unwrap();
        assert_eq!(inbox.len(), 1);
        let envelope = &inbox[0];
        assert_eq!(envelope.id, sent.id);
        let sender = active_device(&roster, &envelope.from).unwrap();
        assert_eq!(sender, self.client.identity.public());
        let request = self
            .owner
            .identity
            .open(envelope, sender, &self.owner.audience)
            .unwrap();
        assert!(matches!(
            self.journal.receive(envelope).unwrap(),
            Receipt::New
        ));
        let response = self
            .host
            .handle(
                &self.owner,
                sender,
                &envelope.id,
                request,
                &mut self.journal,
            )
            .await
            .unwrap_or_else(|error| {
                Some(Payload::ChatResult {
                    request_id: envelope.id.clone(),
                    conversation_id: None,
                    text: String::new(),
                    error: Some(error),
                })
            });
        let response = response.map(|payload| {
            self.owner
                .identity
                .seal(sender, &self.owner.audience, &payload)
                .unwrap()
        });
        self.journal
            .complete(&envelope.id, response.as_ref())
            .unwrap();
        self.owner.ack(&envelope.id).await.unwrap();
        assert!(matches!(
            self.journal.receive(envelope).unwrap(),
            Receipt::Complete
        ));

        if response.is_none() {
            return None;
        }
        let (_, queued) = self.journal.pending_after(0).unwrap().unwrap();
        self.owner.post("/v1/messages", &queued).await.unwrap();
        self.journal.sent(&queued.id).unwrap();
        let replies = self.client.inbox().await.unwrap();
        assert_eq!(replies.len(), 1);
        let response = self
            .client
            .identity
            .open(&replies[0], &self.trust.owner, &self.client.audience)
            .unwrap();
        self.client.ack(&replies[0].id).await.unwrap();
        assert_eq!(response.response_to(), Some(sent.id.as_str()));
        Some(response)
    }

    async fn status(&mut self, sprite_id: &str) -> Value {
        let reply = self
            .round_trip(target(
                sprite_id,
                Payload::Status {
                    conversation_id: None,
                    before: None,
                    limit: None,
                },
            ))
            .await;
        let Some(Payload::State { details, .. }) = reply else {
            panic!("expected scoped status, got {reply:?}");
        };
        details
    }
}

fn target(sprite_id: &str, payload: Payload) -> Payload {
    Payload::ForSprite {
        sprite_id: sprite_id.into(),
        payload: Box::new(payload),
    }
}

async fn read_model_request(stream: &mut TcpStream) -> Value {
    let mut data = Vec::new();
    let mut buffer = [0; 4096];
    let (body_start, body_len) = loop {
        assert!(data.len() < 1024 * 1024);
        if let Some(end) = data.windows(4).position(|slice| slice == b"\r\n\r\n") {
            let headers = std::str::from_utf8(&data[..end]).unwrap();
            assert!(headers.starts_with("POST /v1/chat/completions "));
            let body_len = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                })
                .unwrap();
            assert!(body_len < 1024 * 1024);
            break (end + 4, body_len);
        }
        let count = stream.read(&mut buffer).await.unwrap();
        assert_ne!(count, 0);
        data.extend_from_slice(&buffer[..count]);
    };
    while data.len() < body_start + body_len {
        let count = stream.read(&mut buffer).await.unwrap();
        assert_ne!(count, 0);
        data.extend_from_slice(&buffer[..count]);
    }
    serde_json::from_slice(&data[body_start..body_start + body_len]).unwrap()
}

async fn mock_model() -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        for completed in [false, true] {
            let (mut socket, _) = listener.accept().await.unwrap();
            let request = read_model_request(&mut socket).await;
            assert_eq!(request["model"], "desktop-fixture");
            let oracle = serde_json::to_string(&request["messages"]).unwrap();
            assert!(oracle.contains(DOCUMENT_TEXT));
            let (delta, finish_reason) = if completed {
                assert!(
                    request["messages"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|message| message["role"] == "tool")
                );
                (json!({"content": MODEL_REPLY}), "stop")
            } else {
                (
                    json!({"tool_calls": [{
                        "index": 0, "id": "write-fixture", "type": "function",
                        "function": {
                            "name": "files_write",
                            "arguments": json!({"path": "relay-test.txt", "content": FILE_TEXT}).to_string(),
                        },
                    }]}),
                    "tool_calls",
                )
            };
            let part = |delta: Value, finish: Option<&str>| {
                json!({
                    "id": "completion-fixture", "model": "desktop-fixture",
                    "choices": [{"index": 0, "delta": delta, "finish_reason": finish}],
                })
            };
            let body = format!(
                "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
                part(delta, None),
                part(json!({}), Some(finish_reason))
            );
            let headers = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len(),
            );
            socket.write_all(headers.as_bytes()).await.unwrap();
            socket.write_all(body.as_bytes()).await.unwrap();
        }
    });
    (endpoint, server)
}

async fn pair_fixture(root: &Path, engine: Arc<Engine>) -> Fixture {
    let audience = std::env::var("SOLAR_NATIVE_PAIRING_TEST_URL").unwrap();
    let parsed = url::Url::parse(&audience).unwrap();
    assert_eq!(parsed.scheme(), "https");
    assert!(matches!(parsed.host_str(), Some("localhost" | "127.0.0.1")));
    let token_path = std::env::var_os("SOLAR_NATIVE_PAIRING_TEST_TOKEN_FILE").unwrap();
    let token = std::fs::read_to_string(token_path).unwrap();
    let owner = Relay::new(
        Identity::generate(Role::Owner),
        audience.clone(),
        None,
        false,
    )
    .unwrap();
    owner.claim(token.trim().into()).await.unwrap();
    let trust = Trust {
        audience: audience.clone(),
        owner: owner.identity.public().clone(),
    };
    let client = Relay::new(Identity::generate(Role::Client), audience, None, false).unwrap();
    let approval = owner
        .identity
        .membership(client.identity.public().clone(), true, 1, &owner.audience)
        .unwrap();
    owner.post("/v1/members", &approval).await.unwrap();
    let owner_data = root.join("owner");
    std::fs::create_dir(&owner_data).unwrap();
    Fixture {
        host: RelayHost::new(engine).session_host(&owner.audience, true),
        owner,
        client,
        trust,
        owner_data,
        journal: Journal::open(&root.join("inbox.sqlite3")).unwrap(),
    }
}

#[tokio::test]
#[ignore = "requires a fresh loopback Relay with a trusted TLS certificate"]
async fn paired_client_discovers_and_controls_local_sprite_through_encrypted_relay() {
    // Includes the paired mailbox test with each vault type and stale-write checks.
    timeout(Duration::from_secs(110), async {
        let root = tempfile::tempdir().unwrap();
        let engine = Engine::open(root.path().join("engine")).unwrap();
        let (endpoint, model) = mock_model().await;
        engine
            .save_provider(ProviderDraft {
                profile: ProviderProfile {
                    id: "desktop-provider".into(),
                    name: "Mock model".into(),
                    kind: ProviderKind::OpenAi,
                    base_url: endpoint,
                    models: vec!["desktop-fixture".into()],
                    experimental: false,
                },
                api_key: None,
            })
            .unwrap();
        let mut alpha = super::tests::sprite("alpha");
        alpha.provider_id = "desktop-provider".into();
        alpha.model = "desktop-fixture".into();
        engine.save_orbit(alpha).unwrap();
        engine.save_orbit(super::tests::sprite("beta")).unwrap();
        let mut fixture = pair_fixture(root.path(), engine.clone()).await;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        exercise_terminal(&mut fixture, &engine).await;

        let Some(Payload::HostInventory { sprites, .. }) = fixture
            .round_trip(Payload::Discover {
                expires_at: chrono::Utc::now().timestamp() + 30,
            })
            .await
        else {
            panic!("expected the authenticated desktop inventory");
        };
        assert_eq!(
            sprites
                .iter()
                .map(|sprite| sprite.id.as_str())
                .collect::<Vec<_>>(),
            ["alpha", "beta"]
        );

        let upload = uuid::Uuid::new_v4().to_string();
        assert!(
            fixture
                .round_trip(target(
                    "alpha",
                    Payload::FilePart {
                        transfer_id: upload.clone(),
                        index: 0,
                        total: 1,
                        name: "notes.txt".into(),
                        data: BASE64_URL_SAFE_NO_PAD.encode(DOCUMENT_TEXT),
                    }
                ))
                .await
                .is_none()
        );
        let chat = Payload::Chat {
            text: "Please review the attachment and write the fixture.".into(),
            conversation_id: None,
            recipient_sprite_id: None,
            attachments: vec![],
            attachment_transfers: vec![upload],
        };
        let Some(Payload::ChatResult { error: Some(_), .. }) =
            fixture.round_trip(target("beta", chat.clone())).await
        else {
            panic!("the uploaded file must not cross the intended Sprite");
        };
        let Some(Payload::State { details, .. }) = fixture.round_trip(target("alpha", chat)).await
        else {
            panic!("expected a real desktop task");
        };
        assert_eq!(details["kind"], "chatAccepted");

        let approval = loop {
            let details = fixture.status("alpha").await;
            if let Some(id) = details["approvals"][0]["id"].as_str() {
                break id.to_owned();
            }
            sleep(Duration::from_millis(50)).await;
        };
        let written = engine.workspace("alpha").unwrap().join("relay-test.txt");
        assert!(
            !written.exists(),
            "the host must wait for the existing approval"
        );
        let Some(Payload::State { details, .. }) = fixture
            .round_trip(target(
                "alpha",
                Payload::Approval {
                    approval_id: approval,
                    allow: true,
                },
            ))
            .await
        else {
            panic!("expected an approval receipt");
        };
        assert_eq!(details["kind"], "approvalResolved");

        let status = loop {
            let details = fixture.status("alpha").await;
            if details["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .any(|task| task["status"] == "completed")
            {
                break details;
            }
            sleep(Duration::from_millis(50)).await;
        };
        model.await.unwrap();
        assert_eq!(std::fs::read_to_string(written).unwrap(), FILE_TEXT);
        let messages = status["messages"].as_array().unwrap();
        assert!(
            messages
                .iter()
                .any(|message| message["content"] == MODEL_REPLY)
        );
        let user = messages
            .iter()
            .find(|message| message["role"] == "user")
            .unwrap();
        let Some(Payload::File { name, data, .. }) = fixture
            .round_trip(target(
                "alpha",
                Payload::AttachmentRequest {
                    conversation_id: status["conversationId"].as_str().unwrap().into(),
                    attachment_id: user["attachments"][0]["id"].as_str().unwrap().into(),
                },
            ))
            .await
        else {
            panic!("expected an encrypted attachment download");
        };
        assert_eq!(name, "notes.txt");
        assert_eq!(
            BASE64_URL_SAFE_NO_PAD.decode(data).unwrap(),
            DOCUMENT_TEXT.as_bytes()
        );
        crate::relay_remote::verify_pairing_mailboxes(
            root.path(),
            fixture.owner,
            fixture.client,
            fixture.trust,
            fixture.host,
            &engine,
            "alpha",
        )
        .await;
        engine.shutdown_for_exit().await;
    })
    .await
    .expect("the isolated desktop Relay round trip should finish");
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn exercise_terminal(fixture: &mut Fixture, engine: &Arc<Engine>) {
    use crate::relay_sharing::set_terminal_access;
    use solar_relay_protocol::{TerminalAction, TerminalDirectory};

    let relay = fixture.owner.audience.clone();
    let host = fixture.owner.identity.public().id.clone();
    let send = |action| {
        target(
            "alpha",
            Payload::Terminal {
                expires_at: chrono::Utc::now().timestamp() + 25,
                action,
            },
        )
    };
    let open = TerminalAction::Open {
        cols: 80,
        rows: 24,
        directory: TerminalDirectory::Workspace,
    };
    let initial = fixture.status("alpha").await;
    assert_eq!(initial["terminalEnabled"], false);
    assert!(matches!(
        fixture.round_trip(send(open.clone())).await,
        Some(Payload::ChatResult { error: Some(_), .. })
    ));
    set_terminal_access(engine, &relay, true, &host, "alpha", true).unwrap();
    assert_eq!(fixture.status("alpha").await["terminalEnabled"], true);
    assert_eq!(fixture.status("beta").await["terminalEnabled"], false);
    let Some(Payload::State { details, .. }) = fixture.round_trip(send(open)).await else {
        panic!("terminal did not open")
    };
    assert_eq!(details["kind"], "terminal");
    let id = details["sessionId"].as_str().unwrap();
    use crate::relay_terminal::Access;
    let local = engine
        .terminal_action(
            "alpha",
            Access::Local,
            TerminalAction::Open {
                cols: 80,
                rows: 24,
                directory: TerminalDirectory::Home,
            },
        )
        .await
        .unwrap();
    let local_id = local["sessionId"].as_str().unwrap();
    let end_local = TerminalAction::Close {
        session_id: local_id.into(),
    };
    assert_ne!(local_id, id);
    assert!(matches!(
        fixture.round_trip(send(end_local.clone())).await,
        Some(Payload::ChatResult { error: Some(_), .. })
    ));
    engine
        .terminal_action("alpha", Access::Local, end_local)
        .await
        .unwrap();
    let mut cursor = 0;
    let mut output = Vec::new();
    for sequence in 1..=20 {
        let action = TerminalAction::Exchange {
            session_id: id.into(),
            cursor,
            sequence,
            cols: 80,
            rows: 24,
            input: if sequence == 1 {
                BASE64_STANDARD.encode(b"printf 'solar-%s-ok\\n' terminal\r")
            } else {
                String::new()
            },
        };
        let Some(Payload::State { details, .. }) = fixture.round_trip(send(action.clone())).await
        else {
            panic!("terminal exchange failed")
        };
        if sequence == 1 {
            assert!(matches!(
                fixture.round_trip(send(action)).await,
                Some(Payload::ChatResult { error: Some(_), .. })
            ));
        }
        cursor = details["cursor"].as_u64().unwrap();
        output.extend(
            BASE64_STANDARD
                .decode(details["output"].as_str().unwrap())
                .unwrap(),
        );
        if String::from_utf8_lossy(&output).contains("solar-terminal-ok") {
            break;
        }
        sleep(Duration::from_millis(100)).await;
    }
    assert!(String::from_utf8_lossy(&output).contains("solar-terminal-ok"));
    let close = TerminalAction::Close {
        session_id: id.into(),
    };
    // Neither a local caller nor a different verified device may take over the session.

    for access in [
        Access::Local,
        Access::Paired {
            relay: &relay,
            legacy: true,
            host: &host,
            device: "other",
            expires_at: chrono::Utc::now().timestamp() + 25,
        },
    ] {
        assert!(
            engine
                .terminal_action("alpha", access, close.clone())
                .await
                .is_err()
        );
    }
    set_terminal_access(engine, &relay, true, &host, "alpha", false).unwrap();
    set_terminal_access(engine, &relay, true, &host, "alpha", true).unwrap();
    assert!(matches!(
        fixture.round_trip(send(close)).await,
        Some(Payload::ChatResult { error: Some(_), .. })
    ));
    set_terminal_access(engine, &relay, true, &host, "alpha", false).unwrap();
    assert_eq!(
        fixture.status("alpha").await["messages"],
        initial["messages"]
    );
}
