//! What a planning run reads (refine, generate, validate): the default branch,
//! in the spec's own directory, whatever the user's checkout has; that
//! directory's life; and saving the user's edit of the brief. Git runs only in
//! throwaway repos and no agent starts.

use super::*;
use crate::services::checkout_git::test_support::{leave_work, state as checkout_state, tip};
use crate::services::spec_worktree::PlanDir;

/// `main` has `a.txt`; the checkout is on another spec's branch, with a commit
/// of its own and uncommitted work.
fn repo_on_another_spec() -> TestRepo {
    let repo = TestRepo::new();
    repo.write("a.txt", "main\n");
    repo.commit("Add a");
    repo.git(&["switch", "-q", "-c", "spec/another-12345678"]);
    repo.write("a.txt", "another spec\n");
    repo.write("another.txt", "another spec\n");
    repo.commit("T001 · Another");
    leave_work(&repo);
    repo
}

/// [`chain_state`] whose data directory, where the specs are planned, goes with
/// it.
struct PlanState(AppState);

async fn plan_state(repo: &TestRepo) -> PlanState {
    PlanState(chain_state(repo).await)
}

impl std::ops::Deref for PlanState {
    type Target = AppState;

    fn deref(&self) -> &AppState {
        &self.0
    }
}

impl Drop for PlanState {
    fn drop(&mut self) {
        let data_dir = self.config.spec_worktrees_dir.parent().unwrap();
        assert!(data_dir.starts_with(std::env::temp_dir()));
        let _ = std::fs::remove_dir_all(data_dir);
    }
}

fn plan_dir(state: &AppState, id: &str) -> PathBuf {
    state.config.spec_worktrees_dir.join(id)
}

fn read(dir: &Path, rel: &str) -> Option<String> {
    std::fs::read_to_string(dir.join(rel)).ok()
}

/// The commit checked out in the spec's directory.
fn planned_commit(repo: &TestRepo, id: &str) -> String {
    std::fs::read_to_string(repo.path().join(".git/worktrees").join(id).join("HEAD")).unwrap().trim().to_string()
}

fn reading(repo: &TestRepo) -> String {
    format!("Reading main at {}.", &tip(repo, "main")[..7])
}

/// The run's log lines as `(level, message)`, from its `status: generating` on.
async fn run_log(state: &AppState, id: &str) -> Vec<(String, String)> {
    let history = state.sse_emitter.get_history(id).await;
    let start = history
        .iter()
        .rposition(|e| e.event_type == SSEEventType::Status && e.data["status"] == "generating")
        .expect("a run started");
    let text = |e: &SSEEvent, field: &str| e.data[field].as_str().unwrap_or_default().to_string();
    history[start + 1..]
        .iter()
        .filter(|e| e.event_type == SSEEventType::Log)
        .map(|e| (text(e, "level"), text(e, "message")))
        .collect()
}

fn info(message: String) -> Vec<(String, String)> {
    vec![("info".to_string(), message)]
}

async fn set(state: &AppState, id: &str, update: UpdateSpecInput) {
    let id = id.to_string();
    state.db.call(move |conn| spec_service::update_spec(conn, &id, &update)).await.unwrap();
}

/// The captured run of `id` ended and left it `status`.
async fn end_run(state: &AppState, id: &str, status: SpecStatus) {
    set(state, id, UpdateSpecInput { status: Some(status), ..Default::default() }).await;
    state.agent_service.untrack_for_test(id).await;
}

async fn post(state: &AppState, id: &str, action: &str) -> (StatusCode, serde_json::Value) {
    let body = match action {
        "feedback" => Some(json!({ "message": "Use the queue" })),
        "confirm-brief" => Some(json!({ "brief": null })),
        _ => None,
    };
    call(state, Method::POST, &format!("/api/specs/{id}/{action}"), body).await
}

async fn wait_until_gone(dir: &Path) {
    wait_until("the planning directory to go", || async { !dir.exists() }).await;
}

async fn spec_run_finished(state: &AppState, id: &str) {
    run_listener(state, vec![AgentEntityContext::Spec { spec_id: id.to_string() }]).await;
}

// ------------------------------------------------------------- what it reads

