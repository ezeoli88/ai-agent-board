//! Run checks again (`POST /api/tasks/:id/verify`) on a spec's PR card.

use super::*;

const CHECKS_AGENT: &str = "You are the verification agent";

/// A PR card awaiting review, after checks that ran on the last task's commit.
struct Reviewed {
    repo: TestRepo,
    state: AppState,
    spec_id: String,
    t1: Task,
    card_id: String,
    /// The last task's commit.
    tip: String,
}

impl Reviewed {
    async fn new() -> Self {
        let repo = TestRepo::new();
        let state = chain_state(&repo).await;
        let (spec_id, t1, card, tip) = reviewing_card(&state, &repo).await;
        Self { repo, state, spec_id, t1, card_id: card.id, tip }
    }

    async fn verify(&self) -> (StatusCode, serde_json::Value) {
        post_task(&self.state, &self.card_id, "verify", None).await
    }

    async fn card(&self) -> Task {
        load_task(&self.state, &self.card_id).await
    }

    async fn set_status(&self, status: &'static str) {
        let id = self.card_id.clone();
        self.state
            .db
            .call(move |conn| Ok(conn.execute("UPDATE tasks SET status = ?2 WHERE id = ?1", [id.as_str(), status])?))
            .await
            .unwrap();
    }

    /// The card's checks, as the API gives them.
    async fn checks(&self) -> serde_json::Value {
        let (_, card) = call(&self.state, Method::GET, &format!("/api/tasks/{}", self.card_id), None).await;
        card["verification"].clone()
    }

    async fn assert_refused(&self, code: Option<&str>, message: &str) {
        let before = (snapshot(&self.state, &self.repo, &self.spec_id).await, self.checks().await);

        let (status, body) = self.verify().await;

        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["code"].as_str(), code, "{body}");
        assert_eq!(body["message"], message);
        assert_eq!((snapshot(&self.state, &self.repo, &self.spec_id).await, self.checks().await), before);
    }
}

#[tokio::test]
async fn verify_runs_the_checks_again_on_the_branch_as_it_is_now() {
    let it = Reviewed::new().await;
    it.repo.write("mine.txt", "the user's\n");
    let mine = it.repo.commit("Mine");
    let starts = captured(&it.state).len();

    let (status, body) = it.verify().await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "status": "verification_started", "message": "Agent started on the checks" }));
    let card = it.card().await;
    assert_eq!((card.status, card.verification, card.error, card.run_note), (TaskStatus::Coding, None, None, None));
    assert_eq!(card.commit_sha.as_deref(), Some(mine.as_str()), "the user's commits are recorded");
    assert!(card.changes_data.unwrap().contains("mine.txt"));
    let history = it.state.sse_emitter.get_history(&it.card_id).await;
    assert!(logs(&history).contains(&format!("Recorded your commits up to {}.", &mine[..7])));
    assert!(chat_messages(&history).is_empty(), "nobody wrote in the chat");
    assert_eq!(statuses(&it.state, &it.card_id).await.last().map(String::as_str), Some("coding"));
    assert_eq!(load_spec(&it.state, &it.spec_id).await.status, SpecStatus::Generating);
    let all = captured(&it.state);
    assert_eq!(all.len(), starts + 1);
    assert_eq!(all[starts].entity_id, it.card_id);
    assert!(all[starts].prompt.contains(CHECKS_AGENT), "{}", all[starts].prompt);

    it.assert_refused(None, "The PR card is not awaiting review (status: coding).").await;
}

