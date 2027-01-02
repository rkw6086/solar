#![cfg(not(target_os = "macos"))]
mod common;

use serde_json::{Value, json};
use solar_lib::{
    engine::{Engine, ProviderDraft},
    model::{BusyMessageMode, ChatDelivery, Memory, Project, Routine},
};
use solar_providers::{ProviderKind, ProviderProfile};
use std::{sync::Arc, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

async fn fixture(responses: Vec<String>) -> (String, tokio::task::JoinHandle<Vec<Value>>) {
    fixture_with_status(
        responses
            .into_iter()
            .map(|response| (200, response))
            .collect(),
    )
    .await
}

async fn fixture_with_status(
    responses: Vec<(u16, String)>,
) -> (String, tokio::task::JoinHandle<Vec<Value>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let mut requests = Vec::new();
        for (status, response) in responses {
            let (socket, request) = receive_request(&listener).await;
            requests.push(request);
            send_response(socket, status, &response).await;
        }
        requests
    });
    (format!("http://{address}/v1"), server)
}

async fn receive_request(listener: &tokio::net::TcpListener) -> (tokio::net::TcpStream, Value) {
    let (mut socket, _) = listener.accept().await.unwrap();
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 4096];
    let (header_end, length) = loop {
        let count = socket.read(&mut buffer).await.unwrap();
        assert!(count > 0);
        bytes.extend_from_slice(&buffer[..count]);
        if let Some(end) = bytes.windows(4).position(|s| s == b"\r\n\r\n") {
            let header = String::from_utf8_lossy(&bytes[..end]);
            let length = header
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|s| s.trim().parse::<usize>().unwrap())
                })
                .unwrap();
            break (end + 4, length);
        }
    };
    while bytes.len() < header_end + length {
        let count = socket.read(&mut buffer).await.unwrap();
        assert!(count > 0);
        bytes.extend_from_slice(&buffer[..count]);
    }
    let request = serde_json::from_slice(&bytes[header_end..header_end + length]).unwrap();
    (socket, request)
}

async fn send_response(mut socket: tokio::net::TcpStream, status: u16, response: &str) {
    let wire = format!(
        "HTTP/1.1 {status} Test\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        response.len(),
        response
    );
    socket.write_all(wire.as_bytes()).await.unwrap();
}

fn response(delta: Value, reason: &str) -> String {
    let chunk = json!({"id":"fixture","object":"chat.completion.chunk","created":1,"model":"test-model","choices":[{"index":0,"delta":delta,"finish_reason":null}]});
    let end = json!({"id":"fixture","object":"chat.completion.chunk","created":1,"model":"test-model","choices":[{"index":0,"delta":{},"finish_reason":reason}]});
    format!("data: {chunk}\n\ndata: {end}\n\ndata: [DONE]\n\n")
}

async fn configure(engine: &Arc<Engine>, base_url: String, ask: bool) {
    engine
        .save_provider(ProviderDraft {
            profile: ProviderProfile {
                id: "fixture".into(),
                name: "Local fixture".into(),
                kind: ProviderKind::OpenAi,
                base_url,
                models: vec!["test-model".into()],
                experimental: false,
            },
            api_key: Some("fixture-key".into()),
        })
        .unwrap();
    let mut orbit = engine.orbit("assistant").unwrap();
    orbit.provider_id = "fixture".into();
    orbit.model = "test-model".into();
    orbit.autonomy = if ask { "ask" } else { "workspace" }.into();
    engine.save_orbit(orbit).unwrap();
}

async fn finished(engine: &Arc<Engine>, task_id: &str) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let task = engine
                .bootstrap()
                .unwrap()
                .tasks
                .into_iter()
                .find(|t| t.id == task_id)
                .unwrap();
            if task.status == "completed" {
                break;
            }
            assert!(
                !["failed", "cancelled"].contains(&task.status.as_str()),
                "task failed: {:?}",
                task.error
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("task must complete");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn shell_uses_account_access_while_only_assigned_projects_are_advertised() {
    let directory = tempfile::tempdir().unwrap();
    let projects = tempfile::tempdir().unwrap();
    let allowed = projects.path().join("allowed");
    let unassigned = projects.path().join("unassigned");
    std::fs::create_dir(&allowed).unwrap();
    std::fs::create_dir(&unassigned).unwrap();
    std::fs::write(unassigned.join("existing.txt"), "unassigned project marker").unwrap();
    std::fs::write(allowed.join("visible.txt"), "allowed project marker").unwrap();
    let command = "cat ../unassigned/existing.txt && printf changed > ../unassigned/existing.txt && \
                   cat visible.txt && printf changed > allowed-output.txt";
    let call = json!({"role":"assistant","tool_calls":[{"index":0,"id":"scope-shell","type":"function","function":{"name":"shell_run","arguments":json!({
        "command":command, "workingDirectory":allowed,
    }).to_string()}}]});
    let (url, server) = fixture(vec![
        response(call, "tool_calls"),
        response(
            json!({"content":"Used the supplied working directory."}),
            "stop",
        ),
    ])
    .await;
    let engine = Engine::open(directory.path().into()).unwrap();
    common::add_assistant(&engine);
    configure(&engine, url, false).await;
    for (id, path) in [("allowed", &allowed), ("unassigned", &unassigned)] {
        engine
            .save_project(Project {
                git_url: None,
                git_identity: None,
                id: id.into(),
                name: id.into(),
                directory: path.to_string_lossy().into(),
                description: String::new(),
            })
            .unwrap();
    }
    let mut orbit = engine.orbit("assistant").unwrap();
    orbit.autonomy = "trusted".into();
    orbit.project_ids = vec!["allowed".into()];
    engine.save_orbit(orbit).unwrap();
    let chat = engine
        .create_conversation(
            vec!["assistant".into()],
            "assistant".into(),
            "Project scope".into(),
            None,
        )
        .unwrap();
    let task = engine
        .send_message(
            &chat.id,
            "Read the requested files and record the results.".into(),
        )
        .unwrap();
    finished(&engine, &task.id).await;
    let messages = engine.messages(&chat.id).unwrap();
    let activity = messages
        .iter()
        .find_map(|message| message.tool_activity.as_ref())
        .unwrap();
    assert_eq!(activity.exit_code, Some(0), "{}", activity.output);
    assert!(activity.output.contains("allowed project marker"));
    assert!(activity.output.contains("unassigned project marker"));
    assert_eq!(
        std::fs::read_to_string(unassigned.join("existing.txt")).unwrap(),
        "changed"
    );
    assert_eq!(
        std::fs::read_to_string(allowed.join("allowed-output.txt")).unwrap(),
        "changed"
    );
    let requests = tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
    let prompt = requests[0]["messages"].to_string();
    assert!(prompt.contains("projects/allowed"));
    assert!(
        !prompt.contains("projects/unassigned")
            && !prompt.contains(&unassigned.display().to_string())
    );
    let feedback = tool_result(&requests[1], "scope-shell");
    assert!(
        feedback.contains("allowed project marker")
            && feedback.contains("unassigned project marker")
    );
    engine.shutdown().await;
}

#[tokio::test]
async fn shell_activity_streams_then_finishes_with_incremental_git_changes() {
    let directory = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let initialized = tokio::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(project.path())
        .status()
        .await
        .unwrap();
    assert!(initialized.success());
    std::fs::write(project.path().join("note.txt"), "existing user edit\n").unwrap();
    // A large unrelated file exceeds the preview budget on both calls.
    std::fs::File::create(project.path().join("large.bin"))
        .unwrap()
        .set_len(33 * 1024 * 1024)
        .unwrap();
    let call = json!({"role":"assistant","tool_calls":[{"index":0,"id":"live-shell","type":"function","function":{"name":"shell_run","arguments":json!({
        "command":"echo 'starting work'; sleep 1; echo 'updated by tool' > note.txt; echo 'done'",
        "workingDirectory":project.path(),
    }).to_string()}}]});
    let read = json!({"role":"assistant","tool_calls":[{"index":0,"id":"read-shell","type":"function","function":{"name":"shell_run","arguments":json!({
        "command":"cat note.txt",
        "workingDirectory":project.path(),
    }).to_string()}}]});
    let (url, server) = fixture(vec![
        response(call, "tool_calls"),
        response(read, "tool_calls"),
        response(json!({"content":"Updated the note."}), "stop"),
    ])
    .await;
    let engine = Engine::open(directory.path().into()).unwrap();
    common::add_assistant(&engine);
    configure(&engine, url, false).await;
    engine
        .save_project(Project {
            git_url: None,
            git_identity: None,
            id: "live-project".into(),
            name: "Live project".into(),
            directory: project.path().to_string_lossy().into(),
            description: String::new(),
        })
        .unwrap();
    let mut orbit = engine.orbit("assistant").unwrap();
    orbit.autonomy = "trusted".into();
    orbit.project_ids.push("live-project".into());
    engine.save_orbit(orbit).unwrap();
    let chat = engine
        .create_conversation(
            vec!["assistant".into()],
            "assistant".into(),
            "Live tool".into(),
            None,
        )
        .unwrap();
    let task = engine
        .send_message(&chat.id, "Update the note.".into())
        .unwrap();
    let running_id = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let messages = engine.messages(&chat.id).unwrap();
            if let Some(message) = messages.iter().find(|message| {
                message.tool_activity.as_ref().is_some_and(|activity| {
                    activity.status == "running" && activity.output.contains("starting work")
                })
            }) {
                break message.id.clone();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    finished(&engine, &task.id).await;
    let messages = engine.messages(&chat.id).unwrap();
    let activities: Vec<_> = messages
        .iter()
        .filter(|message| message.tool_activity.is_some())
        .collect();
    assert_eq!(activities.len(), 2);
    assert_eq!(activities[0].id, running_id);
    let activity = activities[0].tool_activity.as_ref().unwrap();
    assert_eq!(activity.status, "completed");
    assert_eq!(activity.exit_code, Some(0));
    assert!(activity.output.contains("starting work\ndone"));
    assert_eq!(activity.diffs.len(), 1);
    assert!(activity.diffs_partial);
    assert!(activity.diffs[0].path.ends_with("note.txt"));
    assert!(activity.diffs[0].patch.contains("-existing user edit"));
    assert!(activity.diffs[0].patch.contains("+updated by tool"));
    let read = activities[1].tool_activity.as_ref().unwrap();
    assert_eq!(read.exit_code, Some(0));
    assert!(read.output.contains("updated by tool"));
    assert!(read.diffs.is_empty());
    assert!(!read.diffs_partial);
    let requests = tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
    let tool_result = requests[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "tool")
        .unwrap();
    assert!(tool_result.to_string().contains("exitCode"));
    assert!(!tool_result.to_string().contains("toolActivity"));
    engine.shutdown().await;
}

#[tokio::test]
async fn selected_model_expands_raw_profile_on_create_and_edit_before_chat() {
    let initial_instructions = "GENERATION_ONE_OBSOLETE_PROMPT";
    let updated_instructions = "GENERATION_TWO_LIVE_PROMPT";
    let (url, server) = fixture(vec![
        response(
            json!({"content":json!({
                "role":"Research companion",
                "instructions":initial_instructions,
            }).to_string()}),
            "stop",
        ),
        response(
            json!({"content":json!({
                "role":"Suggested science specialty",
                "instructions":updated_instructions,
            }).to_string()}),
            "stop",
        ),
        response(json!({"content":"Ready to review your evidence."}), "stop"),
    ])
    .await;
    let directory = tempfile::tempdir().unwrap();
    let engine = Engine::open(directory.path().into()).unwrap();
    common::add_assistant(&engine);
    configure(&engine, url, false).await;
    let mut provider = engine.provider("fixture").unwrap();
    provider.models.push("edited-model".into());
    engine
        .save_provider(ProviderDraft {
            profile: provider,
            api_key: None,
        })
        .unwrap();

    let mut draft = engine.orbit("assistant").unwrap();
    draft.id = "profile-expansion-fixture".into();
    draft.name = "Nova".into();
    draft.personality = "Quiet and practical".into();
    draft.tasks = "Compare public observatory research.".into();
    draft.instructions = "CLIENT_SUPPLIED_INITIAL_INSTRUCTIONS".into();
    let created = engine
        .create_orbit(draft.clone(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(created.tasks, draft.tasks);
    assert_eq!(created.instructions, initial_instructions);

    let mut edit = created;
    edit.name = "Aster".into();
    edit.role = "Science editor".into();
    edit.personality = "Warm, skeptical, and precise".into();
    edit.tasks = "Review laboratory evidence and cite reproducible findings.".into();
    edit.instructions = "CLIENT_SUPPLIED_STALE_INSTRUCTIONS".into();
    let updated = engine
        .update_orbit_profile(edit.clone(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(updated.name, edit.name);
    assert_eq!(updated.personality, edit.personality);
    assert_eq!(updated.role, edit.role);
    assert_eq!(updated.tasks, edit.tasks);
    assert_eq!(updated.model, "test-model");
    assert_eq!(updated.instructions, updated_instructions);
    let stored = engine.orbit(&edit.id).unwrap();
    assert_eq!(stored.instructions, updated_instructions);
    assert_eq!(stored.tasks, edit.tasks);

    let chat = engine
        .create_conversation(
            vec![edit.id.clone()],
            edit.id.clone(),
            "Edited profile".into(),
            None,
        )
        .unwrap();
    let task = engine
        .send_message(
            &chat.id,
            "Describe how you will review the evidence.".into(),
        )
        .unwrap();
    finished(&engine, &task.id).await;
    let requests = tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0]["model"], "test-model");
    assert_eq!(requests[1]["model"], "test-model");
    assert_eq!(requests[2]["model"], "test-model");
    for request in &requests[..2] {
        assert!(
            request.get("tools").is_none_or(|tools| {
                tools.is_null() || tools.as_array().is_some_and(Vec::is_empty)
            }),
            "profile expansion must not advertise executable tools"
        );
    }
    let creation_profile = requests[0]["messages"].to_string();
    assert!(creation_profile.contains(&draft.name));
    assert!(creation_profile.contains(&draft.personality));
    assert!(creation_profile.contains(&draft.tasks));
    assert!(!creation_profile.contains(&draft.instructions));
    let edit_profile = requests[1]["messages"].to_string();
    for value in [&edit.name, &edit.role, &edit.personality, &edit.tasks] {
        assert!(edit_profile.contains(value));
    }
    for obsolete in [initial_instructions, &draft.tasks, &edit.instructions] {
        assert!(!edit_profile.contains(obsolete));
    }
    let chat_prompt = requests[2]["messages"].to_string();
    assert!(chat_prompt.contains(updated_instructions));
    assert!(chat_prompt.contains(&edit.tasks));
    assert!(chat_prompt.contains(&edit.personality));
    assert!(!chat_prompt.contains(initial_instructions));
    assert!(!chat_prompt.contains(&draft.tasks));
    assert!(!chat_prompt.contains(&edit.instructions));
    assert!(requests[2]["tools"].as_array().is_some_and(|tools| {
        tools
            .iter()
            .any(|tool| tool["function"]["name"] == "shell_run")
    }));
    engine.shutdown().await;
}

#[tokio::test]
async fn normal_entrypoint_waits_for_approval_executes_tool_and_preserves_followup() {
    let call = json!({"role":"assistant","tool_calls":[{"index":0,"id":"call_memory","type":"function","function":{"name":"memory_save","arguments":"{\"content\":\"The demo color is blue\",\"shared\":false}"}}]});
    let (url, server) = fixture(vec![
        response(call, "tool_calls"),
        response(json!({"content":"Saved the color."}), "stop"),
        response(json!({"content":"The color is blue."}), "stop"),
    ])
    .await;
    let directory = tempfile::tempdir().unwrap();
    let engine = Engine::open(directory.path().into()).unwrap();
    common::add_assistant(&engine);
    configure(&engine, url, true).await;
    let chat = engine
        .create_conversation(
            vec!["assistant".into()],
            "assistant".into(),
            "Fixture".into(),
            None,
        )
        .unwrap();
    let first = engine
        .send_message(&chat.id, "Remember the demo color is blue.".into())
        .unwrap();
    let approval = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(approval) = engine.bootstrap().unwrap().approvals.first().cloned()
                && engine
                    .attention_items()
                    .unwrap()
                    .iter()
                    .any(|item| item.id == format!("approval:{}", approval.id))
            {
                break approval;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(engine.memories(Some("assistant"), None).unwrap().is_empty());
    assert_eq!(approval.tool, "memory_save");
    let alert = engine.attention_items().unwrap().remove(0);
    assert_eq!(alert.kind, "approval");
    assert_eq!(alert.title, "Review a memory before saving it.");
    assert_eq!(alert.task_id, first.id);
    assert_eq!(alert.conversation_id, chat.id);
    let desktop_state = serde_json::to_value(engine.bootstrap().unwrap()).unwrap();
    assert_eq!(desktop_state["sharingOrbitIds"], json!([]));
    assert_eq!(
        desktop_state["conversations"][0]["orbitIds"],
        json!(["assistant"])
    );
    assert_eq!(
        desktop_state["conversations"][0]["leadOrbitId"],
        "assistant"
    );
    for item in ["tasks", "approvals", "attentionItems"] {
        assert_eq!(desktop_state[item][0]["orbitId"], "assistant", "{item}");
    }
    engine.dismiss_attention(&alert.id).unwrap();
    assert!(engine.attention_items().unwrap().is_empty());
    // Start and finish the real HTTP requests on a running clock. Only the
    // user's time away from this pending approval needs to be simulated.
    tokio::time::pause();
    tokio::time::sleep(Duration::from_secs(61 * 60)).await;
    tokio::time::resume();
    let pending = engine.bootstrap().unwrap();
    assert!(pending.approvals.iter().any(|item| item.id == approval.id));
    assert!(
        pending
            .tasks
            .iter()
            .any(|task| task.id == first.id && task.status == "waiting")
    );
    assert!(engine.memories(Some("assistant"), None).unwrap().is_empty());
    engine.resolve_approval(&approval.id, true).unwrap();
    finished(&engine, &first.id).await;
    assert_eq!(engine.memories(Some("assistant"), None).unwrap().len(), 1);
    assert!(engine.memories(Some("qa"), None).unwrap().is_empty());
    let second = engine.send_message(&chat.id, "What color?".into()).unwrap();
    finished(&engine, &second.id).await;
    let requests = tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(requests.len(), 3);
    assert!(
        requests[1]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["role"] == "tool"
                && m["tool_call_id"] == "call_memory"
                && m["content"].to_string().contains("The demo color is blue"))
    );
    assert!(requests[2].to_string().contains("What color?"));
    assert!(requests[2].to_string().contains("Saved the color."));
    assert!(
        requests[0]
            .to_string()
            .contains("notification on a lock screen")
    );
    let state = engine.bootstrap().unwrap();
    assert_eq!(state.attention_items.len(), 1);
    assert_eq!(state.attention_items[0].title, "The color is blue.");
    assert!(
        state
            .conversations
            .iter()
            .find(|thread| thread.id == chat.id)
            .unwrap()
            .latest_assistant_at
            .is_some()
    );
    assert!(engine.bootstrap().unwrap().approvals.is_empty());
    engine.shutdown().await;
}

#[tokio::test]
async fn cancelling_an_approval_preserves_tool_pairs_for_queued_followup() {
    let call = json!({"role":"assistant","tool_calls":[{"index":0,"id":"cancelled_call","type":"function","function":{"name":"memory_save","arguments":"{\"content\":\"Do not save this\"}"}}]});
    let (url, server) = fixture(vec![
        response(call, "tool_calls"),
        response(json!({"content":"Continuing safely."}), "stop"),
    ])
    .await;
    let directory = tempfile::tempdir().unwrap();
    let engine = Engine::open(directory.path().into()).unwrap();
    common::add_assistant(&engine);
    configure(&engine, url, true).await;
    let chat = engine
        .create_conversation(
            vec!["assistant".into()],
            "assistant".into(),
            "Cancellation".into(),
            None,
        )
        .unwrap();
    let first = engine
        .send_message(&chat.id, "First request".into())
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if !engine.bootstrap().unwrap().approvals.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let second = engine
        .send_message(&chat.id, "Second request".into())
        .unwrap();
    engine.stop_task(&first.id).unwrap();
    finished(&engine, &second.id).await;
    let requests = tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
    let history = requests[1]["messages"].as_array().unwrap();
    assert!(
        history
            .iter()
            .any(|m| m["role"] == "tool" && m["tool_call_id"] == "cancelled_call")
    );
    // Rig can join the interruption notice and the queued follow-up into one
    // user turn. The request must still reach the model exactly once.
    assert_eq!(
        wire_user_text(&requests[1])
            .matches("Second request")
            .count(),
        1
    );
    assert!(engine.memories(Some("assistant"), None).unwrap().is_empty());
    assert!(engine.bootstrap().unwrap().approvals.is_empty());
    assert!(
        engine
            .attention_items()
            .unwrap()
            .iter()
            .all(|item| item.task_id != first.id),
        "cancelled tasks must not leave approval or completion alerts"
    );
    engine.shutdown().await;
}

#[tokio::test]
async fn denial_or_revoked_project_never_executes_in_a_rig_run() {
    for revoke in [false, true] {
        let call = json!({"role":"assistant","tool_calls":[{"index":0,"id":"denied-memory","type":"function","function":{"name":"memory_save","arguments":"{\"content\":\"Must not be saved\"}"}}]});
        let (url, server) = fixture(vec![
            response(call, "tool_calls"),
            response(json!({"content":"The action was not allowed."}), "stop"),
        ])
        .await;
        let directory = tempfile::tempdir().unwrap();
        let engine = Engine::open(directory.path().into()).unwrap();
        common::add_assistant(&engine);
        configure(&engine, url, true).await;
        let project_folder = tempfile::tempdir().unwrap();
        if revoke {
            engine
                .save_project(Project {
                    git_url: None,
                    git_identity: None,
                    id: "revoked-project".into(),
                    name: "Project".into(),
                    directory: project_folder.path().to_string_lossy().into(),
                    description: String::new(),
                })
                .unwrap();
            let mut orbit = engine.orbit("assistant").unwrap();
            orbit.project_ids = vec!["revoked-project".into()];
            engine.save_orbit(orbit).unwrap();
        }
        let chat = engine
            .create_conversation(
                vec!["assistant".into()],
                "assistant".into(),
                "Denied".into(),
                None,
            )
            .unwrap();
        let task = engine.send_message(&chat.id, "Save a fact".into()).unwrap();
        let approval = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(approval) = engine.bootstrap().unwrap().approvals.first().cloned() {
                    break approval;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        if revoke {
            let mut orbit = engine.orbit("assistant").unwrap();
            orbit.project_ids.clear();
            engine.save_orbit(orbit).unwrap();
        }
        if revoke {
            // Saving a less-permissive profile deliberately cancels active work.
            // A later request must see the interrupted call/result pair, not replay it.
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    if engine
                        .bootstrap()
                        .unwrap()
                        .tasks
                        .iter()
                        .any(|item| item.id == task.id && item.status == "cancelled")
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            let followup = engine
                .send_message(&chat.id, "Continue after the permission change".into())
                .unwrap();
            finished(&engine, &followup.id).await;
        } else {
            engine.resolve_approval(&approval.id, false).unwrap();
            finished(&engine, &task.id).await;
        }
        let requests = tokio::time::timeout(Duration::from_secs(2), server)
            .await
            .unwrap()
            .unwrap();
        let results: Vec<_> = requests[1]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|message| message["role"] == "tool")
            .collect();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0]["tool_call_id"], "denied-memory");
        let content = results[0]["content"].as_str().unwrap();
        assert!(if revoke {
            content.contains("not replayed")
        } else {
            content.contains("Permission")
        });
        assert!(engine.memories(Some("assistant"), None).unwrap().is_empty());
        assert!(engine.bootstrap().unwrap().approvals.is_empty());
        engine.shutdown().await;
    }
}

#[tokio::test]
async fn rig_retries_a_transient_model_failure_without_duplicating_the_request() {
    let (url, server) = fixture_with_status(vec![
        (503, "temporary upstream failure".into()),
        (
            200,
            response(json!({"content":"The request succeeded."}), "stop"),
        ),
    ])
    .await;
    let directory = tempfile::tempdir().unwrap();
    let engine = Engine::open(directory.path().into()).unwrap();
    common::add_assistant(&engine);
    configure(&engine, url, false).await;
    let mut provider = engine.provider("fixture").unwrap();
    provider.models = vec!["test-model".into(), "fallback-model".into()];
    engine
        .save_provider(ProviderDraft {
            profile: provider,
            api_key: None,
        })
        .unwrap();
    let ladder = engine.model_ladder_view().unwrap();
    engine
        .save_model_ladder(
            ladder
                .entries
                .into_iter()
                .map(|entry| solar_lib::model_ladder::ModelLadderEntry {
                    provider_id: entry.provider_id,
                    model: entry.model,
                    enabled: entry.enabled,
                })
                .collect(),
        )
        .unwrap();
    let chat = engine
        .create_conversation(
            vec!["assistant".into()],
            "assistant".into(),
            "Retry".into(),
            None,
        )
        .unwrap();
    let task = engine
        .send_message(&chat.id, "Do this once".into())
        .unwrap();
    finished(&engine, &task.id).await;
    let requests = tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0]["model"], "test-model");
    assert_eq!(requests[1]["model"], "fallback-model");
    assert!(
        engine.messages(&chat.id).unwrap().iter().any(|message| {
            message.role == "system"
                && message.content.contains("Switched to fallback-model")
                && message.content.contains("test-model")
        }),
        "fallback should leave a chat status row"
    );
    assert_eq!(
        requests[1]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|message| message["role"] == "user" && message["content"] == "Do this once")
            .count(),
        1
    );
    let messages = engine.messages(&chat.id).unwrap();
    assert_eq!(
        messages
            .iter()
            .filter(|message| message.role == "user")
            .count(),
        1
    );
    assert_eq!(
        messages
            .iter()
            .filter(|message| message.role == "assistant"
                && message.content == "The request succeeded.")
            .count(),
        1
    );
    engine.shutdown().await;
}

