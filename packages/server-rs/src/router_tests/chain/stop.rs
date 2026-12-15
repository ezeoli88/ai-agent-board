//! Stop agent (`POST /api/specs/:id/cancel`) on a spec whose chain runs: it
//! stops whatever runs, at whatever moment it arrives, and only that run.

use super::*;

const NOTHING_RUNS: &str = "No agent is running for this spec.";

async fn post_stop(state: &AppState, spec_id: &str) -> (StatusCode, serde_json::Value) {
    call(state, Method::POST, &format!("/api/specs/{spec_id}/cancel"), None).await
}

async fn stop(state: &AppState, spec_id: &str) {
    let (status, body) = post_stop(state, spec_id).await;
    assert_eq!((status, &body), (StatusCode::OK, &json!({ "status": "cancel_requested" })));
}

async fn asked_to_stop(state: &AppState, task_id: &str) -> bool {
    state.agent_service.cancel_requested(task_id).await
}

async fn spec_status(state: &AppState, spec_id: &str) -> SpecStatus {
    load_spec(state, spec_id).await.status
}

async fn statuses_of(state: &AppState, spec_id: &str) -> Vec<TaskStatus> {
    chain_tasks(state, spec_id).await.into_iter().map(|task| task.status).collect()
}

/// The run of `task_id` is over and its outcome recorded: the listener hears.
async fn ended(state: &AppState, task_id: &str) {
    state.agent_service.untrack_for_test(task_id).await;
    run_finished(state, task_id).await;
}

/// The run of `task_id` ends as its completion records a canceled one.
async fn ends_canceled(state: &AppState, task_id: &str) {
    let id = task_id.to_string();
    assert!(state.db.call(move |conn| spec_chain_service::record_task_canceled(conn, &id)).await.unwrap());
    ended(state, task_id).await;
}

/// A chain of `n` tasks with T001 running.
async fn running_chain(state: &AppState, repo: &TestRepo, n: usize) -> (String, Vec<Task>) {
    let (id, tasks, _) = sent_chain(state, repo, n).await;
    routes::spec_chain::advance_chain(state, &id).await;
    assert!(state.agent_service.is_running(&tasks[0].id).await);
    (id, tasks)
}