#[tokio::test]
async fn verify_is_only_for_a_pr_card_in_review() {
    let it = Reviewed::new().await;
    it.state
        .db
        .call(|conn| {
            conn.execute(
                "INSERT INTO tasks (id, title, description, repo_url, repository_id, status) \
                 VALUES ('standard-1', 't', 'd', 'u', 'repo-1', 'awaiting_review')",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    for id in ["standard-1", it.t1.id.as_str()] {
        let (status, body) = post_task(&it.state, id, "verify", None).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["message"], "Only the PR card of a spec has checks to run.");
    }

    for status in ["pr_created", "done", "canceled"] {
        it.set_status(status).await;
        it.assert_refused(None, &format!("The PR card is not awaiting review (status: {status}).")).await;
    }
    it.set_status("merge_conflicts").await;
    let resolve = "The PR has conflicts with its base branch. Resolve them on the PR card, or click Back to review there first.";
    it.assert_refused(None, resolve).await;
}

#[tokio::test]
async fn verify_needs_the_checkout_a_change_request_needs() {
    let it = Reviewed::new().await;
    let branch = current_branch(&it.repo);

    it.repo.write("mine.txt", "the user's\n");
    it.assert_refused(Some("DIRTY_TREE"), DIRTY).await;
    std::fs::remove_file(it.repo.path().join("mine.txt")).unwrap();

    it.repo.git(&["switch", "-q", "main"]);
    it.assert_refused(Some("WRONG_BRANCH"), &format!("The checkout is on main. Switch to {branch} first.")).await;
    it.repo.git(&["switch", "-q", &branch]);

    it.repo.git(&["commit", "-q", "--amend", "-m", "Reworded"]);
    let gone = format!(
        "The spec branch no longer has the card's last commit ({0}). Put the branch back at {0}, then try again.",
        &it.tip[..7]
    );
    it.assert_refused(Some("HEAD_MOVED"), &gone).await;
    it.repo.git(&["reset", "-q", "--hard", &it.tip]);

    let running = UpdateSpecInput {
        stage: Some(SpecStage::Sent),
        status: Some(SpecStatus::Generating),
        ..Default::default()
    };
    seed_spec(&it.state, running).await;
    it.assert_refused(Some("CHAIN_RUNNING"), "Another spec is running in this repository's checkout.").await;
}

#[tokio::test]
async fn checks_cut_by_a_restart_are_blocked_and_can_run_again() {
    let it = Reviewed::new().await;
    it.repo.write("mine.txt", "the user's\n");
    let mine = it.repo.commit("Mine");
    assert_eq!(it.verify().await.0, StatusCode::OK);
    it.state.agent_service.untrack_for_test(&it.card_id).await;

    reset_interrupted_runs(&it.state.db).await;

    assert_eq!(it.card().await.status, TaskStatus::AwaitingReview);
    assert_eq!(load_spec(&it.state, &it.spec_id).await.status, SpecStatus::Ready);
    let checks = it.checks().await;
    assert_eq!((checks["result"].as_str(), checks["tests"].as_str()), (Some("blocked"), Some("n/a")));
    assert_eq!(checks["notes"], spec_chain_service::CHECKS_RESTART_NOTE);
    assert_eq!(checks["commit_sha"], mine);

    assert_eq!(it.verify().await.0, StatusCode::OK);
    assert_eq!(it.checks().await, serde_json::Value::Null);
}

#[tokio::test]
async fn checks_that_cannot_start_return_the_card_to_review_blocked() {
    let it = Reviewed::new().await;
    // An earlier run of the card is still tracked: the start is refused.
    it.state.agent_service.track_for_test(&it.card_id).await;

    let (status, body) = it.verify().await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(it.card().await.status, TaskStatus::AwaitingReview);
    assert_eq!(load_spec(&it.state, &it.spec_id).await.status, SpecStatus::Ready);
    let checks = it.checks().await;
    assert_eq!(checks["result"], "blocked");
    assert!(checks["notes"].as_str().unwrap().contains("already running"), "{checks}");
    assert_eq!(checks["commit_sha"], it.tip);
}

#[tokio::test]
async fn verify_goes_on_from_an_unrecorded_change() {
    let repo = TestRepo::new();
    let state = chain_state(&repo).await;
    let (_, card, sha) = card_with_an_unrecorded_change(&state, &repo, "Rename it").await;

    let (status, body) = post_task(&state, &card.id, "verify", None).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_card_recovered(&state, &card.id, &sha).await;
    let running = load_task(&state, &card.id).await;
    assert_eq!((running.status, running.verification), (TaskStatus::Coding, None));
    assert!(captured(&state).pop().unwrap().prompt.contains(CHECKS_AGENT));
}

/// A page reload right after the click: the server drops the request.
#[tokio::test]
async fn the_checks_start_even_if_their_request_is_dropped() {
    let it = Reviewed::new().await;
    let starts = captured(&it.state).len();

    // Dropped as soon as the card is claimed.
    tokio::select! {
        biased;
        _ = async {
            while it.card().await.status != TaskStatus::Coding {
                tokio::task::yield_now().await;
            }
        } => {}
        _ = it.verify() => {}
    }

    wait_until("the checks to start", || async { captured(&it.state).len() > starts }).await;
}
