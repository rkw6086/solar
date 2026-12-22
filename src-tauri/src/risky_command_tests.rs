#![cfg(any(target_os = "macos", target_os = "linux"))]

use crate::{
    engine::{Engine, ProviderDraft},
    model::AppEvent,
    test_support::{add_assistant, read_model_request, send_model_response},
};
use serde_json::json;
use solar_providers::{ProviderKind, ProviderProfile};
use tokio::{
    net::TcpListener,
    time::{Duration, timeout},
};

#[tokio::test]
async fn trusted_sprite_needs_one_human_review_per_risky_command_and_stops_on_denial() {
    timeout(Duration::from_secs(20), exercise_command_review())
        .await
        .expect("the approval conversation stalled");
}

async fn exercise_command_review() {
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
    let mut sprite = engine.orbit("assistant").unwrap();
    sprite.autonomy = "trusted".into();
    sprite.provider_id = "fixture".into();
    sprite.model = "mock".into();
    engine.save_orbit(sprite).unwrap();
    let chat = engine.open_main_thread("assistant").unwrap();
    let work = engine.workspace("assistant").unwrap().join("demo");
    std::fs::create_dir(&work).unwrap();
    let receipt = work.join("receipt.txt");
    std::fs::write(&receipt, "").unwrap();
    let mut events = engine.subscribe();
    let task = engine
        .send_message(&chat.id, "Review these two writes".into())
        .unwrap();

    // Even a Trusted command earlier in the batch cannot run alongside
    // a review. The provider can resubmit the risky action on its own.
    let (mut socket, _) = listener.accept().await.unwrap();
    read_model_request(&mut socket).await;
    let mixed = json!({"tool_calls": [
        {"index":0,"id":"ordinary","type":"function","function":{
            "name":"shell_run","arguments":json!({"command":"printf extra >> demo/receipt.txt"}).to_string()
        }},
        {"index":1,"id":"review","type":"function","function":{
            "name":"risky_command","arguments":json!({"command":"printf skipped","reason":"Needs review"}).to_string()
        }}
    ]});
    send_model_response(&mut socket, "mock", mixed, "tool_calls").await;
    drop(socket);
    for (value, allow, before) in [("first", true, ""), ("second", false, "first")] {
        let (mut socket, _) = listener.accept().await.unwrap();
        let request = read_model_request(&mut socket).await;
        let system = &request["messages"][0];
        assert_eq!(system["role"], "system");
        assert!(
            system["content"]
                .as_str()
                .unwrap()
                .contains("risky_command")
        );
        assert!(
            request["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| tool["function"]["name"] == "risky_command")
        );
        let args = json!({
            "reason": "This appends to an existing file.",
            "command": format!("printf {value} >> receipt.txt"),
            "workingDirectory": "demo", "shell": "/bin/sh"
        });
        let delta = json!({"tool_calls": [{
            "index": 0, "id": value, "type": "function",
            "function": {"name": "risky_command", "arguments": args.to_string()}
        }]});
        send_model_response(&mut socket, "mock", delta, "tool_calls").await;
        let approval = loop {
            match events.recv().await.unwrap() {
                AppEvent::Approval(approval) => break approval,
                AppEvent::Task(task) if task.status == "failed" => panic!("{:?}", task.error),
                _ => {}
            }
        };
        assert_eq!(approval.task_id, task.id);
        assert_eq!(approval.tool, "risky_command");
        assert_eq!(approval.arguments, args);
        // A legacy client has not shown the command. Reject its positive
        // decision without consuming the pending request.
        assert!(
            engine
                .resolve_reviewed_approval(&approval.id, true, false)
                .is_err()
        );
        assert_eq!(std::fs::read_to_string(&receipt).unwrap(), before);
        // Denial remains available even on a client with the legacy UI.
        let reviewed_command = allow;
        engine
            .resolve_reviewed_approval(&approval.id, allow, reviewed_command)
            .unwrap();
        assert!(
            engine
                .resolve_reviewed_approval(&approval.id, true, true)
                .is_err()
        );
    }
    let mut finish = async || loop {
        let event = tokio::select! {
            _ = listener.accept() => panic!("Unexpected model retry"),
            event = events.recv() => event.unwrap(),
        };
        match event {
            AppEvent::Approval(_) => panic!("Unexpected approval"),
            AppEvent::Task(task)
                if matches!(task.status.as_str(), "completed" | "failed" | "cancelled") =>
            {
                break task;
            }
            _ => {}
        }
    };
    assert!(
        finish()
            .await
            .error
            .unwrap()
            .contains("Risky command declined")
    );
    let statuses = engine
        .messages(&chat.id)
        .unwrap()
        .into_iter()
        .filter_map(|message| message.tool_activity.map(|activity| activity.status))
        .collect::<Vec<_>>();
    assert_eq!(statuses, ["completed", "denied"]);

    // A new user turn must see the refusal receipt, with no replay or dangling tool call.
    engine
        .send_message(&chat.id, "Report status only".into())
        .unwrap();
    let (mut socket, _) = listener.accept().await.unwrap();
    let request = read_model_request(&mut socket).await;
    let messages = request["messages"].as_array().unwrap();
    assert!(messages.iter().any(|m| m["role"] == "tool"
        && m["tool_call_id"] == "second"
        && m["content"].as_str().unwrap().contains("denied")));
    send_model_response(
        &mut socket,
        "mock",
        json!({"content":"One write completed."}),
        "stop",
    )
    .await;
    assert_eq!(finish().await.status, "completed");

    // Even if some text arrived, a provider stop must be distinct from
    // the human declining a Solar card. There is no command to approve.
    engine
        .send_message(&chat.id, "Provider stop fixture".into())
        .unwrap();
    let (mut socket, _) = listener.accept().await.unwrap();
    read_model_request(&mut socket).await;
    send_model_response(
        &mut socket,
        "mock",
        json!({"content":"Partial response."}),
        "content_filter",
    )
    .await;
    let stopped = finish().await;
    assert!(
        stopped
            .error
            .as_deref()
            .is_some_and(|message| message.contains("model provider")),
        "{stopped:?}"
    );
    assert_eq!(std::fs::read_to_string(receipt).unwrap(), "first");
}