#[tokio::test]
async fn every_planning_run_reads_the_default_branch_not_the_checkout() {
    let repo = repo_on_another_spec();
    let before = checkout_state(&repo);
    let state = plan_state(&repo).await;
    let runs = [
        ("refine", UpdateSpecInput::default()),
        ("feedback", proposed_brief(None)),
        ("confirm-brief", proposed_brief(None)),
        ("generate", UpdateSpecInput { stage: Some(SpecStage::Generate), ..validate_stage(SpecStatus::Failed) }),
        ("validate", sendable(1)),
    ];

    for (n, (action, spec)) in runs.into_iter().enumerate() {
        let id = seed_spec(&state, spec).await;
        let (status, body) = post(&state, &id, action).await;
        assert_eq!(status, StatusCode::OK, "{action}: {body}");

        let starts = captured(&state);
        assert_eq!(starts.len(), n + 1, "{action}");
        let start = starts.last().unwrap();
        assert_eq!((start.entity_id.as_str(), start.plan_only), (id.as_str(), Some(true)), "{action}");
        assert_eq!(start.cwd, plan_dir(&state, &id), "{action}");
        assert!(start.prompt.contains(&format!("`{}`", start.cwd.display())), "{action}: {}", start.prompt);
        assert!(start.prompt.contains("temporary copy of the default branch"), "{action}: {}", start.prompt);
        assert!(!start.prompt.contains(&*repo.path().to_string_lossy()), "{action}: {}", start.prompt);
        assert_eq!(read(&start.cwd, "a.txt").as_deref(), Some("main\n"), "{action}");
        for absent in ["another.txt", "staged.txt", "untracked.txt"] {
            assert_eq!(read(&start.cwd, absent), None, "{action}: {absent}");
        }
        assert_eq!(run_log(&state, &id).await, info(reading(&repo)), "{action}");
        assert_eq!(checkout_state(&repo), before, "{action}");
    }
}

#[tokio::test]
async fn the_validation_after_a_generate_run_reads_the_base_of_that_moment() {
    let repo = TestRepo::new();
    let state = plan_state(&repo).await;
    let id = seed_spec(&state, validate_stage(SpecStatus::Failed)).await;
    assert_eq!(post(&state, &id, "generate").await.0, StatusCode::OK);
    set(&state, &id, generated(None)).await;
    state.agent_service.untrack_for_test(&id).await;
    let moved = repo.commit("Main moved on");

    spec_run_finished(&state, &id).await;

    let starts = captured(&state);
    assert_eq!(starts.len(), 2);
    assert_eq!(starts[1].cwd, plan_dir(&state, &id));
    assert_eq!(planned_commit(&repo, &id), moved);
    assert_eq!(run_log(&state, &id).await, info(reading(&repo)));
    // What a reload of the finished run shows.
    end_run(&state, &id, SpecStatus::Ready).await;
    assert_eq!(replayed_messages(&state, &id, "log").await, vec![reading(&repo)]);
}

#[tokio::test]
async fn a_run_that_cannot_read_the_default_branch_reads_the_checkout_and_says_so() {
    let repo = TestRepo::new();
    let state = plan_state(&repo).await;
    state
        .db
        .call(|conn| Ok(conn.execute("UPDATE repositories SET default_branch = 'develop'", [])?))
        .await
        .unwrap();
    let id = seed_spec(&state, UpdateSpecInput::default()).await;

    let (status, body) = post(&state, &id, "refine").await;

    assert_eq!(status, StatusCode::OK, "{body}");
    let start = &captured(&state)[0];
    assert_eq!(start.cwd, repo.path());
    assert!(start.prompt.contains(&format!("`{}`", repo.path().display())));
    assert!(!start.prompt.contains("temporary copy"), "{}", start.prompt);
    let warning = "This run reads the checkout as it is now, not develop: Base branch develop not found locally or as origin/develop.";
    assert_eq!(run_log(&state, &id).await, vec![("warn".to_string(), warning.to_string())]);
    assert!(!plan_dir(&state, &id).exists());
}

#[tokio::test]
async fn a_run_whose_directory_cannot_be_made_reads_the_checkout_and_says_so() {
    let repo = TestRepo::new();
    let state = plan_state(&repo).await;
    // A file where the directories go.
    std::fs::create_dir_all(state.config.spec_worktrees_dir.parent().unwrap()).unwrap();
    std::fs::write(&state.config.spec_worktrees_dir, "").unwrap();
    let id = seed_spec(&state, UpdateSpecInput::default()).await;

    let (status, body) = post(&state, &id, "refine").await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(captured(&state)[0].cwd, repo.path());
    let log = run_log(&state, &id).await;
    assert_eq!(log.len(), 1, "{log:?}");
    assert_eq!(log[0].0, "warn");
    assert!(
        log[0].1.starts_with("This run reads the checkout as it is now, not main: git worktree add failed: "),
        "{log:?}"
    );
}

