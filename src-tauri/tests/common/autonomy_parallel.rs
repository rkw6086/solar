use super::*;

#[tokio::test]
async fn autonomous_saved_goal_continues_after_verifying_a_delegated_dependency() {
    let (_root, engine, listener) = busy_chat_fixture(BusyMessageMode::Queue, false).await;
    let main = engine.open_main_thread("assistant").unwrap();
    let planning = engine
        .send_message(
            &main.id,
            "Plan an invoice review and a separate audit for later.".into(),
        )
        .unwrap();
    let (socket, _) = busy_chat_request(&listener).await;
    let (socket, invoice) = checklist_turn(
        &listener,
        socket,
        "invoice-plan",
        json!({
            "followThrough":false,"goal":{"title":"Invoice review"},
            "steps":[{"title":"Read the invoice"}]
        }),
    )
    .await;
    let goal = &invoice["goal"]["id"];
    let read = saved_step(&invoice, "Read the invoice");
    let (socket, saved) = checklist_turn(
        &listener,
        socket,
        "dependency",
        json!({
            "followThrough":false,"goalId":goal,
            "steps":[{"title":"Compare totals","dependsOn":[read["id"]]}]
        }),
    )
    .await;
    let compare = saved_step(&saved, "Compare totals");
    let (socket, audit) = checklist_turn(
        &listener,
        socket,
        "audit-plan",
        json!({
            "followThrough":false,"goal":{"title":"Archive audit"},
            "steps":[{"title":"Inspect archive","priority":"high"}]
        }),
    )
    .await;
    finish_checklist_run(&listener, socket, &engine, &planning.id).await;

    // The saved plan is selected as a whole, without re-sending its steps.
    let request = "Execute the invoice review only.";
    let parent = engine.send_message(&main.id, request.into()).unwrap();
    let (socket, _) = busy_chat_request(&listener).await;
    let (socket, selected) = checklist_turn(
        &listener,
        socket,
        "select",
        json!({"goalId":goal,"followThrough":true}),
    )
    .await;
    assert_eq!(&selected["goal"]["id"], goal);
    send_response(
        socket,
        200,
        &single_tool_turn("delegate", "task_delegate", json!({"itemId":read["id"]})),
    )
    .await;
    let first = busy_chat_request(&listener).await;
    let second = busy_chat_request(&listener).await;
    let ((socket, response), (child, _)) = if wire_user_text(&first.1).contains(request) {
        (first, second)
    } else {
        (second, first)
    };
    let receipt: Value = serde_json::from_str(tool_result(&response, "delegate")).unwrap();
    assert_eq!(receipt["status"], "queued");
    let thread = receipt["conversationId"].as_str().unwrap();
    let result = "The invoice total is 300.";
    reply_to_chat(child, result).await;
    let (socket, review) = follow_through_turn(&listener, socket, read).await;
    assert!(review.contains("thread_read") && review.contains(thread));
    send_response(
        socket,
        200,
        &single_tool_turn("review", "thread_read", json!({"conversationId":thread})),
    )
    .await;
    let (socket, reviewed) = busy_chat_request(&listener).await;
    assert!(tool_result(&reviewed, "review").contains(result));
    let (socket, _) = checklist_turn(
        &listener,
        socket,
        "verified",
        json!({"steps":[{"id":read["id"],"status":"completed","verification":result}]}),
    )
    .await;

    // A final reply should advance the newly ready step in the same run.
    let (socket, feedback) = follow_through_turn(&listener, socket, compare).await;
    assert!(!feedback.contains("Inspect archive"));
    let (socket, done) = checklist_turn(
        &listener,
        socket,
        "compared",
        json!({"steps":[{"id":compare["id"],"status":"completed","verification":"Totals match."}]}),
    )
    .await;
    assert_eq!(done["goal"]["status"], "completed");
    assert_eq!(saved_step(&done, "Read the invoice")["threadId"], thread);
    let (socket, untouched) = checklist_turn(
        &listener,
        socket,
        "check-audit",
        json!({"goalId":audit["goal"]["id"]}),
    )
    .await;
    assert_eq!(
        saved_step(&untouched, "Inspect archive")["status"],
        "pending"
    );
    finish_checklist_run(&listener, socket, &engine, &parent.id).await;
    engine.shutdown().await;
}

