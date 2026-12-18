#![cfg(feature = "desktop")]

use super::*;
use solar_lib::model::{AppEvent, Task};
use tokio::net::{TcpListener, TcpStream};

// Hold the first model request after the checklist was saved. The job exists
// and has pending work, but the model has not yet yielded the current turn.
async fn working(engine: &Arc<Engine>, listener: &TcpListener) -> (Task, Value, TcpStream) {
    let chat = engine.open_main_thread("assistant").unwrap();
    let job = engine
        .send_message(&chat.id, "Audit the receipt and finish the job.".into())
        .unwrap();
    let (socket, _) = busy_chat_request(listener).await;
    let (socket, saved) = checklist_turn(
        listener,
        socket,
        "audit",
        json!({"followThrough":true,"steps":[{
            "title":"Verify the receipt",
            "prompt":"Sum the receipt lines.",
            "successCriteria":"The receipt balances."
        }]}),
    )
    .await;
    (
        job,
        saved_step(&saved, "Verify the receipt").clone(),
        socket,
    )
}

async fn wait_for_status(
    mut events: tokio::sync::broadcast::Receiver<AppEvent>,
    listener: &TcpListener,
    job: &Task,
    status: &str,
) -> Task {
    tokio::select! {
        _ = listener.accept() => panic!("Job continued before reaching {status}"),
        _ = tokio::time::sleep(Duration::from_secs(10)) => panic!("Job did not reach {status}"),
        task = async {
            loop {
                if let AppEvent::Task(task) = events.recv().await.unwrap()
                    && task.id == job.id && task.status == status {
                    break task;
                }
            }
        } => task,
    }
}