#[tokio::test]
async fn two_specs_are_planned_at_once_while_a_third_one_is_coded() {
    let repo = TestRepo::new();
    repo.write("a.txt", "main\n");
    repo.commit("Add a");
    let state = plan_state(&repo).await;
    sent_chain(&state, &repo, 2).await;
    repo.write("src/t1.rs", "done\n");
    repo.commit("T001 · Task 1");
    leave_work(&repo);
    let before = checkout_state(&repo);
    let one = seed_spec(&state, UpdateSpecInput::default()).await;
    let two = seed_spec(&state, sendable(1)).await;

    let (first, second) = tokio::join!(post(&state, &one, "refine"), post(&state, &two, "validate"));

    assert_eq!((first.0, second.0), (StatusCode::OK, StatusCode::OK), "{} {}", first.1, second.1);
    for id in [&one, &two] {
        let dir = plan_dir(&state, id);
        assert_eq!(planned_commit(&repo, id), tip(&repo, "main"));
        assert_eq!(read(&dir, "a.txt").as_deref(), Some("main\n"));
        assert_eq!(read(&dir, "src/t1.rs"), None);
    }
    assert_eq!(checkout_state(&repo), before);
}

// --------------------------------------------------------- one run at a time

#[tokio::test]
async fn a_refused_run_does_not_move_the_directory_of_the_one_running() {
    let repo = TestRepo::new();
    let state = plan_state(&repo).await;
    let id = seed_spec(&state, sendable(1)).await;
    assert_eq!(post(&state, &id, "validate").await.0, StatusCode::OK);
    let running = planned_commit(&repo, &id);
    repo.commit("Main moved on");

    for action in ["validate", "generate", "feedback"] {
        let (status, body) = post(&state, &id, action).await;
        assert_eq!((status, body["message"].as_str()), (StatusCode::CONFLICT, Some(STILL_RUNNING)), "{action}");
    }
    // Canceled, with its agent not gone yet.
    set(&state, &id, UpdateSpecInput { status: Some(SpecStatus::Cancelled), ..Default::default() }).await;
    let (status, body) = post(&state, &id, "validate").await;
    assert_eq!((status, body["message"].as_str()), (StatusCode::CONFLICT, Some(STILL_RUNNING)));

    assert_eq!(planned_commit(&repo, &id), running);
    assert_eq!(captured(&state).len(), 1);
}