#[tokio::test]
async fn autonomous_parent_waits_for_parallel_children_and_verifies_each_once() {
    let (_root, engine, listener) = busy_chat_fixture(BusyMessageMode::Queue, false).await;
    let mut settings = engine.settings().unwrap();
    // Leave model capacity for the parent and a third child. Only the per-job
    // delegation cap should prevent that third child from being launched.
    settings.max_concurrent = 4;
    settings.max_concurrent_subagents = 2;
    engine.save_settings(settings).unwrap();
    let main = engine.open_main_thread("assistant").unwrap();
    let parent = engine
        .send_message(
            &main.id,
            "Run the three independent checks and verify all results.".into(),
        )
        .unwrap();
    let (socket, _) = busy_chat_request(&listener).await;
    let (socket, plan) = checklist_turn(
        &listener, socket, "plan", json!({
            "followThrough":true,
            "steps":[
                {"title":"Check letters","prompt":"Inspect the alphabet.","successCriteria":"Find 26 letters."},
                {"title":"Check numbers","prompt":"Inspect the digits.","successCriteria":"Find 10 digits."},
                {"title":"Check punctuation"}
            ]
        }),
    ).await;
    let titles = ["Check letters", "Check numbers", "Check punctuation"];
    let ids = titles.map(|title| saved_step(&plan, title)["id"].as_str().unwrap());
    let delegate = |index: usize, id: &str, step: usize| {
        json!({
            "index":index, "id":id, "type":"function",
            "function":{"name":"task_delegate","arguments":json!({"itemId":ids[step]}).to_string()}
        })
    };
    let calls = [
        delegate(0, "letters", 0),
        delegate(1, "numbers", 1),
        delegate(2, "repeat", 0),
        delegate(3, "overflow", 2),
    ];
    send_response(
        socket,
        200,
        &response(json!({"role":"assistant","tool_calls":calls}), "tool_calls"),
    )
    .await;

    // Hold both child sockets open until the parent receives both receipts.
    // A serial implementation cannot reach this point. Arrival order may vary.
    let mut children = [None, None];
    let mut parent_turn = None;
    for _ in 0..3 {
        let (socket, request) = busy_chat_request(&listener).await;
        if wire_user_text(&request).contains("Run the three independent checks") {
            assert!(parent_turn.replace((socket, request)).is_none());
            continue;
        }
        let messages = request["messages"].to_string();
        let index = if messages.contains("Inspect the alphabet.") {
            assert!(messages.contains("Find 26 letters."));
            0
        } else {
            assert!(
                messages.contains("Inspect the digits.") && messages.contains("Find 10 digits.")
            );
            1
        };
        assert!(children[index].replace(socket).is_none(), "child replayed");
    }
    let (socket, request) = parent_turn.unwrap();
    let receipt = |id| serde_json::from_str::<Value>(tool_result(&request, id)).unwrap();
    let launched = [receipt("letters"), receipt("numbers")];
    for child in &launched {
        assert_eq!(child["status"], "queued");
        assert_eq!(child["existing"], false);
    }
    assert_ne!(launched[0]["conversationId"], launched[1]["conversationId"]);
    let replay = receipt("repeat");
    assert_eq!(replay["existing"], true);
    assert_eq!(replay["taskId"], launched[0]["taskId"]);
    assert!(tool_result(&request, "overflow").contains("Concurrent sub-agent limit reached"));

    // A queued receipt is not evidence that the child's work was completed.
    send_response(
        socket,
        200,
        &single_tool_turn(
            "early",
            "task_checklist",
            json!({
                "steps":[{"id":ids[0],"status":"completed"}]
            }),
        ),
    )
    .await;
    let (socket, request) = busy_chat_request(&listener).await;
    assert!(tool_result(&request, "early").contains("delegated work is still running"));

    // The parent can do independent work while the children are running.
    let (mut socket, checklist) = checklist_turn(
        &listener,
        socket,
        "own",
        json!({
            "steps":[{"id":ids[2],"status":"completed","verification":"Punctuation checked here."}]
        }),
    )
    .await;
    let independent = saved_step(&checklist, titles[2]);
    assert!(independent["threadId"].is_null());
    assert_eq!(independent["status"], "completed");

    // Finish the second child first. The parent should wake to review that
    // result without polling the model or waiting for the slower first child.
    for (index, result) in [
        (1, "Ten digits confirmed."),
        (0, "All 26 letters confirmed."),
    ] {
        reply_to_chat(socket, "Finished my current work.").await;
        let waiting = async {
            loop {
                let state = engine.bootstrap().unwrap();
                let active = state
                    .tasks
                    .iter()
                    .find(|task| task.id == parent.id)
                    .unwrap();
                if active.status == "waiting" {
                    break;
                }
                assert_eq!(
                    active.status, "running",
                    "parent ended before delegation was reviewed"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::select! {
            _ = listener.accept() => panic!("the model was polled with no actionable work"),
            result = tokio::time::timeout(Duration::from_secs(10), waiting) =>
                result.expect("the parent never waited for delegated work"),
        }
        reply_to_chat(children[index].take().unwrap(), result).await;
        let (review, request) = busy_chat_request(&listener).await;
        let feedback = request["messages"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()
            .to_string();
        let child = launched[index]["conversationId"].as_str().unwrap();
        assert!(
            feedback.contains("Solar task progress")
                && feedback.contains("thread_read")
                && feedback.contains(ids[index])
                && feedback.contains(child),
            "{feedback}"
        );
        let read = format!("read-{index}");
        send_response(
            review,
            200,
            &single_tool_turn(&read, "thread_read", json!({"conversationId":child})),
        )
        .await;
        let (verify, request) = busy_chat_request(&listener).await;
        assert!(tool_result(&request, &read).contains(result));
        let (next, updated) = checklist_turn(
            &listener,
            verify,
            &format!("done-{index}"),
            json!({
                "steps":[{"id":ids[index],"status":"completed","verification":result}]
            }),
        )
        .await;
        assert_eq!(saved_step(&updated, titles[index])["verification"], result);
        socket = next;
    }
    finish_checklist_run(&listener, socket, &engine, &parent.id).await;
    let state = engine.bootstrap().unwrap();
    assert_eq!(
        state.tasks.len(),
        3,
        "only the parent and two children should run"
    );
    assert!(state.tasks.iter().all(|task| task.status == "completed"));
    let history = engine.messages(&main.id).unwrap();
    assert_eq!(history.iter().filter(|m| m.role == "user").count(), 1);
    assert!(
        !history
            .iter()
            .any(|m| m.content.contains("Solar task progress"))
    );
    engine.shutdown().await;
}

#[tokio::test]
async fn busy_chat_steering_a_parent_leaves_an_already_dispatched_thread_alone() {
    let (_root, engine, listener) = busy_chat_fixture(BusyMessageMode::Steer, false).await;
    let main = engine.open_main_thread("assistant").unwrap();
    let parent = engine
        .send_message(&main.id, "parent-request".into())
        .unwrap();
    let (socket, _) = busy_chat_request(&listener).await;
    let (socket, plan) = checklist_turn(
        &listener,
        socket,
        "plan",
        json!({
            "followThrough":true,
            "steps":[{"title":"Review the spelling"}]
        }),
    )
    .await;
    send_response(
        socket,
        200,
        &single_tool_turn(
            "delegate",
            "task_delegate",
            json!({"itemId":plan["steps"][0]["id"]}),
        ),
    )
    .await;
    let first = busy_chat_request(&listener).await;
    let second = busy_chat_request(&listener).await;
    let ((socket, receipt), (child_socket, _)) =
        if wire_user_text(&first.1).contains("parent-request") {
            (first, second)
        } else {
            (second, first)
        };
    let receipt: Value = serde_json::from_str(tool_result(&receipt, "delegate")).unwrap();
    let child = receipt["taskId"].as_str().unwrap();
    // The delegation tool has returned its receipt. A correction to the
    // parent's next call must not cancel a separate thread's ongoing work.
    send_response(
        socket,
        200,
        &single_tool_turn(
            "needs-approval",
            "shell_run",
            json!({"command":"echo superseded"}),
        ),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while !engine
            .bootstrap()
            .unwrap()
            .approvals
            .iter()
            .any(|a| a.task_id == parent.id)
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let follow = engine
        .submit_chat_message(&main.id, "change-parent-only".into(), vec![])
        .unwrap();
    assert_eq!(follow.delivery, ChatDelivery::Steered);
    let (socket, resumed) = busy_chat_request(&listener).await;
    assert!(tool_result(&resumed, "needs-approval").contains("Skipped before execution"));
    assert!(wire_user_text(&resumed).contains("change-parent-only"));
    assert!(engine.bootstrap().unwrap().approvals.is_empty());
    assert_eq!(engine.task(child).unwrap().unwrap().status, "running");
    reply_to_chat(child_socket, "Spelling confirmed.").await;
    finished(&engine, child).await;
    reply_to_chat(socket, "Changed parent work.").await;
    finished(&engine, &parent.id).await;
    engine.shutdown().await;
}
