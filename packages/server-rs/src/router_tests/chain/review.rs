//! Adversarial code review (`POST` / `PATCH /api/tasks/:id/adversarial-review`)
//! on a spec's PR card.

use super::*;
use crate::models::task::ReviewSeverity;

const REVIEWER_ROLE: &str = "You are the adversarial code reviewer";

struct ReviewedCard {
    _repo: TestRepo,
    state: AppState,
    _spec_id: String,
    t1: Task,
    card_id: String,
    tip: String,
}

impl ReviewedCard {
    async fn new() -> Self {
        let repo = TestRepo::new();
        let state = chain_state(&repo).await;
        let (spec_id, t1, card, tip) = reviewing_card(&state, &repo).await;
        Self { _repo: repo, state, _spec_id: spec_id, t1, card_id: card.id, tip }
    }

    async fn start_review(&self, body: Option<serde_json::Value>) -> (StatusCode, serde_json::Value) {
        post_task(&self.state, &self.card_id, "adversarial-review", body).await
    }

    async fn patch_finding(&self, finding_id: &str, resolved: bool) -> (StatusCode, serde_json::Value) {
        call(
            &self.state,
            Method::PATCH,
            &format!("/api/tasks/{}/adversarial-review", self.card_id),
            Some(json!({ "finding_id": finding_id, "resolved": resolved })),
        )
        .await
    }

    async fn card(&self) -> Task {
        load_task(&self.state, &self.card_id).await
    }
}

#[tokio::test]
async fn adversarial_review_starts_read_only_with_diff_and_preserves_verification() {
    let it = ReviewedCard::new().await;
    let verification_before = it.card().await.verification.clone();
    assert!(verification_before.is_some());
    let starts = captured(&it.state).len();

    let (status, body) = it.start_review(None).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "review_started");
    let card = it.card().await;
    assert_eq!(card.status, TaskStatus::Coding);
    assert!(card.is_adversarial_review_running());
    assert_eq!(card.verification, verification_before, "verification must stay untouched");
    let review = card.adversarial_review.as_ref().unwrap();
    assert_eq!(review.status, "running");
    assert_eq!(review.commit_sha.as_deref(), Some(it.tip.as_str()));

    let all = captured(&it.state);
    assert_eq!(all.len(), starts + 1);
    let start = &all[starts];
    assert_eq!(start.entity_id, it.card_id);
    assert_eq!(start.plan_only, Some(true), "adversarial review MUST run read-only");
    assert!(start.prompt.contains(REVIEWER_ROLE), "{}", start.prompt);
    assert!(start.prompt.contains("## Branch diff"), "{}", start.prompt);
    assert!(start.prompt.contains("---ADVERSARIAL_REVIEW_START---"), "{}", start.prompt);
}

#[tokio::test]
async fn adversarial_review_accepts_reviewer_agent_override_and_toggles_finding_resolved() {
    let it = ReviewedCard::new().await;
    let starts = captured(&it.state).len();

    let (status, body) = it
        .start_review(Some(json!({ "agent_type": "codex" })))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let card = it.card().await;
    assert_eq!(
        card.adversarial_review.as_ref().and_then(|r| r.agent_type.as_deref()),
        Some("codex")
    );
    let all = captured(&it.state);
    assert_eq!(all.len(), starts + 1);
    assert_eq!(all[starts].plan_only, Some(true));

    // Simulate completion recording two findings via the service transition.
    let completed = crate::models::task::AdversarialReview {
        status: "completed".to_string(),
        summary: "Found one blocker.".to_string(),
        findings: vec![crate::models::task::AdversarialFinding {
            id: "F001".to_string(),
            severity: ReviewSeverity::Blocker,
            title: "Missing null check".to_string(),
            file: "src/app.rs".to_string(),
            line: Some(12),
            detail: "Unwraps user input".to_string(),
            suggestion: "Return Validation error".to_string(),
            resolved: false,
        }],
        agent_type: Some("codex".to_string()),
        agent_model: None,
        commit_sha: Some(it.tip.clone()),
        error: None,
        reviewed_at: Some("2026-12-16T00:00:00Z".to_string()),
    };
    let card_id = it.card_id.clone();
    it.state
        .db
        .call(move |conn| spec_chain_service::record_adversarial_review(conn, &card_id, &completed))
        .await
        .unwrap();

    let (status, body) = it.patch_finding("F001", true).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["adversarial_review"]["findings"][0]["resolved"], true);

    let (status, _) = it.patch_finding("F999", true).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn adversarial_review_refuses_spec_tasks_and_minimax_and_resets_cleanly_on_restart() {
    let it = ReviewedCard::new().await;

    let (status, body) = post_task(&it.state, &it.t1.id, "adversarial-review", None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");

    let (status, body) = it.start_review(Some(json!({ "agent_type": "minimax" }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // Start review, then simulate a server restart: verification stays intact, review marks failed.
    let verification_before = it.card().await.verification.clone();
    let (status, body) = it.start_review(None).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    it.state
        .db
        .call(spec_chain_service::reset_interrupted_chains)
        .await
        .unwrap();

    let after = it.card().await;
    assert_eq!(after.status, TaskStatus::AwaitingReview);
    assert_eq!(after.verification, verification_before, "restart must not wipe verification");
    let review = after.adversarial_review.unwrap();
    assert_eq!(review.status, "failed");
    assert_eq!(review.error.as_deref(), Some(spec_chain_service::REVIEW_RESTART_NOTE));
}