#[tokio::test]
async fn stop_cancels_the_running_task_and_a_retry_runs_it_again() {
    let repo = TestRepo::new();
    let state = chain_state(&repo).await;
    let (id, tasks) = running_chain(&state, &repo, 2).await;

    stop(&state, &id).await;

    // The spec keeps the checkout until the agent is gone.
    assert!(asked_to_stop(&state, &tasks[0].id).await);
    assert_eq!(spec_status(&state, &id).await, SpecStatus::Generating);
    assert_eq!(statuses_of(&state, &id).await, [TaskStatus::Coding, TaskStatus::Draft]);

    ends_canceled(&state, &tasks[0].id).await;
    assert_eq!(spec_status(&state, &id).await, SpecStatus::Cancelled);
    assert_eq!(statuses_of(&state, &id).await, [TaskStatus::Canceled, TaskStatus::Draft]);
    assert_eq!(captured(&state).len(), 1);

    let (status, body) = post_resume(&state, &id, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(captured(&state).len(), 2);
    assert!(!asked_to_stop(&state, &tasks[0].id).await, "the old request stopped the new run");
}

#[tokio::test]
async fn a_stop_while_the_task_finishes_starts_no_other_task() {
    // Asked from the spec, or from the task's own card.
    for from_the_card in [false, true] {
        let repo = TestRepo::new();
        let state = chain_state(&repo).await;
        let (id, tasks) = running_chain(&state, &repo, 3).await;

        if from_the_card {
            let (status, body) = post_task(&state, &tasks[0].id, "cancel", None).await;
            assert_eq!((status, body["status"].as_str()), (StatusCode::OK, Some("cancel_requested")), "{body}");
        } else {
            stop(&state, &id).await;
        }
        // Too late for this run: its work is committed.
        commit_task(&state, &repo, &tasks[0]).await;
        ended(&state, &tasks[0].id).await;

        assert_eq!(spec_status(&state, &id).await, SpecStatus::Cancelled);
        assert_eq!(statuses_of(&state, &id).await, [TaskStatus::Done, TaskStatus::Draft, TaskStatus::Draft]);
        assert_eq!(captured(&state).len(), 1, "another task started");

        // A retry goes on, and the chain moves on after it as always.
        let (status, body) = post_resume(&state, &id, json!({})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(!asked_to_stop(&state, &tasks[1].id).await);
        commit_task(&state, &repo, &tasks[1]).await;
        ended(&state, &tasks[1].id).await;
        assert_eq!(statuses_of(&state, &id).await, [TaskStatus::Done, TaskStatus::Done, TaskStatus::Coding]);
        assert_eq!(spec_status(&state, &id).await, SpecStatus::Generating);
    }
}

#[tokio::test]
async fn a_stop_between_two_runs_stops_the_chain_at_once() {
    // The next step is another task, or the verification.
    for n in [2, 1] {
        let repo = TestRepo::new();
        let state = chain_state(&repo).await;
        let (id, tasks) = running_chain(&state, &repo, n).await;
        let sha = commit_task(&state, &repo, &tasks[0]).await;
        state.agent_service.untrack_for_test(&tasks[0].id).await;
        let mut changes = state.data_emitter.subscribe();

        stop(&state, &id).await;

        assert_eq!(spec_status(&state, &id).await, SpecStatus::Cancelled);
        let seen = drain(&mut changes);
        assert!(seen.contains(&("spec".into(), "updated".into(), id.clone())), "{seen:?}");
        // The listener hears of T001 only now.
        run_finished(&state, &tasks[0].id).await;
        assert_eq!(captured(&state).len(), 1, "another run started");
        assert_eq!(chain_tasks(&state, &id).await.len(), n, "no PR card");
        assert_eq!(spec_status(&state, &id).await, SpecStatus::Cancelled);

        let (status, body) = post_resume(&state, &id, json!({})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let next = chain_tasks(&state, &id).await.pop().unwrap();
        assert_eq!(next.status, TaskStatus::Coding);
        assert!(!asked_to_stop(&state, &next.id).await);
        assert_eq!(head(&repo), sha);
    }
}

#[tokio::test]
async fn a_stop_right_before_the_verification_creates_no_pr_card() {
    let repo = TestRepo::new();
    let state = chain_state(&repo).await;
    let (id, tasks) = running_chain(&state, &repo, 1).await;
    commit_task(&state, &repo, &tasks[0]).await;
    let chain = routes::spec_chain::load_chain(&state, &id).await.unwrap();

    // The driver already decided to verify.
    stop(&state, &id).await;
    routes::spec_chain::start_verification(&state, &chain, None).await;

    assert_eq!(chain_tasks(&state, &id).await.len(), 1);
    assert_eq!(load_spec(&state, &id).await.pr_task_id, None);
    assert_eq!(captured(&state).len(), 1);
}

#[tokio::test]
async fn a_stop_before_the_marked_tasks_agent_starts_stops_it_as_it_starts() {
    let repo = TestRepo::new();
    let state = chain_state(&repo).await;
    let (id, tasks, base) = sent_chain(&state, &repo, 2).await;
    let chain = routes::spec_chain::load_chain(&state, &id).await.unwrap();
    let t1 = tasks[0].id.clone();
    let running =
        state.db.call(move |conn| spec_chain_service::begin_task_run(conn, &t1, &base, None)).await.unwrap();

    stop(&state, &id).await;
    assert_eq!(spec_status(&state, &id).await, SpecStatus::Generating);
    routes::spec_chain::start_marked_task(&state, &chain, &running).await;

    assert!(asked_to_stop(&state, &running.id).await);
    ends_canceled(&state, &running.id).await;
    assert_eq!(spec_status(&state, &id).await, SpecStatus::Cancelled);
    assert_eq!(captured(&state).len(), 1);
}

/// A stop at any moment of a chain that moves from T001 to T002.
#[tokio::test]
async fn no_task_is_left_running_whenever_the_stop_arrives() {
    let repo = TestRepo::new();
    let state = chain_state(&repo).await;
    let start = head(&repo);
    for after_ms in (0..=420).step_by(60) {
        repo.git(&["switch", "-q", "--detach", &start]);
        let (id, tasks) = running_chain(&state, &repo, 3).await;
        commit_task(&state, &repo, &tasks[0]).await;

        let stopping = async {
            tokio::time::sleep(std::time::Duration::from_millis(after_ms)).await;
            stop(&state, &id).await;
        };
        tokio::join!(ended(&state, &tasks[0].id), stopping);

        let t2 = load_task(&state, &tasks[1].id).await;
        if t2.status == TaskStatus::Coding {
            assert!(asked_to_stop(&state, &t2.id).await, "{after_ms} ms: T002 keeps running");
            ends_canceled(&state, &t2.id).await;
        }
        assert_eq!(spec_status(&state, &id).await, SpecStatus::Cancelled, "{after_ms} ms");
        assert_eq!(load_task(&state, &tasks[2].id).await.status, TaskStatus::Draft, "{after_ms} ms");
    }
}

#[tokio::test]
async fn stop_cancels_the_run_of_the_pr_card() {
    let repo = TestRepo::new();
    let state = chain_state(&repo).await;
    let (id, tasks) = running_chain(&state, &repo, 1).await;
    commit_task(&state, &repo, &tasks[0]).await;
    ended(&state, &tasks[0].id).await;
    let card = chain_tasks(&state, &id).await.pop().unwrap();
    assert_eq!((card.kind, card.status), (TaskKind::SpecPr, TaskStatus::Coding));

    // The verification.
    stop(&state, &id).await;
    assert!(asked_to_stop(&state, &card.id).await);
    assert_eq!(spec_status(&state, &id).await, SpecStatus::Generating);
    let card_id = card.id.clone();
    let blocked = json!({
        "result": "blocked", "tests": "n/a", "notes": spec_chain_service::RUN_CANCELED, "dirty_files": []
    });
    let blocked = serde_json::from_value(blocked).unwrap();
    state
        .db
        .call(move |conn| spec_chain_service::record_verification(conn, &card_id, &blocked, "{}"))
        .await
        .unwrap();
    ended(&state, &card.id).await;
    assert_eq!(spec_status(&state, &id).await, SpecStatus::Ready);

    // Nothing runs now.
    let (status, body) = post_stop(&state, &id).await;
    assert_eq!((status, body["message"].as_str()), (StatusCode::CONFLICT, Some(NOTHING_RUNS)), "{body}");

    // A change request, which the first stop does not reach.
    let (status, body) = post_task(&state, &card.id, "feedback", Some(json!({ "message": "Rename it" }))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!asked_to_stop(&state, &card.id).await);
    stop(&state, &id).await;
    assert!(asked_to_stop(&state, &card.id).await);
}

/// A page reload right after the click: the server drops the request.
#[tokio::test]
async fn the_agent_is_told_to_stop_even_if_the_request_is_dropped() {
    // Stop agent on the spec, and Cancel on the card of its task.
    for from_the_card in [false, true] {
        let repo = TestRepo::new();
        let state = chain_state(&repo).await;
        let (id, tasks) = running_chain(&state, &repo, 2).await;
        let t1 = tasks[0].id.clone();
        let path = if from_the_card { format!("/api/tasks/{t1}/cancel") } else { format!("/api/specs/{id}/cancel") };

        // Dropped as soon as the stop is known.
        tokio::select! {
            biased;
            _ = async {
                while !state.agent_service.stop_requested(&id) {
                    tokio::task::yield_now().await;
                }
            } => {}
            _ = call(&state, Method::POST, &path, None) => {}
        }

        wait_until("the agent to be told", || asked_to_stop(&state, &t1)).await;
    }
}

/// The same for the agent of a planning stage, which only the spec's row names.
#[tokio::test]
async fn a_planning_agent_is_told_to_stop_even_if_the_request_is_dropped() {
    let repo = TestRepo::new();
    let state = chain_state(&repo).await;
    let fields = UpdateSpecInput { status: Some(SpecStatus::Generating), ..Default::default() };
    let id = seed_spec(&state, fields).await;
    state.agent_service.track_for_test(&id).await;

    // Dropped once its first step, which writes the status, is under way.
    let path = format!("/api/specs/{id}/cancel");
    let mut request = Box::pin(call(&state, Method::POST, &path, None));
    std::future::poll_fn(|cx| {
        let _ = std::future::Future::poll(request.as_mut(), cx);
        std::task::Poll::Ready(())
    })
    .await;
    drop(request);

    wait_until("the agent to be told", || asked_to_stop(&state, &id)).await;
    assert_eq!(spec_status(&state, &id).await, SpecStatus::Cancelled);
}

/// A late notification failed the task and its chain while its agent runs.
#[tokio::test]
async fn cancel_on_a_card_stops_an_agent_that_outlived_its_chain() {
    let repo = TestRepo::new();
    let state = chain_state(&repo).await;
    let (id, tasks) = running_chain(&state, &repo, 2).await;
    let t1 = tasks[0].id.clone();
    state.db.call(move |conn| spec_chain_service::record_task_failed(conn, &t1, "late")).await.unwrap();
    stop_failed(&state, &id).await;

    let (status, body) = post_task(&state, &tasks[0].id, "cancel", None).await;

    assert_eq!((status, body["status"].as_str()), (StatusCode::OK, Some("cancel_requested")), "{body}");
    assert!(asked_to_stop(&state, &tasks[0].id).await);
    assert_eq!(spec_status(&state, &id).await, SpecStatus::Failed);

    // With no agent there is nothing to cancel.
    state.agent_service.untrack_for_test(&tasks[0].id).await;
    let (status, body) = post_task(&state, &tasks[0].id, "cancel", None).await;
    assert_eq!((status, body["message"].as_str()), (StatusCode::CONFLICT, Some("No agent is running for this task.")));
}