fn assert_pending_step(request: &Value, item: &Value) {
    let latest = request["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(latest["role"], "user");
    let text = latest["content"].to_string();
    for marker in [
        "Solar task progress",
        item["id"].as_str().unwrap(),
        "Sum the receipt lines.",
    ] {
        assert!(text.contains(marker), "Missing {marker} in {text}");
    }
}

async fn pause(engine: &Arc<Engine>, listener: &TcpListener, job: &Task, socket: TcpStream) {
    let events = engine.subscribe();
    engine
        .set_task_autonomy_paused(&job.conversation_id, true)
        .unwrap();
    reply_to_chat(socket, "Ready to move on.").await;
    let paused = wait_for_status(events, listener, job, "waiting").await;
    assert_eq!(paused.summary, "Autonomy paused");
}

async fn complete(
    engine: &Arc<Engine>,
    listener: &TcpListener,
    job: &Task,
    item: &Value,
    socket: TcpStream,
) {
    let (socket, result) = checklist_turn(listener, socket, "verified", json!({
        "steps":[{"id":item["id"],"status":"completed","verification":"The total equals the sum."}]
    })).await;
    assert_eq!(
        saved_step(&result, "Verify the receipt")["status"],
        "completed"
    );
    finish_checklist_run(listener, socket, engine, &job.id).await;
}

#[tokio::test]
async fn paused_job_resumes_at_the_pending_step_in_the_same_run() {
    let (_root, engine, listener) = busy_chat_fixture(BusyMessageMode::Queue, false).await;
    let (job, item, socket) = working(&engine, &listener).await;
    pause(&engine, &listener, &job, socket).await;
    engine
        .set_task_autonomy_paused(&job.conversation_id, false)
        .unwrap();
    let (socket, request) = busy_chat_request(&listener).await;
    assert_pending_step(&request, &item);
    complete(&engine, &listener, &job, &item, socket).await;
    assert_eq!(engine.bootstrap().unwrap().tasks.len(), 1);
    engine.shutdown().await;
}

#[tokio::test]
async fn pause_while_the_model_is_thinking_holds_its_next_tool_until_resumed() {
    let (_root, engine, listener) = busy_chat_fixture(BusyMessageMode::Queue, false).await;
    let (job, item, socket) = working(&engine, &listener).await;
    let events = engine.subscribe();
    engine
        .set_task_autonomy_paused(&job.conversation_id, true)
        .unwrap();
    send_response(
        socket,
        200,
        &single_tool_turn(
            "late",
            "task_checklist",
            json!({
                "steps":[{"id": item["id"],"status":"completed","verification":"Receipt matched."}]
            }),
        ),
    )
    .await;
    let paused = wait_for_status(events, &listener, &job, "waiting").await;
    assert_eq!(paused.summary, "Autonomy paused");
    engine
        .set_task_autonomy_paused(&job.conversation_id, false)
        .unwrap();
    let (socket, request) = busy_chat_request(&listener).await;
    assert!(tool_result(&request, "late").contains("Receipt matched."));
    finish_checklist_run(&listener, socket, &engine, &job.id).await;
    engine.shutdown().await;
}

#[tokio::test]
async fn explicit_stop_cancels_a_paused_job_even_with_automatic_resume_enabled() {
    let (_root, engine, listener) = busy_chat_fixture(BusyMessageMode::Queue, false).await;
    let mut settings = engine.settings().unwrap();
    settings.auto_resume_cancelled = true;
    engine.save_settings(settings).unwrap();
    let (job, _, socket) = working(&engine, &listener).await;
    pause(&engine, &listener, &job, socket).await;
    let events = engine.subscribe();
    engine.stop_task(&job.id).unwrap();
    wait_for_status(events, &listener, &job, "cancelled").await;
    engine
        .set_task_autonomy_paused(&job.conversation_id, false)
        .unwrap();
    assert_eq!(engine.bootstrap().unwrap().tasks.len(), 1);
    engine.shutdown().await;
}

#[tokio::test]
async fn queue_and_steer_take_priority_over_automatic_continuation() {
    for (mode, expected, paused) in [
        (BusyMessageMode::Queue, ChatDelivery::Queued, false),
        (BusyMessageMode::Steer, ChatDelivery::Steered, false),
        (BusyMessageMode::Queue, ChatDelivery::Queued, true),
        (BusyMessageMode::Steer, ChatDelivery::Steered, true),
    ] {
        let (_root, engine, listener) = busy_chat_fixture(mode, false).await;
        let (job, _, socket) = working(&engine, &listener).await;
        let pending_request = if paused {
            pause(&engine, &listener, &job, socket).await;
            None
        } else {
            Some(socket)
        };
        let correction = engine
            .submit_chat_message(
                &job.conversation_id,
                "Stop the audit and give me a summary.".into(),
                vec![],
            )
            .unwrap();
        assert_eq!(correction.delivery, expected);
        assert_eq!(
            correction.task_id == job.id,
            expected == ChatDelivery::Steered
        );
        if let Some(socket) = pending_request {
            reply_to_chat(socket, "I am ready.").await;
        }
        let (socket, request) = busy_chat_request(&listener).await;
        let text = wire_user_text(&request);
        assert!(text.contains("Stop the audit and give me a summary."));
        assert!(!text.contains("Solar task progress"));
        finish_checklist_run(&listener, socket, &engine, &correction.task_id).await;
        finished(&engine, &job.id).await;
        engine.shutdown().await;
    }
}

#[tokio::test]
async fn startup_resumes_authorized_jobs_but_preserves_an_explicit_pause() {
    for paused in [false, true] {
        let (root, engine, listener) = busy_chat_fixture(BusyMessageMode::Queue, false).await;
        let mut settings = engine.settings().unwrap();
        settings.auto_resume_cancelled = false;
        settings.resume_unfinished_jobs = true;
        engine.save_settings(settings).unwrap();
        let (job, item, socket) = working(&engine, &listener).await;
        let pending_request = if paused {
            pause(&engine, &listener, &job, socket).await;
            None
        } else {
            Some(socket)
        };

        // Wait for all in-flight writes to finish before reopening the profile.
        let old_engine = Arc::downgrade(&engine);
        engine.shutdown_for_exit().await;
        drop(engine);
        tokio::time::timeout(Duration::from_secs(10), async {
            while old_engine.strong_count() > 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("The previous process did not finish shutting down");
        drop(pending_request);

        let engine = Engine::open(root.path().into()).unwrap();
        assert_eq!(engine.task(&job.id).unwrap().unwrap().status, "interrupted");
        engine.start_background_services().unwrap();
        if paused {
            assert_eq!(
                engine.bootstrap().unwrap().tasks.len(),
                1,
                "Restart undid the pause"
            );
            let error = engine.resume_task(&job.id).unwrap_err();
            assert!(error.contains("goal is paused"), "{error}");
            engine
                .set_task_autonomy_paused(&job.conversation_id, false)
                .unwrap();
        }
        let tasks = engine.bootstrap().unwrap().tasks;
        assert_eq!(tasks.len(), 2);
        let resumed = tasks
            .iter()
            .find(|t| t.resumed_from_task_id.as_deref() == Some(&job.id))
            .unwrap();
        assert_eq!(resumed.automatic_resume, !paused);
        let (socket, request) = busy_chat_request(&listener).await;
        assert!(wire_user_text(&request).contains("Audit the receipt and finish the job."));
        assert_pending_step(&request, &item);
        let (socket, _) = follow_through_turn(&listener, socket, &item).await;
        complete(&engine, &listener, resumed, &item, socket).await;
        engine.shutdown_for_exit().await;
    }
}

#[tokio::test]
async fn autonomous_run_advances_across_goals_and_reports_only_once() {
    let (_root, engine, listener) = busy_chat_fixture(BusyMessageMode::Queue, false).await;
    let chat = engine.open_main_thread("assistant").unwrap();
    let task = engine
        .send_message(&chat.id, "Review the receipts and draft the report.".into())
        .unwrap();
    let (socket, _) = busy_chat_request(&listener).await;
    let (socket, audit) = checklist_turn(
        &listener,
        socket,
        "receipts",
        json!({
            "goal":{"title":"Audit receipts"},"followThrough":true,
            "steps":[{"title":"Check sums"}]
        }),
    )
    .await;
    let (socket, report) = checklist_turn(
        &listener,
        socket,
        "report",
        json!({
            "goal":{"title":"Report"},
            "steps":[{"title":"Draft report"}]
        }),
    )
    .await;
    let one = &audit["steps"][0];
    let two = &report["steps"][0];
    let (socket, progress) = follow_through_turn(&listener, socket, one).await;
    assert!(progress.contains(audit["goal"]["id"].as_str().unwrap()));
    let (socket, first_done) = checklist_turn(
        &listener,
        socket,
        "verified-audit",
        json!({
            "steps":[{"id":one["id"],"status":"completed","verification":"Sums match"}]
        }),
    )
    .await;
    assert_eq!(first_done["goal"]["status"], "completed");
    let (socket, progress) = follow_through_turn(&listener, socket, two).await;
    assert!(progress.contains(report["goal"]["id"].as_str().unwrap()));
    let (socket, second_done) = checklist_turn(
        &listener,
        socket,
        "verified-report",
        json!({
            "steps":[{"id":two["id"],"status":"completed","verification":"Report ready"}]
        }),
    )
    .await;
    assert_eq!(second_done["goal"]["status"], "completed");
    finish_checklist_run(&listener, socket, &engine, &task.id).await;
    assert_eq!(engine.bootstrap().unwrap().tasks.len(), 1);
    let messages = engine.messages(&chat.id).unwrap();
    assert_eq!(messages.iter().filter(|m| m.role == "user").count(), 1);
    assert!(
        !messages
            .iter()
            .any(|m| m.content.contains("Solar task progress"))
    );
    engine.shutdown().await;
}