/// A request that passed every check before another one's run began: it waits
/// for the directory, and checks again.
#[tokio::test]
async fn a_run_that_waited_for_the_directory_is_refused_if_another_one_began() {
    let repo = TestRepo::new();
    let state = plan_state(&repo).await;
    let id = seed_spec(&state, sendable(1)).await;
    let dir = PlanDir::lock(&state.config.spec_worktrees_dir, &id).await.unwrap();
    let waiting = tokio::spawn({
        let (state, id) = (state.clone(), id.clone());
        async move { post(&state, &id, "validate").await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(!waiting.is_finished());

    set(&state, &id, UpdateSpecInput { status: Some(SpecStatus::Generating), ..Default::default() }).await;
    drop(dir);

    let (status, body) = waiting.await.unwrap();
    assert_eq!((status, body["message"].as_str()), (StatusCode::CONFLICT, Some(STILL_RUNNING)));
    assert!(!plan_dir(&state, &id).exists());
    assert!(captured(&state).is_empty());
}

#[tokio::test]
async fn of_two_requests_at_once_only_one_starts_a_run() {
    let repo = TestRepo::new();
    let state = plan_state(&repo).await;
    let id = seed_spec(&state, sendable(1)).await;

    let (a, b) = tokio::join!(post(&state, &id, "validate"), post(&state, &id, "generate"));

    let mut statuses = [a.0, b.0];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::OK, StatusCode::CONFLICT], "{} {}", a.1, b.1);
    assert_eq!(captured(&state).len(), 1);
    assert!(plan_dir(&state, &id).join("README.md").exists());
}

/// As when the page is reloaded: the server drops the request half way.
#[tokio::test]
async fn a_request_dropped_while_the_directory_is_made_still_starts_its_run() {
    let repo = TestRepo::new();
    let state = plan_state(&repo).await;
    let runs = [
        ("refine", UpdateSpecInput::default()),
        ("feedback", proposed_brief(None)),
        ("confirm-brief", proposed_brief(None)),
        ("generate", UpdateSpecInput { stage: Some(SpecStage::Generate), ..validate_stage(SpecStatus::Failed) }),
        ("validate", sendable(1)),
    ];
    for (n, (action, spec)) in runs.into_iter().enumerate() {
        let id = seed_spec(&state, spec).await;
        // Stands for a checkout that takes a while.
        let dir = PlanDir::lock(&state.config.spec_worktrees_dir, &id).await.unwrap();
        let request = tokio::spawn({
            let (state, id) = (state.clone(), id.clone());
            async move { post(&state, &id, action).await }
        });
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(!request.is_finished(), "{action}");
        request.abort();
        let _ = request.await;
        drop(dir);

        wait_until(&format!("{action}'s run to start"), || async { captured(&state).len() == n + 1 }).await;

        let spec = load_spec(&state, &id).await;
        assert_eq!(spec.status, SpecStatus::Generating, "{action}");
        match action {
            "feedback" => assert_eq!(spec.refine_messages.last().unwrap().content, "Use the queue"),
            "confirm-brief" => assert!(spec.brief_confirmed_at.is_some()),
            _ => {}
        }
    }
}

// ------------------------------------------------------- the run-finished listener

/// The listener with the end of `generated`'s run, then of `task`'s, and no more.
fn listen(state: &AppState, generated: &str, task: &str) -> tokio::task::JoinHandle<()> {
    let state = state.clone();
    let contexts = vec![
        AgentEntityContext::Spec { spec_id: generated.to_string() },
        AgentEntityContext::Task { task_id: task.to_string() },
    ];
    tokio::spawn(async move { run_listener(&state, contexts).await })
}

#[tokio::test]
async fn a_slow_checkout_does_not_hold_up_another_specs_chain() {
    let repo = TestRepo::new();
    let state = plan_state(&repo).await;
    let generated_id = seed_spec(&state, generated(None)).await;
    let (sent, tasks, _) = sent_chain(&state, &repo, 2).await;
    routes::spec_chain::advance_chain(&state, &sent).await;
    commit_task(&state, &repo, &tasks[0]).await;
    let slow = PlanDir::lock(&state.config.spec_worktrees_dir, &generated_id).await.unwrap();

    let listener = listen(&state, &generated_id, &tasks[0].id);

    wait_until("T002 to start", || async { captured(&state).len() == 2 }).await;
    assert_eq!(captured(&state)[1].entity_id, tasks[1].id);
    drop(slow);
    listener.await.unwrap();
    assert_eq!(captured(&state)[2].entity_id, generated_id);
}

/// At shutdown the listener is stopped, and what it started must not keep the
/// state: the server waits for that to store the last events.
#[tokio::test]
async fn a_stopped_listener_stops_the_validation_it_is_preparing() {
    let repo = TestRepo::new();
    let state = plan_state(&repo).await;
    let id = seed_spec(&state, generated(None)).await;
    let slow = PlanDir::lock(&state.config.spec_worktrees_dir, &id).await.unwrap();
    let holders = || Arc::strong_count(&state.sse_emitter);
    let before = holders();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tx.send(AgentEntityContext::Spec { spec_id: id.clone() }).unwrap();
    let listener = tokio::spawn(routes::spec_runs::handle_finished_runs(state.clone(), rx));
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(holders() > before);

    listener.abort();
    let _ = listener.await;

    wait_until("the state to be let go", || async { holders() == before }).await;
    drop(slow);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(captured(&state).is_empty());
}

// ------------------------------------------------------- when the directory goes

/// A spec ready to send that was planned: its directory is there.
async fn planned(state: &AppState) -> String {
    let id = seed_spec(state, sendable(1)).await;
    let (status, body) = post(state, &id, "validate").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    end_run(state, &id, SpecStatus::Ready).await;
    assert!(plan_dir(state, &id).exists());
    id
}

#[tokio::test]
async fn the_directory_goes_when_the_spec_is_sent() {
    let repo = TestRepo::new();
    let state = plan_state(&repo).await;
    let id = planned(&state).await;

    let (status, body) = post_send(&state, &id).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    wait_until_gone(&plan_dir(&state, &id)).await;
    assert_eq!(repo.git(&["worktree", "list"]).lines().count(), 1);
    // The chain itself works in the checkout.
    wait_until("T001 to start", || async { captured(&state).len() == 2 }).await;
    assert_eq!(captured(&state)[1].cwd, repo.path());
}

#[tokio::test]
async fn the_directory_goes_when_the_spec_is_deleted() {
    let repo = TestRepo::new();
    let state = plan_state(&repo).await;
    let (id, kept) = (planned(&state).await, planned(&state).await);

    let (status, body) = call(&state, Method::DELETE, &format!("/api/specs/{id}"), None).await;

    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    wait_until_gone(&plan_dir(&state, &id)).await;
    assert!(plan_dir(&state, &kept).join("README.md").exists());
}

#[tokio::test]
async fn the_directory_of_a_deleted_spec_stays_until_its_agent_ends() {
    let repo = TestRepo::new();
    let state = plan_state(&repo).await;
    let id = planned(&state).await;
    state.agent_service.track_for_test(&id).await;
    let dir = plan_dir(&state, &id);

    let (status, body) = call(&state, Method::DELETE, &format!("/api/specs/{id}"), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(dir.join("README.md").exists());

    state.agent_service.untrack_for_test(&id).await;
    spec_run_finished(&state, &id).await;
    wait_until_gone(&dir).await;
}

#[tokio::test]
async fn startup_removes_only_the_directories_of_specs_no_longer_planned() {
    let repo = TestRepo::new();
    let state = plan_state(&repo).await;
    let (planning, sent, deleted) = (planned(&state).await, planned(&state).await, planned(&state).await);
    set(&state, &sent, UpdateSpecInput { stage: Some(SpecStage::Closed), ..Default::default() }).await;
    let id = deleted.clone();
    state.db.call(move |conn| spec_service::delete_spec(conn, &id)).await.unwrap();
    // The user's own worktree, in a folder that happens to be ours.
    let theirs = state.config.spec_worktrees_dir.join("feature-x");
    repo.git(&["worktree", "add", "-q", "-b", "feature-x", theirs.to_str().unwrap()]);
    std::fs::write(theirs.join("work.txt"), "not committed").unwrap();

    routes::spec_runs::sweep_plan_dirs(state.clone()).await;

    assert!(plan_dir(&state, &planning).join("README.md").exists());
    assert!(!plan_dir(&state, &sent).exists());
    assert!(!plan_dir(&state, &deleted).exists());
    assert!(theirs.join("work.txt").exists());
    assert_eq!(repo.git(&["worktree", "list"]).lines().count(), 3);
}

#[tokio::test]
async fn the_directories_go_with_the_repository_and_with_all_the_data() {
    let deletes = [
        (Method::DELETE, "/api/repos/repo-1", None, StatusCode::NO_CONTENT),
        (Method::DELETE, "/api/data", Some(json!({ "confirmation": "DELETE" })), StatusCode::OK),
        (Method::POST, "/api/data/import", Some(json!({ "version": 1 })), StatusCode::OK),
    ];
    for (method, uri, body, expected) in deletes {
        let repo = TestRepo::new();
        let state = plan_state(&repo).await;
        let ids = [planned(&state).await, planned(&state).await];

        let (status, answer) = call(&state, method, uri, body).await;

        assert_eq!(status, expected, "{uri}: {answer}");
        for id in &ids {
            wait_until_gone(&plan_dir(&state, id)).await;
        }
        wait_until("git to forget them", || async { repo.git(&["worktree", "list"]).lines().count() == 1 }).await;
    }
}

// ------------------------------------------------------------- saving the brief

async fn put_brief(state: &AppState, id: &str, body: serde_json::Value) -> (StatusCode, serde_json::Value) {
    call(state, Method::PUT, &format!("/api/specs/{id}/brief"), Some(body)).await
}

#[tokio::test]
async fn a_saved_brief_is_what_the_next_change_request_works_on() {
    let repo = TestRepo::new();
    let state = plan_state(&repo).await;
    let id = seed_spec(&state, proposed_brief(None)).await;
    let before = load_spec(&state, &id).await;
    let mut changes = state.data_emitter.subscribe();

    let (status, body) = put_brief(&state, &id, json!({ "brief": "# MY OWN WORDS" })).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!((body["id"].as_str(), body["brief"].as_str()), (Some(id.as_str()), Some("# MY OWN WORDS")));
    assert_eq!(drain(&mut changes), vec![("spec".to_string(), "updated".to_string(), id.clone())]);
    let after = load_spec(&state, &id).await;
    assert_eq!((&after.stage, &after.status), (&SpecStage::Refine, &SpecStatus::Ready));
    assert_eq!(after.brief_state, before.brief_state);
    assert_eq!(after.brief_confirmed_at, None);
    assert!(after.refine_messages.is_empty());

    assert_eq!(post(&state, &id, "feedback").await.0, StatusCode::OK);
    let prompt = &captured(&state)[0].prompt;
    for needle in ["# MY OWN WORDS", "Use the queue", "Keep the rest of its text as it is"] {
        assert!(prompt.contains(needle), "missing {needle}");
    }
}

/// The agent answers a change request with a question, with every category
/// clear: the user's words are still there for the next turn, with all that was
/// said since.
#[tokio::test]
async fn a_saved_brief_outlives_a_question_of_the_agent() {
    let repo = TestRepo::new();
    let state = plan_state(&repo).await;
    let id = seed_spec(&state, proposed_brief(None)).await;
    assert_eq!(put_brief(&state, &id, json!({ "brief": "# MY OWN WORDS" })).await.0, StatusCode::OK);
    assert_eq!(post(&state, &id, "feedback").await.0, StatusCode::OK);
    let asked = crate::agent::sdd_output::RefineResult {
        categories: load_spec(&state, &id).await.brief_state.unwrap().categories,
        security_findings: vec![],
        question: Some("WHICH QUEUE?".into()),
        brief: None,
    };
    let spec_id = id.clone();
    state.db.call(move |conn| spec_service::apply_refine_result(conn, &spec_id, &asked)).await.unwrap();
    state.agent_service.untrack_for_test(&id).await;

    let (status, body) = post(&state, &id, "confirm-brief").await;
    assert_eq!(
        (status, body["message"].as_str()),
        (StatusCode::CONFLICT, Some(spec_service::BRIEF_HAS_OPEN_QUESTIONS))
    );
    assert_eq!(load_spec(&state, &id).await.brief.as_deref(), Some("# MY OWN WORDS"));
    // Editing it meanwhile is fine.
    assert_eq!(put_brief(&state, &id, json!({ "brief": "# MY LAST WORDS" })).await.0, StatusCode::OK);

    let answer = Some(json!({ "message": "THE ONE WE HAVE" }));
    let (status, body) = call(&state, Method::POST, &format!("/api/specs/{id}/feedback"), answer).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    let prompt = &captured(&state)[1].prompt;
    for needle in [
        "# MY LAST WORDS",
        "Use the queue",
        "WHICH QUEUE?",
        "THE ONE WE HAVE",
        "including the ones you answered with a question",
    ] {
        assert!(prompt.contains(needle), "missing {needle}");
    }
}

#[tokio::test]
async fn a_brief_is_saved_only_over_one_proposed_in_an_idle_refine_stage() {
    let state = migrated_test_state(&unique_data_dir()).await;
    let no_brief = UpdateSpecInput { status: Some(SpecStatus::Ready), ..Default::default() };
    let generating = UpdateSpecInput { status: Some(SpecStatus::Generating), ..proposed_brief(None) };
    let new = json!({ "brief": "# New" });
    let cases = [
        (proposed_brief(None), json!({ "brief": " \n" }), StatusCode::BAD_REQUEST, "The brief can't be empty."),
        (proposed_brief(None), json!({}), StatusCode::BAD_REQUEST, "The brief can't be empty."),
        (
            no_brief,
            new.clone(),
            StatusCode::BAD_REQUEST,
            "There is no brief to edit yet. Answer the agent's questions first.",
        ),
        (
            validate_stage(SpecStatus::Ready),
            new.clone(),
            StatusCode::BAD_REQUEST,
            "Only a spec in the refine stage can change its brief (stage: validate)",
        ),
        (generating, new.clone(), StatusCode::CONFLICT, STILL_RUNNING),
    ];
    for (spec, body, code, message) in cases {
        let id = seed_spec(&state, spec).await;
        let before = load_spec(&state, &id).await.brief;

        let (status, answer) = put_brief(&state, &id, body).await;

        assert_eq!((status, answer["message"].as_str()), (code, Some(message)));
        assert_eq!(load_spec(&state, &id).await.brief, before);
    }
    assert_eq!(put_brief(&state, "missing", new).await.0, StatusCode::NOT_FOUND);
}
