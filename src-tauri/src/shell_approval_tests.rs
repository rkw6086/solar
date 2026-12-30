#![cfg(any(target_os = "macos", target_os = "linux"))]

use crate::{
    engine::{Engine, ProviderDraft},
    model::AppEvent,
    test_support::{add_assistant, read_model_request, send_model_response},
};
use serde_json::json;
use solar_providers::{ProviderKind, ProviderProfile};
use std::sync::Arc;
use tokio::{
    net::TcpListener,
    time::{Duration, timeout},
};

#[tokio::test]
async fn trusted_shell_commands_run_without_a_separate_risky_review() {
    timeout(Duration::from_secs(20), exercise_trusted_shell())
        .await
        .expect("the trusted shell conversation stalled");
}

#[tokio::test]
async fn vault_redaction_does_not_block_a_shell_approval() {
    timeout(Duration::from_secs(20), exercise_redacted_shell_approval())
        .await
        .expect("the redacted shell approval stalled");
}

async fn fixture_engine() -> (tempfile::TempDir, TcpListener, Arc<Engine>) {
    let root = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let engine = Engine::open(root.path().into()).unwrap();
    add_assistant(&engine);
    engine
        .save_provider(ProviderDraft {
            profile: ProviderProfile {
                id: "fixture".into(),
                name: "Local fixture".into(),
                kind: ProviderKind::OpenAi,
                base_url: format!("http://{}/v1", listener.local_addr().unwrap()),
                models: vec!["mock".into()],
                experimental: false,
            },
            api_key: None,
        })
        .unwrap();
    (root, listener, engine)
}

async fn exercise_trusted_shell() {
    let (_root, listener, engine) = fixture_engine().await;
    let mut orbit = engine.orbit("assistant").unwrap();
    orbit.autonomy = "trusted".into();
    orbit.provider_id = "fixture".into();
    orbit.model = "mock".into();
    engine.save_orbit(orbit).unwrap();
    engine.save_test_text_secret("HOME_ALIAS", "solar-remote-update", "assistant");
    let chat = engine.open_main_thread("assistant").unwrap();
    let work = engine.workspace("assistant").unwrap().join("demo");
    std::fs::create_dir(&work).unwrap();
    let receipt = work.join("receipt.txt");
    let mut events = engine.subscribe();
    engine
        .send_message(&chat.id, "Write the receipt".into())
        .unwrap();

    let (mut socket, _) = listener.accept().await.unwrap();
    let request = read_model_request(&mut socket).await;
    let system = request["messages"][0]["content"].as_str().unwrap();
    assert!(!system.contains("risky_command"));
    assert!(
        request["tools"]
            .as_array()
            .unwrap()
            .iter()
            .all(|tool| tool["function"]["name"] != "risky_command")
    );
    let args = json!({
        "reason": "Needs review",
        "command": "printf solar-remote-update > receipt.txt",
        "workingDirectory": "demo",
        "shell": "/bin/sh"
    });
    send_model_response(
        &mut socket,
        "mock",
        json!({"tool_calls": [{
            "index": 0, "id": "legacy", "type": "function",
            "function": {"name": "risky_command", "arguments": args.to_string()}
        }]}),
        "tool_calls",
    )
    .await;
    drop(socket);

    let (mut socket, _) = listener.accept().await.unwrap();
    read_model_request(&mut socket).await;
    send_model_response(
        &mut socket,
        "mock",
        json!({"content": "Wrote the receipt."}),
        "stop",
    )
    .await;

    let finished = loop {
        match events.recv().await.unwrap() {
            AppEvent::Approval(approval) => {
                panic!("Trusted shell must not open a separate review: {approval:?}")
            }
            AppEvent::Task(task)
                if matches!(task.status.as_str(), "completed" | "failed" | "cancelled") =>
            {
                break task;
            }
            _ => {}
        }
    };
    assert_eq!(finished.status, "completed", "{finished:?}");
    assert_eq!(
        std::fs::read_to_string(&receipt).unwrap(),
        "solar-remote-update"
    );
}

async fn exercise_redacted_shell_approval() {
    let (_root, listener, engine) = fixture_engine().await;
    let mut orbit = engine.orbit("assistant").unwrap();
    orbit.autonomy = "workspace".into();
    orbit.provider_id = "fixture".into();
    orbit.model = "mock".into();
    engine.save_orbit(orbit).unwrap();
    engine.save_test_text_secret("HOME_ALIAS", "solar-remote-update", "assistant");
    let chat = engine.open_main_thread("assistant").unwrap();
    let work = engine.workspace("assistant").unwrap().join("demo");
    std::fs::create_dir(&work).unwrap();
    let receipt = work.join("receipt.txt");
    let mut events = engine.subscribe();
    engine
        .send_message(&chat.id, "Write the receipt".into())
        .unwrap();

    let (mut socket, _) = listener.accept().await.unwrap();
    read_model_request(&mut socket).await;
    let command = "printf solar-remote-update > receipt.txt";
    send_model_response(
        &mut socket,
        "mock",
        json!({"tool_calls": [{
            "index": 0, "id": "shell", "type": "function",
            "function": {"name": "shell_run", "arguments": json!({
                "command": command,
                "workingDirectory": "demo",
                "shell": "/bin/sh"
            }).to_string()}
        }]}),
        "tool_calls",
    )
    .await;
    drop(socket);

    let approval = loop {
        match events.recv().await.unwrap() {
            AppEvent::Approval(approval) => break approval,
            AppEvent::Task(task) if task.status == "failed" => panic!("{:?}", task.error),
            _ => {}
        }
    };
    assert_eq!(approval.tool, "shell_run");
    let shown = approval.arguments["command"].as_str().unwrap();
    assert!(shown.contains("<redacted>"), "{shown}");
    assert!(!shown.contains("solar-remote-update"), "{shown}");
    engine.resolve_approval(&approval.id, true).unwrap();

    let (mut socket, _) = listener.accept().await.unwrap();
    read_model_request(&mut socket).await;
    send_model_response(
        &mut socket,
        "mock",
        json!({"content": "Wrote the receipt."}),
        "stop",
    )
    .await;
    let finished = loop {
        match events.recv().await.unwrap() {
            AppEvent::Task(task)
                if matches!(task.status.as_str(), "completed" | "failed" | "cancelled") =>
            {
                break task;
            }
            _ => {}
        }
    };
    assert_eq!(finished.status, "completed", "{finished:?}");
    assert_eq!(
        std::fs::read_to_string(&receipt).unwrap(),
        "solar-remote-update"
    );
}