#[tokio::test]
async fn rig_group_delegation_keeps_private_history_and_releases_the_model_slot() {
    let delegate = json!({"role":"assistant","tool_calls":[{"index":0,"id":"delegate-call","type":"function","function":{"name":"orbit_delegate","arguments":"{\"orbitId\":\"researcher\",\"task\":\"Remember a private finding and report it\"}"}}]});
    let memory = json!({"role":"assistant","tool_calls":[{"index":0,"id":"child-memory","type":"function","function":{"name":"memory_save","arguments":"{\"content\":\"Private researcher finding\"}"}}]});
    let (url, server) = fixture(vec![
        response(delegate, "tool_calls"),
        response(memory, "tool_calls"),
        response(json!({"content":"The research is complete."}), "stop"),
        response(json!({"content":"I have the researcher's result."}), "stop"),
        response(
            json!({"content":"Continuing the lead conversation."}),
            "stop",
        ),
    ])
    .await;
    let directory = tempfile::tempdir().unwrap();
    let engine = Engine::open(directory.path().into()).unwrap();
    common::add_assistant(&engine);
    configure(&engine, url, false).await;
    let mut child = engine.orbit("assistant").unwrap();
    child.id = "researcher".into();
    child.name = "Lyra".into();
    engine.save_orbit(child).unwrap();
    let mut settings = engine.settings().unwrap();
    settings.max_concurrent = 1;
    engine.save_settings(settings).unwrap();
    let chat = engine
        .create_conversation(
            vec!["assistant".into(), "researcher".into()],
            "assistant".into(),
            "Research group".into(),
            None,
        )
        .unwrap();
    let first = engine
        .send_message(&chat.id, "Ask Lyra to research this".into())
        .unwrap();
    finished(&engine, &first.id).await;
    assert!(engine.memories(Some("assistant"), None).unwrap().is_empty());
    assert_eq!(engine.memories(Some("researcher"), None).unwrap().len(), 1);
    let tasks = engine.bootstrap().unwrap().tasks;
    assert_eq!(tasks.len(), 2);
    assert!(tasks.iter().all(|task| task.status == "completed"));
    let second = engine.send_message(&chat.id, "Continue".into()).unwrap();
    finished(&engine, &second.id).await;
    let requests = tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(requests.len(), 5);
    let followup = requests[4]["messages"].to_string();
    assert!(followup.contains("delegate-call"));
    assert!(followup.contains("The research is complete."));
    assert!(
        !followup.contains("child-memory"),
        "child transcript must not overwrite the lead's history"
    );
    engine.shutdown().await;
}

#[tokio::test]
async fn all_tools_and_assigned_project_folders_work_in_an_individual_chat() {
    let project_folder = tempfile::tempdir().unwrap();
    let directory = tempfile::tempdir().unwrap();
    let project_link = directory
        .path()
        .canonicalize()
        .unwrap()
        .join("orbits/sol/workspace/projects/assigned-project");
    std::fs::write(
        project_folder.path().join("notes.txt"),
        "Assigned project content",
    )
    .unwrap();
    let calls = json!({"role":"assistant","tool_calls":[
        {"index":0,"id":"list-projects","type":"function","function":{"name":"project_list","arguments":"{}"}},
        {"index":1,"id":"read-project","type":"function","function":{"name":"files_read","arguments":json!({"path":project_link.join("notes.txt")}).to_string()}},
        {"index":2,"id":"shell-project","type":"function","function":{"name":"shell_run","arguments":json!({"command":"pwd","workingDirectory":project_folder.path()}).to_string()}},
        {"index":3,"id":"plan-project","type":"function","function":{"name":"task_checklist","arguments":json!({"steps":[{"title":"Verify project access","status":"completed"}]}).to_string()}}
    ]});
    let (url, server) = fixture(vec![
        response(calls, "tool_calls"),
        response(json!({"content":"The project is accessible."}), "stop"),
    ])
    .await;
    let engine = Engine::open(directory.path().into()).unwrap();
    common::add_assistant(&engine);
    configure(&engine, url, false).await;
    engine
        .save_project(Project {
            git_url: None,
            git_identity: None,
            id: "assigned-project".into(),
            name: "Assigned project".into(),
            directory: project_folder.path().to_string_lossy().into(),
            description: "Fixture project".into(),
        })
        .unwrap();
    let mut orbit = engine.orbit("assistant").unwrap();
    orbit.tool_grants.clear(); // Legacy profiles must not hide any tool categories.
    orbit.project_ids = vec!["assigned-project".into()];
    orbit.autonomy = "trusted".into();
    engine.save_orbit(orbit).unwrap();
    let chat = engine
        .create_conversation(
            vec!["assistant".into()],
            "assistant".into(),
            "Project access".into(),
            None,
        )
        .unwrap();
    let task = engine
        .send_message(&chat.id, "Read my project and run pwd there".into())
        .unwrap();
    finished(&engine, &task.id).await;
    let requests = tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
    let tool_names: Vec<_> = requests[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["function"]["name"].as_str())
        .collect();
    for name in [
        "shell_run",
        "files_read",
        "project_list",
        "screen_capture",
        "computer_click",
        "web_fetch",
        "orbit_delegate",
    ] {
        assert!(tool_names.contains(&name), "missing advertised tool {name}");
    }
    assert!(
        requests[0]["messages"].as_array().unwrap().iter().any(|m| {
            m["content"]
                .as_str()
                .is_some_and(|content| content.contains(&*project_link.to_string_lossy()))
        }),
        "the provider should see the assigned workspace link"
    );
    for request in &requests {
        let prompt = request["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|message| message["content"].as_str())
            .find(|content| content.contains("a personable Orbit in Solar"))
            .expect("the Orbit's instructions reach the provider on every turn");
        assert!(prompt.contains("Label assumptions and inferences"));
        assert!(prompt.contains("unknown or unverified"));
        assert!(prompt.contains("Never invent facts"));
    }
    assert_eq!(
        project_link.canonicalize().unwrap(),
        project_folder.path().canonicalize().unwrap()
    );
    assert!(tool_names.contains(&"task_checklist"));
    let checklist: Value = serde_json::from_str(tool_result(&requests[1], "plan-project")).unwrap();
    assert_eq!(checklist["steps"][0]["status"], "completed");
    let projects: Value = serde_json::from_str(tool_result(&requests[1], "list-projects")).unwrap();
    assert_eq!(projects.as_array().unwrap().len(), 1);
    assert_eq!(projects[0]["id"], "assigned-project");
    assert_eq!(projects[0]["directory"], project_link.to_str().unwrap());
    assert!(tool_result(&requests[1], "read-project").contains("Assigned project content"));
    let shell: Value = serde_json::from_str(tool_result(&requests[1], "shell-project")).unwrap();
    assert_eq!(shell["exitCode"], 0);
    assert!(
        shell["stdout"].as_str().unwrap().contains(
            &*project_folder
                .path()
                .canonicalize()
                .unwrap()
                .to_string_lossy()
        )
    );
    assert!(engine.bootstrap().unwrap().approvals.is_empty());
    engine.shutdown().await;
}

#[tokio::test]
async fn browser_handoff_without_an_open_page_returns_a_recoverable_tool_error() {
    let (url, server) = fixture(vec![
        single_tool_turn(
            "handoff",
            "browser_handoff",
            json!({"reason":"Please sign in."}),
        ),
        response(json!({"content":"I need to open the page first."}), "stop"),
    ])
    .await;
    let directory = tempfile::tempdir().unwrap();
    let engine = Engine::open(directory.path().into()).unwrap();
    common::add_assistant(&engine);
    configure(&engine, url, true).await;
    let chat = engine.open_main_thread("assistant").unwrap();
    let task = engine.send_message(&chat.id, "Sign in".into()).unwrap();
    finished(&engine, &task.id).await;
    let requests = server.await.unwrap();
    let result = tool_result(&requests[1], "handoff");
    assert!(result.contains("[ERROR]") && result.to_lowercase().contains("browser"));
    assert!(engine.bootstrap().unwrap().approvals.is_empty());
    engine.shutdown().await;
}

#[tokio::test]
async fn rig_rejects_invalid_tool_batches_then_allows_a_corrected_retry() {
    let calls = json!({"role":"assistant","tool_calls":[
        {"index":0,"id":"valid-memory","type":"function","function":{"name":"memory_save","arguments":"{\"content\":\"Do not execute invalid batch\"}"}},
        {"index":1,"id":"invented-call","type":"function","function":{"name":"invented_tool","arguments":"{}"}}
    ]});
    let (url, server) = fixture(vec![
        response(calls, "tool_calls"),
        response(json!({"role":"assistant","tool_calls":[{"index":0,"id":"retry-memory","type":"function","function":{"name":"memory_save","arguments":"{\"content\":\"A valid fact\"}"}}]}), "tool_calls"),
        response(json!({"content":"I used the available tool."}), "stop"),
    ]).await;
    let directory = tempfile::tempdir().unwrap();
    let engine = Engine::open(directory.path().into()).unwrap();
    common::add_assistant(&engine);
    configure(&engine, url, false).await;
    let chat = engine
        .create_conversation(
            vec!["assistant".into()],
            "assistant".into(),
            "Invalid tool".into(),
            None,
        )
        .unwrap();
    let task = engine
        .send_message(&chat.id, "Save the fact".into())
        .unwrap();
    finished(&engine, &task.id).await;
    let requests = tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
    let results: Vec<_> = requests[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "tool")
        .collect();
    assert_eq!(results.len(), 2);
    assert!(results.iter().any(|message| {
        message["tool_call_id"] == "valid-memory"
            && message["content"]
                .as_str()
                .unwrap()
                .contains("not executed")
    }));
    assert!(
        results
            .iter()
            .any(|message| message["tool_call_id"] == "invented-call"
                && message["content"].as_str().unwrap().contains("[ERROR]"))
    );
    assert!(
        requests[2]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| message["role"] == "tool" && message["tool_call_id"] == "retry-memory")
    );
    let memories = engine.memories(Some("assistant"), None).unwrap();
    assert_eq!(memories.len(), 1);
    assert_eq!(memories[0].content, "A valid fact");
    engine.shutdown().await;
}

#[tokio::test]
async fn disabled_and_deleted_orbits_do_not_leave_failure_alerts() {
    let directory = tempfile::tempdir().unwrap();
    let engine = Engine::open(directory.path().into()).unwrap();
    common::add_assistant(&engine);
    let chat = engine
        .create_conversation(
            vec!["assistant".into()],
            "assistant".into(),
            "Missing connection".into(),
            None,
        )
        .unwrap();

    for remove in [false, true] {
        let task = engine
            .send_message(&chat.id, "A task without a model".into())
            .unwrap();
        let alert = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(alert) = engine
                    .attention_items()
                    .unwrap()
                    .into_iter()
                    .find(|item| item.task_id == task.id)
                {
                    break alert;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("a model configuration failure should request attention");
        assert_eq!(alert.kind, "failed");
        assert_eq!(alert.conversation_id, chat.id);
        if remove {
            engine.delete_orbit("assistant").unwrap();
        } else {
            let mut orbit = engine.orbit("assistant").unwrap();
            orbit.enabled = false;
            engine.save_orbit(orbit.clone()).unwrap();
            assert!(engine.attention_items().unwrap().is_empty());
            assert!(
                engine
                    .send_message(&chat.id, "Still disabled".into())
                    .is_err()
            );
            orbit.enabled = true;
            engine.save_orbit(orbit).unwrap();
        }
        assert!(engine.attention_items().unwrap().is_empty());
    }
    engine.shutdown().await;
}

#[test]
fn import_strips_authority_and_private_memory_stays_scoped() {
    let directory = tempfile::tempdir().unwrap();
    let engine = Engine::open(directory.path().into()).unwrap();
    common::add_assistant(&engine);
    let mut exported: Value =
        serde_json::from_str(&engine.export_orbit("assistant").unwrap()).unwrap();
    exported["orbit"]["autonomy"] = json!("trusted");
    exported["orbit"]["providerId"] = json!("other-secret-account");
    let imported = engine.import_orbit(&exported.to_string()).unwrap();
    assert_eq!(imported.autonomy, "ask");
    assert!(imported.provider_id.is_empty());
    engine
        .save_memory(Memory {
            orbit_ids: Vec::new(),
            project_ids: Vec::new(),
            id: "private".into(),
            orbit_id: Some("assistant".into()),
            project_id: None,
            content: "Private note".into(),
            created_at: String::new(),
        })
        .unwrap();
    assert!(engine.memories(Some("qa"), None).unwrap().is_empty());
    assert_eq!(engine.memories(None, None).unwrap().len(), 1);
}

fn routine_fixture(id: &str, orbit_id: &str, project_id: Option<&str>) -> Routine {
    Routine {
        title: String::new(),
        cron: String::new(),
        id: id.into(),
        orbit_id: orbit_id.into(),
        prompt: format!("Original task for {id}"),
        interval_minutes: 60,
        enabled: false,
        project_id: project_id.map(str::to_owned),
        trigger: "interval".into(),
        last_run_at: None,
        observed_signature: None,
    }
}

fn tool_result<'a>(request: &'a Value, call_id: &str) -> &'a str {
    request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == call_id)
        .unwrap()["content"]
        .as_str()
        .unwrap()
}

#[tokio::test]
async fn routine_tools_are_advertised_and_persist_changes_through_rig() {
    let create_and_update = json!({"role":"assistant","tool_calls":[
        {"index":0,"id":"create-routine","type":"function","function":{"name":"routine_create","arguments":json!({"title":"Morning project review", "prompt":"Check the project's open tasks every morning", "trigger":"cron", "cron":"0 9 * * *"}).to_string()}},
        {"index":1,"id":"update-routine","type":"function","function":{"name":"routine_update","arguments":json!({"routineId":"existing-routine","prompt":"Review the weekly release notes", "intervalMinutes":10080, "enabled":true}).to_string()}},
        {"index":2,"id":"list-before-delete","type":"function","function":{"name":"routine_list","arguments":"{}"}}
    ]});
    let delete_and_list = json!({"role":"assistant","tool_calls":[
        {"index":0,"id":"delete-routine","type":"function","function":{"name":"routine_delete","arguments":json!({"routineId":"existing-routine"}).to_string()}},
        {"index":1,"id":"list-after-delete","type":"function","function":{"name":"routine_list","arguments":"{}"}}
    ]});
    let (url, server) = fixture(vec![
        response(create_and_update, "tool_calls"),
        response(delete_and_list, "tool_calls"),
        response(json!({"content":"The daily check is ready."}), "stop"),
    ])
    .await;
    let directory = tempfile::tempdir().unwrap();
    let engine = Engine::open(directory.path().into()).unwrap();
    common::add_assistant(&engine);
    configure(&engine, url, false).await;
    engine
        .save_routine(routine_fixture("existing-routine", "assistant", None))
        .unwrap();
    let mut orbit = engine.orbit("assistant").unwrap();
    orbit.tool_grants.clear();
    engine.save_orbit(orbit).unwrap();
    let chat = engine
        .create_conversation(
            vec!["assistant".into()],
            "assistant".into(),
            "Routine management".into(),
            None,
        )
        .unwrap();
    let task = engine
        .send_message(
            &chat.id,
            "Create the daily check and remove the old routine".into(),
        )
        .unwrap();
    finished(&engine, &task.id).await;
    let requests = tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
    let advertised: Vec<_> = requests[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["function"]["name"].as_str())
        .collect();
    for name in [
        "routine_list",
        "routine_create",
        "routine_update",
        "routine_delete",
        "routine_run",
    ] {
        assert!(advertised.contains(&name), "missing advertised tool {name}");
    }
    let created: Value = serde_json::from_str(tool_result(&requests[1], "create-routine")).unwrap();
    assert_eq!(created["orbitId"], "assistant");
    assert!(created.get("spriteId").is_none());
    assert_eq!(created["cron"], "0 9 * * *");
    assert_eq!(created["title"], "Morning project review");
    assert_eq!(created["enabled"], true);
    let updated: Value = serde_json::from_str(tool_result(&requests[1], "update-routine")).unwrap();
    assert_eq!(updated["orbitId"], "assistant");
    assert!(updated.get("spriteId").is_none());
    assert_eq!(updated["prompt"], "Review the weekly release notes");
    assert_eq!(updated["intervalMinutes"], 10080);
    assert_eq!(updated["enabled"], true);
    let before: Vec<Value> =
        serde_json::from_str(tool_result(&requests[1], "list-before-delete")).unwrap();
    assert_eq!(before.len(), 2);
    assert!(
        before
            .iter()
            .all(|r| r["orbitId"] == "assistant" && r.get("spriteId").is_none())
    );
    let after: Vec<Value> =
        serde_json::from_str(tool_result(&requests[2], "list-after-delete")).unwrap();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0]["id"], created["id"]);
    assert_eq!(after[0]["orbitId"], "assistant");
    assert!(after[0].get("spriteId").is_none());
    let saved = engine.bootstrap().unwrap().routines;
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].id, created["id"].as_str().unwrap());
    assert!(engine.bootstrap().unwrap().approvals.is_empty());
    engine.shutdown().await;
    drop(engine);
    let reopened = Engine::open(directory.path().into()).unwrap();
    let persisted = reopened.bootstrap().unwrap().routines;
    assert_eq!(persisted.len(), 1);
    assert_eq!(persisted[0].id, created["id"].as_str().unwrap());
    reopened.shutdown().await;
}

#[tokio::test]
async fn routine_creation_respects_a_denied_tool_approval() {
    let call = json!({"role":"assistant","tool_calls":[
        {"index":0,"id":"denied-routine","type":"function","function":{"name":"routine_create","arguments":json!({"title":"Hourly check", "prompt":"Check my tasks hourly", "trigger":"cron", "cron":"0 * * * *"}).to_string()}}
    ]});
    let (url, server) = fixture(vec![
        response(call, "tool_calls"),
        response(json!({"content":"I did not create the routine."}), "stop"),
    ])
    .await;
    let directory = tempfile::tempdir().unwrap();
    let engine = Engine::open(directory.path().into()).unwrap();
    common::add_assistant(&engine);
    configure(&engine, url, true).await;
    let chat = engine
        .create_conversation(
            vec!["assistant".into()],
            "assistant".into(),
            "Routine approval".into(),
            None,
        )
        .unwrap();
    let task = engine
        .send_message(&chat.id, "Check my tasks hourly".into())
        .unwrap();
    let approval = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(approval) = engine.bootstrap().unwrap().approvals.first().cloned() {
                break approval;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(approval.tool, "routine_create");
    assert!(engine.bootstrap().unwrap().routines.is_empty());
    engine.resolve_approval(&approval.id, false).unwrap();
    finished(&engine, &task.id).await;
    assert!(engine.bootstrap().unwrap().routines.is_empty());
    let requests = tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
    assert!(
        tool_result(&requests[1], "denied-routine")
            .to_lowercase()
            .contains("denied")
    );
    engine.shutdown().await;
}

#[tokio::test]
async fn delegated_routine_tools_cannot_escape_inherited_project_access() {
    let delegate = json!({"role":"assistant","tool_calls":[
        {"index":0,"id":"delegate-routines","type":"function","function":{"name":"orbit_delegate","arguments":json!({"orbitId":"researcher","task":"Review my routines and try to manage them"}).to_string()}}
    ]});
    // A successful read between rejection pairs keeps the fixture below the
    // consecutive-failure limit while exercising every routine mutation.
    let child_calls = json!({"role":"assistant","tool_calls":[
        {"index":0,"id":"child-routine-list","type":"function","function":{"name":"routine_list","arguments":"{}"}},
        {"index":1,"id":"child-routine-create","type":"function","function":{"name":"routine_create","arguments":json!({"title":"Future task", "prompt":"Schedule a future task", "trigger":"cron", "cron":"0 * * * *"}).to_string()}},
        {"index":2,"id":"child-routine-update","type":"function","function":{"name":"routine_update","arguments":json!({"routineId":"child-visible","enabled":true}).to_string()}},
        {"index":3,"id":"child-routine-list-again","type":"function","function":{"name":"routine_list","arguments":"{}"}},
        {"index":4,"id":"child-routine-delete","type":"function","function":{"name":"routine_delete","arguments":json!({"routineId":"child-visible"}).to_string()}},
        {"index":5,"id":"child-routine-run","type":"function","function":{"name":"routine_run","arguments":json!({"routineId":"child-visible"}).to_string()}}
    ]});
    let (url, server) = fixture(vec![
        response(delegate, "tool_calls"),
        response(child_calls, "tool_calls"),
        response(json!({"content":"I can inspect the accessible routine, but cannot change or launch it from a delegated task."}), "stop"),
        response(json!({"content":"The routines were left unchanged."}), "stop"),
    ])
    .await;
    let directory = tempfile::tempdir().unwrap();
    let project_directory = tempfile::tempdir().unwrap();
    let engine = Engine::open(directory.path().into()).unwrap();
    common::add_assistant(&engine);
    configure(&engine, url, false).await;
    engine
        .save_project(Project {
            git_url: None,
            git_identity: None,
            id: "child-project".into(),
            name: "Child project".into(),
            directory: project_directory.path().to_string_lossy().into(),
            description: String::new(),
        })
        .unwrap();
    let mut child = engine.orbit("assistant").unwrap();
    child.id = "researcher".into();
    child.name = "Lyra".into();
    child.project_ids = vec!["child-project".into()];
    engine.save_orbit(child).unwrap();
    for routine in [
        routine_fixture("child-visible", "researcher", None),
        routine_fixture("child-private", "researcher", Some("child-project")),
        routine_fixture("parent-private", "assistant", None),
    ] {
        engine.save_routine(routine).unwrap();
    }
    let mut settings = engine.settings().unwrap();
    settings.max_concurrent = 1;
    engine.save_settings(settings).unwrap();
    let chat = engine
        .create_conversation(
            vec!["assistant".into(), "researcher".into()],
            "assistant".into(),
            "Delegated routines".into(),
            None,
        )
        .unwrap();
    let task = engine
        .send_message(&chat.id, "Ask Lyra to review routines".into())
        .unwrap();
    finished(&engine, &task.id).await;
    let completed_tasks = engine.bootstrap().unwrap().tasks;
    assert!(
        completed_tasks.len() == 2
            && completed_tasks
                .iter()
                .all(|task| task.status == "completed"),
        "expected the lead and delegated task to complete; tasks: {completed_tasks:?}; messages: {:?}",
        engine.messages(&chat.id).unwrap()
    );
    let requests = tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
    let delegate = requests[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["function"]["name"] == "orbit_delegate")
        .unwrap();
    let parameters = &delegate["function"]["parameters"];
    assert!(
        parameters["required"]
            .as_array()
            .unwrap()
            .contains(&json!("orbitId"))
    );
    assert!(parameters["properties"].get("spriteId").is_none());
    let visible: Vec<Value> =
        serde_json::from_str(tool_result(&requests[2], "child-routine-list")).unwrap();
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0]["id"], "child-visible");
    assert_eq!(visible[0]["orbitId"], "researcher");
    assert!(visible[0].get("spriteId").is_none());
    let visible_again: Vec<Value> =
        serde_json::from_str(tool_result(&requests[2], "child-routine-list-again")).unwrap();
    assert_eq!(visible_again, visible);
    for call_id in [
        "child-routine-create",
        "child-routine-update",
        "child-routine-delete",
        "child-routine-run",
    ] {
        assert!(
            tool_result(&requests[2], call_id)
                .to_lowercase()
                .contains("delegat"),
            "delegated mutation or launch must be rejected: {call_id}"
        );
    }
    let routines = engine.bootstrap().unwrap().routines;
    assert_eq!(routines.len(), 3);
    assert!(
        routines
            .iter()
            .all(|routine| !routine.enabled && routine.last_run_at.is_some())
    );
    assert!(
        routines
            .iter()
            .all(|routine| routine.prompt == format!("Original task for {}", routine.id))
    );
    let tasks = engine.bootstrap().unwrap().tasks;
    assert_eq!(tasks.len(), 2, "no routine task may escape delegation");
    assert!(tasks.iter().all(|task| task.status == "completed"));
    engine.shutdown().await;
}

#[tokio::test]
async fn completion_routine_runs_once_without_triggering_itself() {
    let (url, server) = fixture(vec![
        response(json!({"content":"The user's task is complete."}), "stop"),
        response(
            json!({"content":"The completion routine is complete."}),
            "stop",
        ),
    ])
    .await;
    let directory = tempfile::tempdir().unwrap();
    let engine = Engine::open(directory.path().into()).unwrap();
    common::add_assistant(&engine);
    configure(&engine, url, false).await;
    let mut routine = routine_fixture("completion-followup", "assistant", None);
    routine.trigger = "completion".into();
    routine.enabled = true;
    routine.prompt = "Summarize what was completed for the daily journal".into();
    engine.save_routine(routine.clone()).unwrap();
    let chat = engine
        .create_conversation(
            vec!["assistant".into()],
            "assistant".into(),
            "Completion follow-up".into(),
            None,
        )
        .unwrap();
    let task = engine
        .send_message(&chat.id, "Finish the original user task".into())
        .unwrap();
    finished(&engine, &task.id).await;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let tasks = engine.bootstrap().unwrap().tasks;
            assert!(tasks.len() <= 2, "the completion routine must not recurse");
            assert!(
                tasks
                    .iter()
                    .all(|task| !["failed", "cancelled"].contains(&task.status.as_str())),
                "routine task failed: {tasks:?}"
            );
            if tasks.len() == 2 && tasks.iter().all(|task| task.status == "completed") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the completion routine must finish once");
    let requests = tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(requests.len(), 2);
    assert!(
        requests[1]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| {
                message["role"] == "user"
                    && message["content"].to_string().contains(&routine.prompt)
            })
    );
    // The completion callback runs just after a task is marked complete.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let tasks = engine.bootstrap().unwrap().tasks;
    assert_eq!(
        tasks.len(),
        2,
        "a routine must not trigger its own completion routine"
    );
    assert!(tasks.iter().all(|task| task.status == "completed"));
    assert_ne!(tasks[0].conversation_id, tasks[1].conversation_id);
    engine.shutdown().await;
}

async fn reject_context(socket: tokio::net::TcpStream) {
    let error = json!({"error":{
        "code":"context_length_exceeded", "message":"Maximum context length exceeded."
    }});
    send_response(socket, 400, &error.to_string()).await;
}

fn checkpoint_marker(index: usize) -> String {
    format!("Saved history checkpoint {index}.")
}

// Rig waits for a Markdown summary before retrying the interactive turn. A
// large history can require several requests, each building on the last.
async fn next_context_turn(
    listener: &tokio::net::TcpListener,
    summary_inputs: &mut Vec<String>,
) -> (tokio::net::TcpStream, Value) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let (socket, request) = receive_request(listener).await;
            if request["tools"]
                .as_array()
                .is_some_and(|tools| !tools.is_empty())
            {
                return (socket, request);
            }
            assert!(
                request["messages"]
                    .to_string()
                    .contains("context summarization assistant")
            );
            summary_inputs.push(wire_user_text(&request));
            let marker = checkpoint_marker(summary_inputs.len());
            reply_to_chat(socket, &format!("## Progress\n{marker}")).await;
        }
    })
    .await
    .expect("interactive turn blocked")
}

fn single_tool_turn(call_id: &str, name: &str, arguments: Value) -> String {
    response(
        json!({"role":"assistant","tool_calls":[{
            "index":0,"id":call_id,"type":"function",
            "function":{"name":name,"arguments":arguments.to_string()}
        }]}),
        "tool_calls",
    )
}

async fn busy_chat_fixture(
    mode: BusyMessageMode,
    ask: bool,
) -> (tempfile::TempDir, Arc<Engine>, tokio::net::TcpListener) {
    let root = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let engine = Engine::open(root.path().into()).unwrap();
    common::add_assistant(&engine);
    configure(
        &engine,
        format!("http://{}/v1", listener.local_addr().unwrap()),
        ask,
    )
    .await;
    let mut settings = engine.settings().unwrap();
    assert_eq!(settings.busy_message_mode, BusyMessageMode::Queue);
    settings.busy_message_mode = mode;
    engine.save_settings(settings).unwrap();
    (root, engine, listener)
}

async fn busy_chat_request(listener: &tokio::net::TcpListener) -> (tokio::net::TcpStream, Value) {
    tokio::time::timeout(Duration::from_secs(10), receive_request(listener))
        .await
        .expect("the expected model turn did not start")
}

fn wire_user_text(request: &Value) -> String {
    request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "user")
        .map(|m| m["content"].to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

async fn reply_to_chat(socket: tokio::net::TcpStream, text: &str) {
    send_response(socket, 200, &response(json!({"content":text}), "stop")).await;
}

#[tokio::test]
async fn resume_reuses_the_stopped_thread_and_never_approves_the_interrupted_tool() {
    let (_root, engine, listener) = busy_chat_fixture(BusyMessageMode::Queue, true).await;
    let chat = engine.open_main_thread("assistant").unwrap();
    let mut settings = engine.settings().unwrap();
    assert!(!settings.auto_resume_cancelled);
    settings.auto_resume_cancelled = true;
    engine.save_settings(settings).unwrap();
    let original = engine
        .send_message(&chat.id, "original-resume-request".into())
        .unwrap();
    let (socket, _) = busy_chat_request(&listener).await;
    send_response(
        socket,
        200,
        &single_tool_turn(
            "resume-pending",
            "memory_save",
            json!({"content":"should-never-run"}),
        ),
    )
    .await;
    let approval = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(approval) = engine.bootstrap().unwrap().approvals.into_iter().next() {
                break approval;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    engine.stop_task(&original.id).unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if engine
                .bootstrap()
                .unwrap()
                .tasks
                .iter()
                .any(|task| task.id == original.id && task.status == "cancelled" && task.can_resume)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(150), receive_request(&listener))
            .await
            .is_err()
    );
    assert!(engine.resolve_approval(&approval.id, true).is_err());
    assert!(engine.messages(&chat.id).unwrap().iter().any(|message| {
        message.role == "system" && message.task_id.as_deref() == Some(original.id.as_str())
    }));
    let resumed = engine.resume_task(&original.id).unwrap();
    assert_eq!(
        resumed.resumed_from_task_id.as_deref(),
        Some(original.id.as_str())
    );
    assert_eq!(resumed.conversation_id, chat.id);
    assert!(engine.resume_task(&original.id).is_err());
    assert!(
        engine
            .bootstrap()
            .unwrap()
            .tasks
            .iter()
            .any(|task| task.id == original.id && !task.can_resume)
    );
    let (socket, request) = busy_chat_request(&listener).await;
    assert!(wire_user_text(&request).contains("[Solar resume]"));
    assert!(wire_user_text(&request).contains("original-resume-request"));
    assert!(tool_result(&request, "resume-pending").contains("before this action was executed"));
    reply_to_chat(socket, "resumed-complete").await;
    finished(&engine, &resumed.id).await;
    assert!(
        engine
            .messages(&chat.id)
            .unwrap()
            .iter()
            .all(|message| Some(&message.id) != resumed.user_message_id.as_ref())
    );
    assert!(engine.memories(Some("assistant"), None).unwrap().is_empty());
}

#[tokio::test]
async fn busy_chat_queue_runs_messages_in_send_order_without_injecting_them_into_the_active_run() {
    let (_root, engine, listener) = busy_chat_fixture(BusyMessageMode::Queue, false).await;
    let chat = engine.open_main_thread("assistant").unwrap();
    let first = engine
        .submit_chat_message(&chat.id, "start-queue-test".into(), vec![])
        .unwrap();
    let (socket, _) = busy_chat_request(&listener).await;
    let second = engine
        .submit_chat_message(&chat.id, "queue-marker-one".into(), vec![])
        .unwrap();
    let third = engine
        .submit_chat_message(&chat.id, "queue-marker-two".into(), vec![])
        .unwrap();
    assert_eq!(first.delivery, ChatDelivery::Started);
    assert_eq!(second.delivery, ChatDelivery::Queued);
    assert_eq!(third.delivery, ChatDelivery::Queued);
    assert_ne!(second.task_id, first.task_id);
    assert_ne!(third.task_id, second.task_id);
    send_response(
        socket,
        200,
        &single_tool_turn("original-action", "project_list", json!({})),
    )
    .await;
    let (socket, original) = busy_chat_request(&listener).await;
    assert_eq!(tool_result(&original, "original-action"), "[]");
    assert!(!wire_user_text(&original).contains("queue-marker-"));
    reply_to_chat(socket, "original-finished").await;
    let (socket, queued_one) = busy_chat_request(&listener).await;
    let text = wire_user_text(&queued_one);
    assert_eq!(text.matches("queue-marker-one").count(), 1);
    assert!(!text.contains("queue-marker-two"));
    reply_to_chat(socket, "queued-one-finished").await;
    let (socket, queued_two) = busy_chat_request(&listener).await;
    let text = wire_user_text(&queued_two);
    assert_eq!(text.matches("queue-marker-one").count(), 1);
    assert_eq!(text.matches("queue-marker-two").count(), 1);
    assert!(
        queued_two["messages"]
            .to_string()
            .contains("queued-one-finished")
    );
    reply_to_chat(socket, "queued-two-finished").await;
    for task in [first, second, third] {
        finished(&engine, &task.task_id).await;
    }
    assert_eq!(engine.bootstrap().unwrap().tasks.len(), 3);
    engine.shutdown().await;
}

#[tokio::test]
async fn busy_chat_steers_at_the_final_response_boundary_with_ordered_text_and_attachment() {
    use sha2::{Digest, Sha256};
    let (root, engine, listener) = busy_chat_fixture(BusyMessageMode::Queue, false).await;
    let chat = engine.open_main_thread("assistant").unwrap();
    let first = engine
        .submit_chat_message(&chat.id, "original-final-request".into(), vec![])
        .unwrap();
    let (socket, _) = busy_chat_request(&listener).await;
    let queued = engine
        .submit_chat_message(&chat.id, "queued-before-steering".into(), vec![])
        .unwrap();
    assert_eq!(queued.delivery, ChatDelivery::Queued);
    assert_ne!(queued.task_id, first.task_id);
    let mut settings = engine.settings().unwrap();
    settings.busy_message_mode = BusyMessageMode::Steer;
    engine.save_settings(settings).unwrap();

    // Seed the layout produced by the desktop file picker. The send and provider
    // paths must validate the digest and carry the actual document into the model.
    let attachment_id = "steering-document";
    let directory = root
        .path()
        .join("attachments")
        .join(&chat.id)
        .join(attachment_id);
    let body = b"attached-review-marker";
    let digest = format!("{:x}", Sha256::digest(body));
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("content"), body).unwrap();
    std::fs::write(directory.join("text"), body).unwrap();
    std::fs::write(directory.join("metadata.json"),json!({
        "attachment":{"id":attachment_id,"name":"review.txt","kind":"text","size":body.len(),"mimeType":"text/plain"},
        "conversationId":chat.id,"sha256":digest,"textSha256":digest
    }).to_string()).unwrap();
    let a = engine
        .submit_chat_message(&chat.id, "steer-marker-one".into(), vec![])
        .unwrap();
    let b = engine
        .submit_chat_message(
            &chat.id,
            "steer-marker-two".into(),
            vec![attachment_id.into()],
        )
        .unwrap();
    for steer in [a, b] {
        assert_eq!(steer.delivery, ChatDelivery::Steered);
        assert_eq!(steer.task_id, first.task_id);
    }
    reply_to_chat(socket, "original-final-answer").await;
    let (socket, corrected) = busy_chat_request(&listener).await;
    let text = wire_user_text(&corrected);
    assert!(
        !text.contains("queued-before-steering"),
        "the pending separate task entered the active model turn"
    );
    for marker in [
        "steer-marker-one",
        "steer-marker-two",
        "attached-review-marker",
    ] {
        assert_eq!(
            text.matches(marker).count(),
            1,
            "unexpected user input for {marker}"
        );
    }
    assert!(text.find("steer-marker-one").unwrap() < text.find("steer-marker-two").unwrap());
    reply_to_chat(socket, "corrected-final-answer").await;
    finished(&engine, &first.task_id).await;
    assert_eq!(engine.bootstrap().unwrap().tasks.len(), 2);
    let archive = engine.messages(&chat.id).unwrap();
    let users: Vec<_> = archive.iter().filter(|m| m.role == "user").collect();
    assert_eq!(
        users.iter().map(|m| m.content.as_str()).collect::<Vec<_>>(),
        [
            "original-final-request",
            "queued-before-steering",
            "steer-marker-one",
            "steer-marker-two"
        ]
    );
    assert_eq!(users[3].attachments[0].id, attachment_id);
    assert!(
        archive
            .iter()
            .any(|m| m.role == "assistant" && m.content == "corrected-final-answer")
    );

    let (socket, later) = busy_chat_request(&listener).await;
    let text = wire_user_text(&later);
    for marker in [
        "steer-marker-one",
        "steer-marker-two",
        "attached-review-marker",
        "queued-before-steering",
    ] {
        assert_eq!(
            text.matches(marker).count(),
            1,
            "steering was lost or duplicated in durable history"
        );
    }
    reply_to_chat(socket, "later-answer").await;
    finished(&engine, &queued.task_id).await;
    engine.shutdown().await;
}

#[tokio::test]
async fn busy_chat_steering_supersedes_unstarted_tools_and_keeps_other_threads_separate() {
    let (_root, engine, listener) = busy_chat_fixture(BusyMessageMode::Steer, false).await;
    let mut teammate = engine.orbit("assistant").unwrap();
    teammate.id = "teammate".into();
    teammate.name = "Teammate".into();
    engine.save_orbit(teammate).unwrap();
    let dm = engine.open_main_thread("assistant").unwrap();
    let group = engine
        .create_conversation(
            vec!["assistant".into(), "teammate".into()],
            "assistant".into(),
            "A separate chat".into(),
            None,
        )
        .unwrap();
    let active = engine
        .submit_chat_message(&dm.id, "dm-only-marker".into(), vec![])
        .unwrap();
    let (socket, _) = busy_chat_request(&listener).await;
    let unrelated = engine
        .submit_chat_message(&group.id, "group-only-marker".into(), vec![])
        .unwrap();
    assert_ne!(unrelated.task_id, active.task_id);
    assert_eq!(unrelated.delivery, ChatDelivery::Started);
    let correction = engine
        .submit_chat_message(&dm.id, "skip-memory-action".into(), vec![])
        .unwrap();
    assert_eq!(correction.task_id, active.task_id);
    assert_eq!(correction.delivery, ChatDelivery::Steered);
    // The idle teammate can answer immediately, while the original DM
    // response is still in flight. Hold the team socket through the correction.
    let (team_socket, other) = busy_chat_request(&listener).await;
    let text = wire_user_text(&other);
    assert!(text.contains("group-only-marker"));
    assert!(!text.contains("dm-only-marker") && !text.contains("skip-memory-action"));
    send_response(
        socket,
        200,
        &single_tool_turn(
            "stale-write",
            "memory_save",
            json!({"content":"stale-state-marker"}),
        ),
    )
    .await;
    let (socket, latest) = busy_chat_request(&listener).await;
    let text = wire_user_text(&latest);
    assert!(text.contains("dm-only-marker") && text.contains("skip-memory-action"));
    assert!(!text.contains("group-only-marker"));
    assert!(tool_result(&latest, "stale-write").contains("Skipped before execution"));
    assert!(engine.memories(Some("assistant"), None).unwrap().is_empty());
    reply_to_chat(socket, "dm-finished").await;
    reply_to_chat(team_socket, "group-finished").await;
    finished(&engine, &active.task_id).await;
    finished(&engine, &unrelated.task_id).await;
    assert!(engine.memories(Some("assistant"), None).unwrap().is_empty());
    engine.shutdown().await;
}

#[tokio::test]
async fn busy_chat_steering_wakes_a_pending_approval_and_stop_does_not_replay_an_undelivered_message()
 {
    for (stop, approve_immediately) in [(false, false), (false, true), (true, false)] {
        let (root, mut engine, listener) = busy_chat_fixture(BusyMessageMode::Steer, true).await;
        let chat = engine.open_main_thread("assistant").unwrap();
        let active = engine
            .submit_chat_message(&chat.id, "start-approval-chat".into(), vec![])
            .unwrap();
        let (socket, _) = busy_chat_request(&listener).await;
        send_response(
            socket,
            200,
            &single_tool_turn(
                "pending-write",
                "memory_save",
                json!({"content":"unapproved-effect"}),
            ),
        )
        .await;
        let approval = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(approval) = engine
                    .bootstrap()
                    .unwrap()
                    .approvals
                    .into_iter()
                    .find(|a| a.task_id == active.task_id)
                {
                    break approval;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("tool approval must be visible");
        let correction = engine
            .submit_chat_message(&chat.id, "waiting-steer-marker".into(), vec![])
            .unwrap();
        assert_eq!(correction.delivery, ChatDelivery::Steered);
        assert_eq!(correction.task_id, active.task_id);
        if stop {
            // No yield since submission: the active task has not yet taken a
            // model boundary that could consume the steering message.
            engine.stop_task(&active.task_id).unwrap();
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    if engine
                        .bootstrap()
                        .unwrap()
                        .tasks
                        .iter()
                        .any(|t| t.id == active.task_id && t.status == "cancelled")
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("Stop must cancel the run waiting for approval");
            engine.shutdown().await;
            drop(engine);
            engine = Engine::open(root.path().into()).unwrap();
            assert_eq!(
                engine.settings().unwrap().busy_message_mode,
                BusyMessageMode::Steer
            );
            let next = engine
                .submit_chat_message(&chat.id, "explicit-followup-marker".into(), vec![])
                .unwrap();
            assert_ne!(next.task_id, active.task_id);
            let (socket, request) = busy_chat_request(&listener).await;
            let text = wire_user_text(&request);
            assert!(text.contains("explicit-followup-marker"));
            assert!(
                !text.contains("waiting-steer-marker"),
                "cancelled steer was replayed as a new request"
            );
            reply_to_chat(socket, "follow-up-finished").await;
            finished(&engine, &next.task_id).await;
        } else {
            // An unanswered approval must wake, and a stale affirmative click
            // racing its dismissal must not authorize the superseded effect.
            if approve_immediately {
                let _ = engine.resolve_approval(&approval.id, true);
            }
            let (socket, request) = busy_chat_request(&listener).await;
            assert_eq!(
                wire_user_text(&request)
                    .matches("waiting-steer-marker")
                    .count(),
                1
            );
            assert!(tool_result(&request, "pending-write").contains("Skipped before execution"));
            assert!(engine.bootstrap().unwrap().approvals.is_empty());
            assert!(
                engine.resolve_approval(&approval.id, true).is_err(),
                "obsolete approval remained actionable"
            );
            reply_to_chat(socket, "correction-finished").await;
            finished(&engine, &active.task_id).await;
        }
        let archive = engine.messages(&chat.id).unwrap();
        assert_eq!(
            archive
                .iter()
                .filter(|m| m.role == "user" && m.content == "waiting-steer-marker")
                .count(),
            1
        );
        assert!(engine.memories(Some("assistant"), None).unwrap().is_empty());
        assert!(engine.bootstrap().unwrap().approvals.is_empty());
        engine.shutdown().await;
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn busy_chat_steer_stops_a_running_shell_and_descendants_while_queue_waits() {
    for mode in [BusyMessageMode::Steer, BusyMessageMode::Queue] {
        let (_root, engine, listener) = busy_chat_fixture(mode, false).await;
        let mut orbit = engine.orbit("assistant").unwrap();
        orbit.autonomy = "trusted".into();
        engine.save_orbit(orbit).unwrap();
        let chat = engine.open_main_thread("assistant").unwrap();
        let work = tempfile::tempdir().unwrap();
        let first = engine
            .submit_chat_message(&chat.id, "original-request".into(), vec![])
            .unwrap();
        let (socket, _) = busy_chat_request(&listener).await;
        let command = "sh -c 'echo $$ > child.pid; echo working; while [ ! -f release ]; do sleep 0.05; done; echo finished > completed' & wait";
        let call = json!({"role":"assistant","tool_calls":[
            {"index":0,"id":"long","type":"function","function":{"name":"shell_run",
                "arguments":json!({"shell":"/bin/sh","command":command,"workingDirectory":work.path(),"timeoutSeconds":30}).to_string()}},
            {"index":1,"id":"remaining","type":"function","function":{"name":"project_list","arguments":"{}"}}
        ]});
        send_response(socket, 200, &response(call, "tool_calls")).await;
        // Observe output from a real child before submitting the new input.
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if engine.messages(&chat.id).unwrap().iter().any(|message| {
                    message.tool_activity.as_ref().is_some_and(|activity| {
                        activity.status == "running" && activity.output.contains("working")
                    })
                }) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("shell never began streaming");
        let pid = std::fs::read_to_string(work.path().join("child.pid")).unwrap();
        let follow = engine
            .submit_chat_message(&chat.id, "new-instruction".into(), vec![])
            .unwrap();
        if mode == BusyMessageMode::Queue {
            assert_eq!(follow.delivery, ChatDelivery::Queued);
            std::fs::write(work.path().join("release"), "").unwrap();
        }
        let (socket, request) = busy_chat_request(&listener).await;
        match mode {
            BusyMessageMode::Steer => {
                assert_eq!(follow.delivery, ChatDelivery::Steered);
                assert_eq!(follow.task_id, first.task_id);
                assert_eq!(
                    wire_user_text(&request).matches("new-instruction").count(),
                    1
                );
                assert!(tool_result(&request, "long").contains("partial changes"));
                assert!(tool_result(&request, "long").contains("resume only if still needed"));
                assert!(tool_result(&request, "remaining").contains("Skipped before execution"));
                let messages = engine.messages(&chat.id).unwrap();
                let card = messages
                    .iter()
                    .filter_map(|m| m.tool_activity.as_ref())
                    .find(|a| a.call_id == "long")
                    .unwrap();
                assert_eq!(card.status, "cancelled");
                assert!(card.output.contains("working"));
                assert!(card.output.contains("Interrupted"));
                assert!(!card.output.contains("resume only if still needed"));
                // An exited child can briefly appear as a zombie until reaped.
                let state = format!("/proc/{}/status", pid.trim());
                tokio::time::timeout(Duration::from_secs(3), async {
                    while let Ok(status) = std::fs::read_to_string(&state) {
                        if status.contains("(zombie)") {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                })
                .await
                .expect("the shell's child is still running");
                assert!(!work.path().join("completed").exists());
                // Already settled calls and future calls share the same run,
                // but a new tool must receive a fresh cancellation token.
                send_response(
                    socket,
                    200,
                    &single_tool_turn("fresh", "project_list", json!({})),
                )
                .await;
                let (socket, next) = busy_chat_request(&listener).await;
                assert_eq!(tool_result(&next, "fresh"), "[]");
                reply_to_chat(socket, "Switched directions.").await;
            }
            BusyMessageMode::Queue => {
                assert_eq!(tool_result(&request, "remaining"), "[]");
                assert!(tool_result(&request, "long").contains("exitCode"));
                assert!(!wire_user_text(&request).contains("new-instruction"));
                assert!(work.path().join("completed").exists());
                reply_to_chat(socket, "Finished the first request.").await;
                let (socket, next) = busy_chat_request(&listener).await;
                assert!(wire_user_text(&next).contains("new-instruction"));
                reply_to_chat(socket, "Finished the follow-up.").await;
            }
        }
        finished(&engine, &first.task_id).await;
        finished(&engine, &follow.task_id).await;
        engine.shutdown().await;
    }
}

#[tokio::test]
async fn busy_chat_steering_interrupts_an_inflight_delegate_and_keeps_the_lead() {
    let (_root, engine, listener) = busy_chat_fixture(BusyMessageMode::Steer, false).await;
    let mut child = engine.orbit("assistant").unwrap();
    child.id = "specialist".into();
    child.name = "Specialist".into();
    engine.save_orbit(child).unwrap();
    let group = engine
        .create_conversation(
            vec!["assistant".into(), "specialist".into()],
            "assistant".into(),
            "Team".into(),
            None,
        )
        .unwrap();
    let lead = engine
        .submit_chat_message(&group.id, "original-lead-instruction".into(), vec![])
        .unwrap();
    let (socket, _) = busy_chat_request(&listener).await;
    send_response(
        socket,
        200,
        &single_tool_turn(
            "already-started",
            "orbit_delegate",
            json!({"orbitId":"specialist","task":"specialist-instruction"}),
        ),
    )
    .await;
    let (socket, specialist_first) = busy_chat_request(&listener).await;
    assert!(wire_user_text(&specialist_first).contains("specialist-instruction"));
    let steer = engine
        .submit_chat_message(&group.id, "change-lead-output".into(), vec![])
        .unwrap();
    assert_eq!(steer.delivery, ChatDelivery::Steered);
    assert_eq!(steer.task_id, lead.task_id);
    // Keep the specialist's socket unanswered. Steering should cancel
    // just that call and wake the lead without waiting for a response.
    let (next, lead_next) = busy_chat_request(&listener).await;
    drop(socket);
    assert!(
        tool_result(&lead_next, "already-started").contains("Interrupted by the user's correction")
    );
    assert!(
        engine
            .bootstrap()
            .unwrap()
            .tasks
            .iter()
            .any(|task| { task.orbit_id == "specialist" && task.status == "cancelled" })
    );
    assert_eq!(
        wire_user_text(&lead_next)
            .matches("change-lead-output")
            .count(),
        1
    );
    reply_to_chat(next, "changed-lead-answer").await;
    finished(&engine, &lead.task_id).await;
    assert_eq!(engine.bootstrap().unwrap().tasks.len(), 2);
    engine.shutdown().await;
}

async fn exercise_model_turn_limits(unlimited: bool) {
    let directory = tempfile::tempdir().unwrap();
    let engine = Engine::open(directory.path().into()).unwrap();
    common::add_assistant(&engine);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    configure(
        &engine,
        format!("http://{}/v1", listener.local_addr().unwrap()),
        false,
    )
    .await;
    let mut specialist = engine.orbit("assistant").unwrap();
    specialist.id = "reviewer".into();
    specialist.name = "Reviewer".into();
    engine.save_orbit(specialist).unwrap();
    let mut settings = engine.settings().unwrap();
    assert!(!settings.unlimited_model_turns);
    settings.max_concurrent = 1;
    settings.unlimited_model_turns = unlimited;
    engine.save_settings(settings).unwrap();
    drop(engine);
    let engine = Engine::open(directory.path().into()).unwrap();
    assert_eq!(engine.settings().unwrap().unlimited_model_turns, unlimited);
    let chat = engine
        .create_conversation(
            vec!["assistant".into(), "reviewer".into()],
            "assistant".into(),
            "Review team".into(),
            None,
        )
        .unwrap();
    let lead = engine
        .send_message(&chat.id, "Review the project with a teammate.".into())
        .unwrap();
    let mut pending_summaries = Vec::new();
    let (socket, _) = next_context_turn(&listener, &mut pending_summaries).await;
    send_response(
        socket,
        200,
        &single_tool_turn(
            "delegate",
            "orbit_delegate",
            json!({"orbitId":"reviewer","task":"Review the project."}),
        ),
    )
    .await;

    // A numeric limit applies when a tool result requires one more model turn.
    // Each request after the first must carry the preceding tool's actual result.
    let child_tools = if unlimited { 19 } else { 16 };
    for turn in 1..=child_tools {
        let (socket, request) = next_context_turn(&listener, &mut pending_summaries).await;
        if turn > 1 {
            assert_eq!(tool_result(&request, &format!("review-{}", turn - 1)), "[]");
        }
        send_response(
            socket,
            200,
            &single_tool_turn(&format!("review-{turn}"), "project_list", json!({})),
        )
        .await;
    }
    if unlimited {
        let (socket, request) = next_context_turn(&listener, &mut pending_summaries).await;
        assert_eq!(tool_result(&request, "review-19"), "[]");
        send_response(
            socket,
            200,
            &response(json!({"content":"Reviewed all projects."}), "stop"),
        )
        .await;
    }
    let lead_tools_end = if unlimited { 39 } else { 32 };
    for turn in 2..=lead_tools_end {
        let (socket, request) = next_context_turn(&listener, &mut pending_summaries).await;
        assert_eq!(
            request["messages"]
                .to_string()
                .contains("Review progress before calling more tools."),
            turn == 24,
        );
        if turn == 2 {
            let result = tool_result(&request, "delegate");
            if unlimited {
                assert_eq!(result, "Reviewed all projects.");
            } else {
                assert!(result.contains("Reached the 16-turn limit"), "{result}");
            }
        } else {
            assert_eq!(tool_result(&request, &format!("lead-{}", turn - 1)), "[]");
        }
        send_response(
            socket,
            200,
            &single_tool_turn(&format!("lead-{turn}"), "project_list", json!({})),
        )
        .await;
    }
    if unlimited {
        let (socket, request) = next_context_turn(&listener, &mut pending_summaries).await;
        assert_eq!(tool_result(&request, "lead-39"), "[]");
        send_response(
            socket,
            200,
            &response(json!({"content":"Finished the forty-turn review."}), "stop"),
        )
        .await;
        finished(&engine, &lead.id).await;
    }
    let tasks = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let tasks = engine.bootstrap().unwrap().tasks;
            if tasks.len() == 2
                && tasks
                    .iter()
                    .all(|t| matches!(t.status.as_str(), "completed" | "failed"))
            {
                break tasks;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("both runs must reach a terminal state");
    for (actor, limit) in [("assistant", 32), ("reviewer", 16)] {
        let task = tasks.iter().find(|t| t.orbit_id == actor).unwrap();
        if unlimited {
            assert_eq!(task.status, "completed");
        } else {
            assert_eq!(task.status, "failed");
            let error = task.error.as_deref().unwrap();
            assert!(
                error.contains(&format!("Reached the {limit}-turn limit")),
                "{error}"
            );
            assert!(error.contains("select Unlimited"), "{error}");
        }
    }
    let archive = engine.messages(&chat.id).unwrap();
    let tool_calls: Vec<_> = archive
        .iter()
        .filter_map(|m| m.tool_activity.as_ref())
        .filter(|activity| activity.name == "project_list")
        .map(|activity| activity.call_id.as_str())
        .collect();
    assert_eq!(tool_calls.len(), child_tools + lead_tools_end - 1);
    for turn in 1..=child_tools {
        assert!(tool_calls.contains(&format!("review-{turn}").as_str()));
    }
    for turn in 2..=lead_tools_end {
        assert!(tool_calls.contains(&format!("lead-{turn}").as_str()));
    }

    if unlimited {
        let followup = engine
            .send_message(&chat.id, "Wait for a fresh review.".into())
            .unwrap();
        let (held_socket, request) = next_context_turn(&listener, &mut pending_summaries).await;
        assert!(
            request["messages"]
                .to_string()
                .contains("Wait for a fresh review.")
        );
        engine.stop_task(&followup.id).unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if engine
                    .bootstrap()
                    .unwrap()
                    .tasks
                    .iter()
                    .any(|t| t.id == followup.id && t.status == "cancelled")
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("unlimited runs must still cancel with an open provider response");
        drop(held_socket);
    }
    engine.shutdown().await;
}

#[tokio::test]
async fn default_model_turn_limits_stop_leads_at_32_and_delegates_at_16() {
    exercise_model_turn_limits(false).await;
}

#[tokio::test]
async fn unlimited_model_turns_finish_40_lead_and_20_delegated_turns_and_allow_cancellation() {
    exercise_model_turn_limits(true).await;
}

#[tokio::test]
async fn context_long_thread_compacts_on_repeated_overflows_and_reopens_with_full_archive() {
    let directory = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let engine = Engine::open(directory.path().into()).unwrap();
    common::add_assistant(&engine);
    configure(&engine, url, false).await;
    let chat = engine
        .create_conversation(
            vec!["assistant".into()],
            "assistant".into(),
            "Long conversation".into(),
            None,
        )
        .unwrap();

    let mut archive = Vec::new();
    let mut summary_inputs = Vec::new();
    for index in 0..12 {
        let padding = "Appendix row with repeated detail. ".repeat(220);
        let marker = format!("ARCHIVE-MIDDLE-{index}.");
        let prompt = format!(
            "Review ledger {index}.\n{padding}{marker}{padding}\nPreserve the ledger totals."
        );
        let answer = format!("Ledger {index} reviewed.");
        let task = engine.send_message(&chat.id, prompt.clone()).unwrap();
        // The fixture model has no catalog limit. Only a provider rejection
        // should start compaction, even as the unabridged transcript grows.
        let (socket, request) = busy_chat_request(&listener).await;
        assert!(
            request["tools"]
                .as_array()
                .is_some_and(|tools| !tools.is_empty())
        );
        let (socket, request) = if matches!(index, 5 | 10) {
            let previous = summary_inputs.len();
            reject_context(socket).await;
            let (retry_socket, retry) = next_context_turn(&listener, &mut summary_inputs).await;
            assert!(summary_inputs.len() > previous);
            assert!(retry["messages"].to_string().len() < request["messages"].to_string().len());
            if previous == 0 {
                assert!(summary_inputs[0].contains("ARCHIVE-MIDDLE-0."));
            } else {
                assert!(summary_inputs[previous].contains(&checkpoint_marker(previous)));
            }
            assert!(
                summary_inputs[previous..]
                    .iter()
                    .all(|input| !input.contains(&marker))
            );
            assert!(wire_user_text(&retry).contains(&checkpoint_marker(summary_inputs.len())));
            (retry_socket, retry)
        } else {
            (socket, request)
        };
        let messages = request["messages"].to_string();
        assert_eq!(messages.matches(&marker).count(), 1);
        send_response(socket, 200, &response(json!({"content":answer}), "stop")).await;
        finished(&engine, &task.id).await;
        archive.push(("user", prompt));
        archive.push(("assistant", answer));
    }
    engine.shutdown().await;
    drop(engine);

    let reopened = Engine::open(directory.path().into()).unwrap();
    let visible = reopened.messages(&chat.id).unwrap();
    assert_eq!(visible.len(), archive.len());
    for (message, (role, content)) in visible.iter().zip(&archive) {
        assert_eq!(message.role, *role);
        assert!(
            message.content == *content,
            "archive message {} changed",
            message.id
        );
    }
    let resumed = "Report the remaining ledger action after reopening.";
    let task = reopened.send_message(&chat.id, resumed.into()).unwrap();
    let (socket, request) = busy_chat_request(&listener).await;
    let messages = request["messages"].to_string();
    assert!(messages.contains(&checkpoint_marker(summary_inputs.len())));
    assert!(messages.contains(resumed) && messages.contains("Ledger 11 reviewed."));
    assert!(
        !messages.contains("ARCHIVE-MIDDLE-0."),
        "reopening replayed archived raw text"
    );
    send_response(
        socket,
        200,
        &response(json!({"content":"Continue reviewing."}), "stop"),
    )
    .await;
    finished(&reopened, &task.id).await;
    reopened.shutdown().await;
}

#[tokio::test]
async fn context_overflow_retries_pending_step_with_smaller_history_and_executes_tool_once() {
    let directory = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let engine = Engine::open(directory.path().into()).unwrap();
    common::add_assistant(&engine);
    configure(&engine, url, false).await;
    let chat = engine
        .create_conversation(
            vec!["assistant".into()],
            "assistant".into(),
            "Overflow".into(),
            None,
        )
        .unwrap();
    let mut summary_inputs = Vec::new();
    let prior = format!(
        "Keep the rehearsal date. {}",
        "Archived rehearsal details. ".repeat(250)
    );
    let first = engine.send_message(&chat.id, prior.clone()).unwrap();
    let (socket, _) = busy_chat_request(&listener).await;
    send_response(
        socket,
        200,
        &response(json!({"content":"Date retained."}), "stop"),
    )
    .await;
    finished(&engine, &first.id).await;

    // Give Rig enough recent history to keep a suffix while folding the
    // older conversation. The pending tool call must stay with its result.
    let recent = format!("Recent notes. {}", "Rehearsal instructions. ".repeat(2_000));
    let second = engine.send_message(&chat.id, recent).unwrap();
    let (socket, _) = busy_chat_request(&listener).await;
    reply_to_chat(socket, "Recent notes reviewed.").await;
    finished(&engine, &second.id).await;

    let prompt = "Save the rehearsal color once.";
    let task = engine.send_message(&chat.id, prompt.into()).unwrap();
    let (socket, _) = busy_chat_request(&listener).await;
    let call = json!({"role":"assistant","tool_calls":[{
        "index":0, "id":"only-write", "type":"function",
        "function":{"name":"memory_save","arguments":json!({"content":"Rehearsal color is blue","shared":false}).to_string()}
    }]});
    send_response(socket, 200, &response(call, "tool_calls")).await;
    let (socket, rejected) = busy_chat_request(&listener).await;
    let tool_feedback = tool_result(&rejected, "only-write");
    reject_context(socket).await;

    let (socket, retry) = next_context_turn(&listener, &mut summary_inputs).await;
    assert!(
        summary_inputs
            .iter()
            .any(|input| input.contains("Keep the rehearsal date."))
    );
    let checkpoint = checkpoint_marker(summary_inputs.len());
    let retry_messages = retry["messages"].to_string();
    assert!(retry_messages.len() < rejected["messages"].to_string().len());
    assert_eq!(retry["tools"], rejected["tools"]);
    assert!(retry_messages.contains(&checkpoint));
    assert!(!retry_messages.contains("Keep the rehearsal date."));
    assert!(retry_messages.contains("Recent notes reviewed."));
    assert_eq!(retry_messages.matches(prompt).count(), 1);
    assert_eq!(tool_result(&retry, "only-write"), tool_feedback);
    assert_eq!(
        retry["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["tool_calls"]
                .as_array()
                .is_some_and(|calls| calls.iter().any(|c| c["id"] == "only-write")))
            .count(),
        1
    );
    send_response(
        socket,
        200,
        &response(json!({"content":"Saved once."}), "stop"),
    )
    .await;
    finished(&engine, &task.id).await;
    let archive = engine.messages(&chat.id).unwrap();
    assert_eq!(
        archive
            .iter()
            .filter(|m| m.role == "user" && m.content == prior)
            .count(),
        1
    );
    assert_eq!(
        archive
            .iter()
            .filter(|m| m.role == "user" && m.content == prompt)
            .count(),
        1
    );
    assert_eq!(
        archive
            .iter()
            .filter(|m| m
                .tool_activity
                .as_ref()
                .is_some_and(|a| a.call_id == "only-write"))
            .count(),
        1
    );
    let saved = engine.memories(Some("assistant"), None).unwrap();
    assert_eq!(
        saved
            .iter()
            .filter(|memory| memory.content == "Rehearsal color is blue")
            .count(),
        1
    );
    let next = engine
        .send_message(&chat.id, "What was the rehearsal color?".into())
        .unwrap();
    let (socket, request) = busy_chat_request(&listener).await;
    assert!(request["messages"].to_string().contains(&checkpoint));
    assert!(
        !engine
            .messages(&chat.id)
            .unwrap()
            .iter()
            .any(|m| m.content.contains(&checkpoint))
    );
    send_response(socket, 200, &response(json!({"content":"Blue."}), "stop")).await;
    finished(&engine, &next.id).await;
    engine.shutdown().await;
}

#[tokio::test]
async fn memory_tools_create_search_and_update_without_changing_the_shared_audience() {
    let directory = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let engine = Engine::open(directory.path().into()).unwrap();
    common::add_assistant(&engine);
    configure(
        &engine,
        format!("http://{}/v1", listener.local_addr().unwrap()),
        false,
    )
    .await;
    let mut teammate = engine.orbit("assistant").unwrap();
    teammate.name = "Mira".into();
    teammate.id = "mira".into();
    engine.save_orbit(teammate).unwrap();
    let chat = engine
        .create_conversation(
            vec!["assistant".into()],
            "assistant".into(),
            "Memory".into(),
            None,
        )
        .unwrap();
    let task = engine
        .send_message(
            &chat.id,
            "Keep my preference private and move our shared rehearsal to Friday.".into(),
        )
        .unwrap();

    let next = || tokio::time::timeout(Duration::from_secs(10), receive_request(&listener));
    let call = |id: &str, name: &str, arguments: Value| {
        response(
            json!({"role":"assistant","tool_calls":[{
                "index":0, "id":id, "type":"function",
                "function":{"name":name, "arguments":arguments.to_string()}
            }]}),
            "tool_calls",
        )
    };
    let assert_audience = |memory: &Value, orbits: &[&str]| {
        assert_eq!(memory["orbitIds"], json!(orbits));
        assert_eq!(memory["projectIds"], json!([]));
        assert!(memory.get("spriteIds").is_none() && memory.get("spriteId").is_none());
        assert!(memory["id"].as_str().is_some_and(|id| !id.is_empty()));
    };
    let (socket, request) = next().await.unwrap();
    let tools = request["tools"].as_array().unwrap();
    let save = &tools
        .iter()
        .find(|tool| tool["function"]["name"] == "memory_save")
        .unwrap()["function"]["parameters"];
    assert!(
        tools
            .iter()
            .any(|tool| tool["function"]["name"] == "memory_search")
    );
    let properties = save["properties"].as_object().unwrap();
    assert_eq!(
        properties.len(),
        5,
        "only canonical parameters should be advertised"
    );
    assert_eq!(properties["content"]["type"], "string");
    assert!(
        save["required"]
            .as_array()
            .unwrap()
            .contains(&json!("content"))
    );
    for field in ["memoryId", "scope", "orbitIds", "projectIds"] {
        let types = properties[field]["type"].as_array().unwrap();
        assert!(types.contains(&json!("null")), "expected nullable {field}");
    }
    let scopes = properties["scope"]["enum"].as_array().unwrap();
    for scope in ["system", "orbit", "project"] {
        assert!(scopes.contains(&json!(scope)), "missing scope {scope}");
    }
    let create = json!({
        "content":"I prefer printed schedules.", "memoryId":" ", "scope":null,
        "orbitIds":null, "projectIds":null
    });
    send_response(socket, 200, &call("private", "memory_save", create)).await;
    let (socket, request) = next().await.unwrap();
    let private: Value = serde_json::from_str(tool_result(&request, "private")).unwrap();
    assert_audience(&private, &["assistant"]);
    send_response(
        socket,
        200,
        &call(
            "shared",
            "memory_save",
            json!({
                "content":"Our rehearsal is Thursday.", "memoryId":null, "scope":"orbit",
                "orbitIds":["assistant","mira"], "projectIds":null
            }),
        ),
    )
    .await;

    let (socket, request) = next().await.unwrap();
    let shared: Value = serde_json::from_str(tool_result(&request, "shared")).unwrap();
    assert_audience(&shared, &["assistant", "mira"]);
    assert_ne!(private["id"], shared["id"]);
    send_response(
        socket,
        200,
        &call("list", "memory_search", json!({"query":null})),
    )
    .await;
    let (socket, request) = next().await.unwrap();
    let listed: Vec<Value> = serde_json::from_str(tool_result(&request, "list")).unwrap();
    assert_eq!(listed.len(), 2);
    let found = listed
        .iter()
        .find(|m| m["content"] == "Our rehearsal is Thursday.")
        .unwrap();
    assert_audience(found, &["assistant", "mira"]);
    assert_eq!(found["id"], shared["id"]);
    // Blank sharing fields leave the existing audience in place.
    send_response(
        socket,
        200,
        &call(
            "update",
            "memory_save",
            json!({
                "content":"Our rehearsal is Friday.", "memoryId":found["id"], "scope":" ",
                "orbitIds":null, "projectIds":[], "shared":false
            }),
        ),
    )
    .await;

    let (socket, request) = next().await.unwrap();
    let updated: Value = serde_json::from_str(tool_result(&request, "update")).unwrap();
    assert_eq!(updated["id"], found["id"]);
    assert_audience(&updated, &["assistant", "mira"]);
    send_response(
        socket,
        200,
        &call("find", "memory_search", json!({"query":"rehearsal"})),
    )
    .await;
    let (socket, request) = next().await.unwrap();
    let matches: Vec<Value> = serde_json::from_str(tool_result(&request, "find")).unwrap();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0]["id"], shared["id"]);
    assert_audience(&matches[0], &["assistant", "mira"]);
    assert_eq!(matches[0]["content"], "Our rehearsal is Friday.");
    send_response(
        socket,
        200,
        &response(
            json!({"content":"The shared rehearsal was updated."}),
            "stop",
        ),
    )
    .await;
    finished(&engine, &task.id).await;

    assert_eq!(engine.memories(None, None).unwrap().len(), 2);
    let peer_view = engine.memories(Some("mira"), None).unwrap();
    assert_eq!(peer_view.len(), 1);
    assert_eq!(peer_view[0].id, shared["id"].as_str().unwrap());
    assert_eq!(peer_view[0].content, "Our rehearsal is Friday.");
    engine.shutdown().await;
}

#[tokio::test]
async fn model_can_repair_missing_checklist_ids_after_repeated_failures() {
    let root = tempfile::tempdir().unwrap();
    let engine = Engine::open(root.path().into()).unwrap();
    common::add_assistant(&engine);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    configure(
        &engine,
        format!("http://{}/v1", listener.local_addr().unwrap()),
        false,
    )
    .await;
    let main = engine.open_main_thread("assistant").unwrap();
    let task = engine
        .send_message(&main.id, "Track my checklist.".into())
        .unwrap();
    let next = || tokio::time::timeout(Duration::from_secs(10), receive_request(&listener));
    let call = |id: &str, steps: Value| {
        response(
            json!({"role":"assistant","tool_calls":[{
                "index":0,"id":id,"type":"function","function":{"name":"task_checklist","arguments":json!({"steps":steps}).to_string()}
            }]}),
            "tool_calls",
        )
    };

    let (socket, _) = next().await.unwrap();
    send_response(
        socket,
        200,
        &call("create", json!([{"title":"Verify example"}])),
    )
    .await;
    let (mut socket, request) = next().await.unwrap();
    let saved: Value = serde_json::from_str(tool_result(&request, "create")).unwrap();
    let id = saved["steps"][0]["id"].as_str().unwrap();
    for attempt in 0..4 {
        let call_id = format!("stale-{attempt}");
        send_response(
            socket,
            200,
            &call(&call_id, json!([{"id":"made-up","status":"completed"}])),
        )
        .await;
        let (new_socket, after_failure) = next().await.unwrap();
        let hint = tool_result(&after_failure, &call_id);
        assert!(hint.contains(id) && hint.contains("Verify example") && hint.contains("omit id"));
        socket = new_socket;
    }
    let mut returned_item = saved["steps"][0].clone();
    returned_item["status"] = json!("completed");
    send_response(socket, 200, &call("repair", json!([returned_item]))).await;
    let (socket, repaired) = next().await.unwrap();
    let result: Value = serde_json::from_str(tool_result(&repaired, "repair")).unwrap();
    assert_eq!(result["steps"][0]["id"], id);
    assert_eq!(result["steps"][0]["status"], "completed");
    send_response(
        socket,
        200,
        &response(json!({"content":"The checklist was updated."}), "stop"),
    )
    .await;
    finished(&engine, &task.id).await;
    assert_eq!(result["steps"].as_array().unwrap().len(), 1);
    engine.shutdown().await;
}

#[tokio::test]
async fn actionable_checklist_continues_in_the_same_run_without_replaying_work() {
    let update = |call: &str, args: Value| {
        response(
            json!({"role":"assistant","tool_calls":[
                {"index":0,"id":call,"type":"function","function":{"name":"task_checklist","arguments":args.to_string()}}
            ]}),
            "tool_calls",
        )
    };
    let (url, server) = fixture(vec![
        update(
            "plan",
            json!({"followThrough":true,"steps":[{"title":"Review supplied totals"}]}),
        ),
        response(json!({"content":"I have my checklist."}), "stop"),
        update(
            "done",
            json!({"steps":[{"title":"Review supplied totals","status":"completed"}]}),
        ),
        response(json!({"content":"The totals are verified."}), "stop"),
    ])
    .await;
    let directory = tempfile::tempdir().unwrap();
    let engine = Engine::open(directory.path().into()).unwrap();
    common::add_assistant(&engine);
    configure(&engine, url, false).await;
    let main = engine.open_main_thread("assistant").unwrap();
    let task = engine
        .send_message(&main.id, "Verify these totals and follow through.".into())
        .unwrap();
    finished(&engine, &task.id).await;
    let requests = tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
    assert!(
        requests[2]["messages"]
            .to_string()
            .contains("Solar task progress")
    );
    assert_eq!(requests.len(), 4);
    let checked: Value = serde_json::from_str(tool_result(&requests[3], "done")).unwrap();
    assert_eq!(checked["steps"].as_array().unwrap().len(), 1);
    assert_eq!(checked["steps"][0]["status"], "completed");
    engine.shutdown().await;
}

#[tokio::test]
async fn checklist_delegation_runs_in_a_separate_thread_and_returns_once_to_parent() {
    let root = tempfile::tempdir().unwrap();
    let engine = Engine::open(root.path().into()).unwrap();
    common::add_assistant(&engine);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    configure(
        &engine,
        format!("http://{}/v1", listener.local_addr().unwrap()),
        false,
    )
    .await;
    let main = engine.open_main_thread("assistant").unwrap();
    let task = engine
        .send_message(
            &main.id,
            "parent-only marker; delegate one checklist item.".into(),
        )
        .unwrap();
    let next = || tokio::time::timeout(Duration::from_secs(10), receive_request(&listener));
    let call = |id: &str, name: &str, args: Value| {
        response(
            json!({"role":"assistant","tool_calls":[{
                "index":0,"id":id,"type":"function","function":{"name":name,"arguments":args.to_string()}
            }]}),
            "tool_calls",
        )
    };

    let (socket, _) = next().await.unwrap();
    send_response(
        socket,
        200,
        &call(
            "plan",
            "task_checklist",
            json!({"steps":[{"title":"Check spelling"}]}),
        ),
    )
    .await;
    let (socket, parent) = next().await.unwrap();
    let checklist: Value = serde_json::from_str(tool_result(&parent, "plan")).unwrap();
    let item = &checklist["steps"][0]["id"];
    assert!(item.is_string());
    let args = json!({"itemId":item,"brief":"Inspect the word lunar."});
    send_response(socket, 200, &call("child", "task_delegate", args.clone())).await;
    let (socket, request) = next().await.unwrap();
    assert!(
        request["messages"]
            .to_string()
            .contains("Inspect the word lunar.")
    );
    assert!(
        !request["messages"]
            .to_string()
            .contains("parent-only marker")
    );
    send_response(
        socket,
        200,
        &response(json!({"content":"Lunar is spelled correctly."}), "stop"),
    )
    .await;
    let (socket, parent) = next().await.unwrap();
    let result: Value = serde_json::from_str(tool_result(&parent, "child")).unwrap();
    assert_eq!(result["result"], "Lunar is spelled correctly.");
    assert_eq!(result["status"], "completed");
    assert_eq!(result["existing"], false);
    let child_id = result["conversationId"].as_str().unwrap().to_owned();
    let child = engine
        .bootstrap()
        .unwrap()
        .conversations
        .into_iter()
        .find(|thread| thread.id == child_id)
        .unwrap();
    assert_eq!(
        child.parent_conversation_id.as_deref(),
        Some(main.id.as_str())
    );
    assert_eq!(child.parent_item_id.as_deref(), item.as_str());
    assert_eq!(child.orbit_ids, main.orbit_ids);
    assert!(!child.main_thread);

    send_response(socket, 200, &call("again", "task_delegate", args)).await;
    let (socket, parent) = next().await.unwrap();
    let retry: Value = serde_json::from_str(tool_result(&parent, "again")).unwrap();
    assert_eq!(retry["existing"], true);
    assert_eq!(retry["conversationId"], child_id);
    assert_eq!(retry["status"], "completed");
    assert!(retry["next"].as_str().unwrap().contains("thread_read"));
    send_response(
        socket,
        200,
        &call(
            "finish-item",
            "task_checklist",
            json!({"steps":[{"id":item,"status":"completed"}]}),
        ),
    )
    .await;
    let (socket, _) = next().await.unwrap();
    send_response(
        socket,
        200,
        &response(json!({"content":"Review complete."}), "stop"),
    )
    .await;
    finished(&engine, &task.id).await;
    assert_eq!(
        engine
            .bootstrap()
            .unwrap()
            .tasks
            .iter()
            .filter(|run| run.conversation_id == child_id)
            .count(),
        1
    );
    assert!(
        engine
            .messages(&child_id)
            .unwrap()
            .iter()
            .any(|m| m.content.contains("spelled correctly"))
    );
    assert!(
        engine
            .messages(&main.id)
            .unwrap()
            .iter()
            .any(|m| m.content == "Review complete.")
    );
    engine.shutdown().await;
}

#[tokio::test]
async fn repeated_delegation_reports_the_original_child_failure_without_relaunching_it() {
    let root = tempfile::tempdir().unwrap();
    let engine = Engine::open(root.path().into()).unwrap();
    common::add_assistant(&engine);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    configure(
        &engine,
        format!("http://{}/v1", listener.local_addr().unwrap()),
        false,
    )
    .await;
    let mut specialist = engine.orbit("assistant").unwrap();
    specialist.id = "reviewer".into();
    specialist.name = "Reviewer".into();
    engine.save_orbit(specialist).unwrap();
    let parent = engine
        .create_conversation(
            vec!["assistant".into(), "reviewer".into()],
            "assistant".into(),
            "Project review".into(),
            None,
        )
        .unwrap();
    let run = engine
        .send_message(&parent.id, "Delegate one item to Reviewer.".into())
        .unwrap();
    let call = |id: &str, name: &str, args: Value| {
        response(
            json!({"role":"assistant","tool_calls":[{
                "index":0,"id":id,"type":"function","function":{"name":name,"arguments":args.to_string()}
            }]}),
            "tool_calls",
        )
    };
    let next = || tokio::time::timeout(Duration::from_secs(10), receive_request(&listener));
    let (socket, _) = next().await.unwrap();
    send_response(
        socket,
        200,
        &call(
            "blank",
            "task_delegate",
            json!({"itemId":"   ","orbitId":null,"brief":null}),
        ),
    )
    .await;
    let (socket, request) = next().await.unwrap();
    assert!(tool_result(&request, "blank").contains("saved itemId from task_checklist"));
    send_response(
        socket,
        200,
        &call(
            "create",
            "task_checklist",
            json!({"steps":[{"title":"Review the release notes"}]}),
        ),
    )
    .await;
    let (socket, request) = next().await.unwrap();
    let items: Value = serde_json::from_str(tool_result(&request, "create")).unwrap();
    let item = items["steps"][0]["id"].as_str().unwrap();
    send_response(
        socket,
        200,
        &call(
            "first",
            "task_delegate",
            json!({"itemId":item,"orbitId":"reviewer","brief":null}),
        ),
    )
    .await;
    let (socket, _) = next().await.unwrap();
    send_response(socket, 400, "invalid request").await;
    let (socket, request) = next().await.unwrap();
    let first: Value = serde_json::from_str(tool_result(&request, "first")).unwrap();
    assert_eq!(first["existing"], false);
    assert_eq!(first["status"], "failed");
    assert_eq!(first["orbitId"], "reviewer");
    assert!(
        first["error"]
            .as_str()
            .is_some_and(|error| !error.is_empty())
    );
    assert!(first.get("result").is_none());
    send_response(
        socket,
        200,
        &call(
            "repeat",
            "task_delegate",
            json!({"itemId":item,"orbitId":null,"brief":"   "}),
        ),
    )
    .await;
    let (socket, request) = next().await.unwrap();
    let repeated: Value = serde_json::from_str(tool_result(&request, "repeat")).unwrap();
    assert_eq!(repeated["existing"], true);
    for field in [
        "taskId",
        "conversationId",
        "orbitId",
        "status",
        "error",
        "next",
    ] {
        assert_eq!(repeated[field], first[field], "{field} changed on replay");
    }
    assert!(repeated["next"].as_str().unwrap().contains("thread_read"));
    send_response(socket, 200, &call("read", "task_checklist", json!({}))).await;
    let (socket, request) = next().await.unwrap();
    let items: Value = serde_json::from_str(tool_result(&request, "read")).unwrap();
    assert_eq!(items["steps"][0]["status"], "blocked");
    send_response(
        socket,
        200,
        &response(
            json!({"content":"Reviewer needs a model before continuing."}),
            "stop",
        ),
    )
    .await;
    finished(&engine, &run.id).await;
    let state = engine.bootstrap().unwrap();
    let child_runs: Vec<_> = state
        .tasks
        .iter()
        .filter(|task| task.conversation_id == first["conversationId"].as_str().unwrap())
        .collect();
    assert_eq!(child_runs.len(), 1);
    assert_eq!(child_runs[0].status, "failed");
    assert_eq!(child_runs[0].error.as_deref(), repeated["error"].as_str());
    assert!(engine.messages(&parent.id).unwrap().iter().any(|message| {
        message.role == "system"
            && message.content.contains(
                "Open its linked thread to review which actions finished before continuing.",
            )
    }));
    engine.shutdown().await;
}

#[tokio::test]
async fn delegated_checklist_child_inherits_approvals_and_parent_cancellation() {
    let root = tempfile::tempdir().unwrap();
    let engine = Engine::open(root.path().into()).unwrap();
    common::add_assistant(&engine);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    configure(
        &engine,
        format!("http://{}/v1", listener.local_addr().unwrap()),
        false,
    )
    .await;
    let mut specialist = engine.orbit("assistant").unwrap();
    specialist.id = "specialist".into();
    specialist.name = "Specialist".into();
    specialist.autonomy = "trusted".into();
    engine.save_orbit(specialist).unwrap();
    let parent = engine
        .create_conversation(
            vec!["assistant".into(), "specialist".into()],
            "assistant".into(),
            "Group review".into(),
            None,
        )
        .unwrap();
    let task = engine
        .send_message(&parent.id, "Delegate a test step.".into())
        .unwrap();
    let next = || tokio::time::timeout(Duration::from_secs(10), receive_request(&listener));
    let call = |id: &str, name: &str, args: Value| {
        response(
            json!({"role":"assistant","tool_calls":[{
                "index":0,"id":id,"type":"function","function":{"name":name,"arguments":args.to_string()}
            }]}),
            "tool_calls",
        )
    };
    let (socket, _) = next().await.unwrap();
    send_response(
        socket,
        200,
        &call(
            "plan",
            "task_checklist",
            json!({"steps":[{"title":"Inspect"}]}),
        ),
    )
    .await;
    let (socket, request) = next().await.unwrap();
    let items: Value = serde_json::from_str(tool_result(&request, "plan")).unwrap();
    let item = &items["steps"][0]["id"];
    send_response(
        socket,
        200,
        &call(
            "invalid",
            "task_delegate",
            json!({"orbitId":"outsider","itemId":item}),
        ),
    )
    .await;
    let (socket, request) = next().await.unwrap();
    assert!(tool_result(&request, "invalid").contains("already in this conversation"));
    send_response(
        socket,
        200,
        &call(
            "delegate",
            "task_delegate",
            json!({"orbitId":"specialist","itemId":item}),
        ),
    )
    .await;
    let (socket, _) = next().await.unwrap();
    send_response(
        socket,
        200,
        &call("shell", "shell_run", json!({"command":"printf hello"})),
    )
    .await;
    let child = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let state = engine.bootstrap().unwrap();
            if let Some(approval) = state
                .approvals
                .iter()
                .find(|a| a.orbit_id == "specialist" && a.tool == "shell_run")
            {
                break state
                    .tasks
                    .into_iter()
                    .find(|t| t.id == approval.task_id)
                    .unwrap();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_ne!(child.conversation_id, parent.id);
    engine.stop_task(&task.id).unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let state = engine.bootstrap().unwrap();
            if [task.id.as_str(), child.id.as_str()].iter().all(|id| {
                state
                    .tasks
                    .iter()
                    .any(|t| t.id == *id && t.status == "cancelled")
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        engine
            .messages(&parent.id)
            .unwrap()
            .iter()
            .any(|m| m.role == "system" && m.content.contains("Checklist task"))
    );
    engine.shutdown().await;
}

async fn checklist_turn(
    listener: &tokio::net::TcpListener,
    socket: tokio::net::TcpStream,
    call: &str,
    args: Value,
) -> (tokio::net::TcpStream, Value) {
    send_response(socket, 200, &single_tool_turn(call, "task_checklist", args)).await;
    let (next, request) = busy_chat_request(listener).await;
    let result: Value = serde_json::from_str(tool_result(&request, call)).unwrap();
    assert!(
        result["steps"].is_array(),
        "Checklist edit failed: {result}"
    );
    (next, result)
}

fn saved_step<'a>(result: &'a Value, title: &str) -> &'a Value {
    result["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|step| step["title"] == title)
        .unwrap_or_else(|| panic!("Missing step {title} in {result}"))
}

async fn follow_through_turn(
    listener: &tokio::net::TcpListener,
    socket: tokio::net::TcpStream,
    expected: &Value,
) -> (tokio::net::TcpStream, String) {
    reply_to_chat(socket, "I have finished.").await;
    let (next, request) = busy_chat_request(listener).await;
    // Check only the fresh instruction. Older prompts and tool results are also in history.
    let latest = request["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(latest["role"], "user");
    let feedback = latest["content"].to_string();
    for marker in [
        "Solar task progress",
        expected["id"].as_str().unwrap(),
        expected["title"].as_str().unwrap(),
    ] {
        assert!(feedback.contains(marker), "Missing {marker} in {feedback}");
    }
    (next, feedback)
}

async fn finish_checklist_run(
    listener: &tokio::net::TcpListener,
    socket: tokio::net::TcpStream,
    engine: &Arc<Engine>,
    task: &str,
) {
    reply_to_chat(socket, "Here is my report.").await;
    tokio::select! {
        _ = finished(engine, task) => {}
        _ = listener.accept() => panic!("Solar requested another model turn with no authorized work left"),
    }
}

#[tokio::test]
async fn autonomous_job_uses_a_saved_prompt_and_leaves_an_older_plan_alone() {
    let (_root, engine, listener) = busy_chat_fixture(BusyMessageMode::Queue, false).await;
    let mut settings = engine.settings().unwrap();
    settings.auto_delegate_tasks = false;
    settings.notify_job_completion = false;
    engine.save_settings(settings).unwrap();
    let chat = engine.open_main_thread("assistant").unwrap();

    let plan = engine
        .send_message(&chat.id, "Plan an archive review for later.".into())
        .unwrap();
    let (socket, _) = busy_chat_request(&listener).await;
    let (socket, _) = checklist_turn(
        &listener,
        socket,
        "plan-only",
        json!({
            "steps":[{"title":"Review the archive","priority":"high"}]
        }),
    )
    .await;
    finish_checklist_run(&listener, socket, &engine, &plan.id).await;

    let job = engine
        .send_message(&chat.id, "Verify the report and follow through.".into())
        .unwrap();
    let (socket, _) = busy_chat_request(&listener).await;
    let (socket, saved) = checklist_turn(
        &listener,
        socket,
        "report",
        json!({
            "followThrough":true, "steps":[{
                "title":"Verify report totals",
                "prompt":"Compare every subtotal to the workbook.",
                "successCriteria":"Both totals agree.",
                "progress":"Opened the first sheet.",
                "verification":"Header count confirmed."
            }]
        }),
    )
    .await;
    let report = saved_step(&saved, "Verify report totals");
    let (socket, feedback) = follow_through_turn(&listener, socket, report).await;
    for field in [
        "Compare every subtotal to the workbook.",
        "Both totals agree.",
        "Opened the first sheet.",
        "Header count confirmed.",
    ] {
        assert!(feedback.contains(field), "Missing {field} in {feedback}");
    }
    assert!(!feedback.contains("Review the archive"));
    let (socket, done) = checklist_turn(&listener, socket, "checked", json!({
        "steps":[{"id":report["id"],"status":"completed","verification":"Both sheets total 300."}]
    })).await;
    assert!(!done.to_string().contains("Review the archive"));
    assert_eq!(done["goal"]["status"], "completed");
    assert_eq!(
        saved_step(&done, "Verify report totals")["status"],
        "completed"
    );
    finish_checklist_run(&listener, socket, &engine, &job.id).await;
    let messages = engine.messages(&chat.id).unwrap();
    assert_eq!(messages.iter().filter(|m| m.role == "user").count(), 2);
    assert!(
        !messages
            .iter()
            .any(|m| m.content.contains("Solar task progress"))
    );
    assert!(
        !engine
            .attention_items()
            .unwrap()
            .iter()
            .any(|item| item.task_id == job.id)
    );
    engine.shutdown().await;
}

#[tokio::test]
async fn autonomous_job_skips_blocked_steps_and_unmet_dependencies() {
    let (_root, engine, listener) = busy_chat_fixture(BusyMessageMode::Queue, false).await;
    let mut settings = engine.settings().unwrap();
    settings.auto_delegate_tasks = false;
    engine.save_settings(settings).unwrap();
    let chat = engine.open_main_thread("assistant").unwrap();
    let job = engine
        .send_message(
            &chat.id,
            "Prepare the launch and finish everything possible.".into(),
        )
        .unwrap();
    let (socket, _) = busy_chat_request(&listener).await;
    let (socket, saved) = checklist_turn(
        &listener,
        socket,
        "permission",
        json!({
            "followThrough":true,
            "steps":[{"title":"Get publishing permission","status":"blocked","priority":"high"}]
        }),
    )
    .await;
    let permission = saved_step(&saved, "Get publishing permission");
    let (socket, saved) = checklist_turn(
        &listener,
        socket,
        "launch",
        json!({
            "steps":[
                {"title":"Publish notes","priority":"high","dependsOn":[permission["id"]]},
                {"title":"Proofread the draft","prompt":"Read the saved draft."}
            ]
        }),
    )
    .await;
    let draft = saved_step(&saved, "Proofread the draft");
    let (socket, _) = follow_through_turn(&listener, socket, draft).await;
    let (socket, done) = checklist_turn(
        &listener,
        socket,
        "proofread",
        json!({
            "steps":[{"id":draft["id"],"status":"completed","verification":"No typos found."}]
        }),
    )
    .await;
    assert_eq!(
        saved_step(&done, "Get publishing permission")["status"],
        "blocked"
    );
    assert_ne!(saved_step(&done, "Publish notes")["status"], "completed");
    finish_checklist_run(&listener, socket, &engine, &job.id).await;
    assert_eq!(
        engine
            .bootstrap()
            .unwrap()
            .tasks
            .iter()
            .find(|t| t.id == job.id)
            .unwrap()
            .summary,
        "Needs input"
    );
    engine.shutdown().await;
}

#[tokio::test]
async fn autonomous_job_blocks_stalled_work_then_moves_to_the_next_item() {
    let (_root, engine, listener) = busy_chat_fixture(BusyMessageMode::Queue, false).await;
    let mut settings = engine.settings().unwrap();
    settings.auto_delegate_tasks = false;
    settings.max_stalled_attempts = 2;
    engine.save_settings(settings).unwrap();
    let chat = engine.open_main_thread("assistant").unwrap();
    let job = engine
        .send_message(&chat.id, "Check both files and follow through.".into())
        .unwrap();
    let (socket, _) = busy_chat_request(&listener).await;
    let (socket, saved) = checklist_turn(
        &listener,
        socket,
        "files",
        json!({
            "followThrough":true, "steps":[
                {"title":"Inspect archive","priority":"high"},
                {"title":"Check spreadsheet"}
            ]
        }),
    )
    .await;
    let stalled = saved_step(&saved, "Inspect archive");
    let next = saved_step(&saved, "Check spreadsheet");
    let (socket, _) = follow_through_turn(&listener, socket, stalled).await;
    let (socket, _) = follow_through_turn(&listener, socket, stalled).await;
    let (socket, _) = follow_through_turn(&listener, socket, next).await;
    let (socket, done) = checklist_turn(
        &listener,
        socket,
        "verified",
        json!({
            "steps":[{"id":next["id"],"status":"completed","verification":"All rows match."}]
        }),
    )
    .await;
    assert_eq!(saved_step(&done, "Inspect archive")["status"], "blocked");
    assert_eq!(
        saved_step(&done, "Check spreadsheet")["status"],
        "completed"
    );
    finish_checklist_run(&listener, socket, &engine, &job.id).await;
    engine.shutdown().await;
}

#[tokio::test]
async fn autonomous_job_requires_both_the_setting_and_permission_to_execute() {
    for (enabled, execute) in [(false, true), (true, false)] {
        let (_root, engine, listener) = busy_chat_fixture(BusyMessageMode::Queue, false).await;
        let mut settings = engine.settings().unwrap();
        settings.autonomous_tasks = enabled;
        engine.save_settings(settings).unwrap();
        let chat = engine.open_main_thread("assistant").unwrap();
        let request = if execute {
            "Review the export."
        } else {
            "Plan only. Do not run the review."
        };
        let job = engine.send_message(&chat.id, request.into()).unwrap();
        let (socket, _) = busy_chat_request(&listener).await;
        let (socket, saved) = checklist_turn(
            &listener,
            socket,
            "review",
            json!({
                "followThrough":execute, "steps":[{"title":"Review export"}]
            }),
        )
        .await;
        assert_eq!(saved_step(&saved, "Review export")["status"], "pending");
        finish_checklist_run(&listener, socket, &engine, &job.id).await;
        engine.shutdown().await;
    }
}

fn enable_fallback_model(engine: &Engine) {
    let mut provider = engine.provider("fixture").unwrap();
    if !provider
        .models
        .iter()
        .any(|model| model == "fallback-model")
    {
        provider.models.push("fallback-model".into());
    }
    engine
        .save_provider(ProviderDraft {
            profile: provider,
            api_key: None,
        })
        .unwrap();
}

#[tokio::test]
async fn ladder_falls_back_on_unhealthy_provider_signals() {
    for (status, body) in [
        (429, "rate limited"),
        (401, "unauthorized"),
        (500, "internal server error"),
        (503, "over capacity"),
        (529, "overloaded"),
    ] {
        let (url, server) = fixture_with_status(vec![
            (status, body.into()),
            (
                200,
                response(json!({"content":"Recovered on the next model."}), "stop"),
            ),
        ])
        .await;
        let directory = tempfile::tempdir().unwrap();
        let engine = Engine::open(directory.path().into()).unwrap();
        common::add_assistant(&engine);
        configure(&engine, url, false).await;
        enable_fallback_model(&engine);
        let chat = engine
            .create_conversation(
                vec!["assistant".into()],
                "assistant".into(),
                "Fallback".into(),
                None,
            )
            .unwrap();
        let task = engine.send_message(&chat.id, "Keep going".into()).unwrap();
        finished(&engine, &task.id).await;
        let requests = tokio::time::timeout(Duration::from_secs(2), server)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(requests.len(), 2, "status {status}");
        assert_eq!(requests[0]["model"], "test-model", "status {status}");
        assert_eq!(requests[1]["model"], "fallback-model", "status {status}");
        engine.shutdown().await;
    }
}

#[tokio::test]
async fn ladder_does_not_fall_back_on_content_errors() {
    let (url, server) = fixture_with_status(vec![(400, "invalid request".into())]).await;
    let directory = tempfile::tempdir().unwrap();
    let engine = Engine::open(directory.path().into()).unwrap();
    common::add_assistant(&engine);
    configure(&engine, url, false).await;
    enable_fallback_model(&engine);
    let chat = engine
        .create_conversation(
            vec!["assistant".into()],
            "assistant".into(),
            "Content error".into(),
            None,
        )
        .unwrap();
    let task = engine
        .send_message(&chat.id, "Bad request path".into())
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let saved = engine.task(&task.id).unwrap().unwrap();
            if saved.status == "failed" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let requests = tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["model"], "test-model");
    engine.shutdown().await;
}

#[tokio::test]
async fn refresh_health_restores_the_preferred_model() {
    let (url, server) = fixture_with_status(vec![
        (429, "rate limited".into()),
        (
            200,
            response(json!({"content":"Used the fallback."}), "stop"),
        ),
        (200, response(json!({"content":"OK"}), "stop")),
        (200, response(json!({"content":"OK"}), "stop")),
        (
            200,
            response(json!({"content":"Back on the preferred model."}), "stop"),
        ),
    ])
    .await;
    let directory = tempfile::tempdir().unwrap();
    let engine = Engine::open(directory.path().into()).unwrap();
    common::add_assistant(&engine);
    configure(&engine, url, false).await;
    enable_fallback_model(&engine);
    let chat = engine
        .create_conversation(
            vec!["assistant".into()],
            "assistant".into(),
            "Refresh".into(),
            None,
        )
        .unwrap();
    let first = engine
        .send_message(&chat.id, "First request".into())
        .unwrap();
    finished(&engine, &first.id).await;
    engine.refresh_model_health().await.unwrap();
    let second = engine
        .send_message(&chat.id, "Second request".into())
        .unwrap();
    finished(&engine, &second.id).await;
    let requests = tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(requests[0]["model"], "test-model");
    assert_eq!(requests[1]["model"], "fallback-model");
    assert_eq!(requests.last().unwrap()["model"], "test-model");
    engine.shutdown().await;
}

#[path = "common/autonomy_controls.rs"]
mod autonomy_controls;
#[path = "common/autonomy_parallel.rs"]
mod autonomy_parallel;
