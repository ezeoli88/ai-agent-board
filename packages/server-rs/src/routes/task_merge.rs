//! Merge locally (`/api/tasks/:id/merge-local`): finishes a task in review
//! (either a standard task whose local repo has no GitHub/GitLab remote, or a
//! `spec_pr` card in a local checkout) by merging its branch into its target
//! branch ([`local_merge`], which says how and when it refuses).
//!
//! - `GET` says whether the task can be merged locally, and what into what.
//! - `POST` merges it. A refusal is a 409 with the reason, and changes nothing:
//!   the task stays in review.

use std::path::PathBuf;

use axum::{
    extract::{Path, State},
    Json,
};
use serde_json::{json, Value};
use tracing::{info, warn};

use crate::error::AppError;
use crate::models::task::{Task, TaskKind, TaskStatus};
use crate::routes::spec_chain::{self, readable, reason_text};
use crate::routes::tasks::{detached, load_task};
use crate::services::checkout_git;
use crate::services::git_service::{GitService, LocalOrigin};
use crate::services::local_merge::{self, MergeKind, Merged, TaskBranch};
use crate::services::spec_chain_service::{self, PrTip};
use crate::services::{repo_service, task_service};
use crate::AppState;

const NOT_MERGEABLE_KIND: &str = "Only a standard task or Spec PR can be merged locally.";
const NOT_LOCAL: &str = "Merge locally is for repositories added from this computer. Use Create PR.";
const NO_WORKTREE: &str = "The task's worktree is gone, so there is nothing to merge.";
const TAKEN: &str = "The task is no longer in review: its PR or merge may be under way already.";

/// What Merge locally merges, into what.
enum Plan {
    Standard {
        /// The repository the task was created for, as registered.
        repo_path: PathBuf,
        /// The task's worktree, where its branch is.
        worktree: PathBuf,
        /// The task's branch there.
        task_branch: String,
    },
    SpecPr {
        /// The spec's local checkout, where both branches live.
        repo_path: PathBuf,
        /// The spec's branch (`spec/...`).
        spec_branch: String,
        /// The spec's base branch (`main`, etc.).
        target_branch: String,
        /// The spec ID owning this PR card.
        spec_id: String,
        /// Whether `origin` points to GitHub/GitLab (Create PR stays primary).
        has_hosted_remote: bool,
    },
}

impl Plan {
    fn repo_path(&self) -> &PathBuf {
        match self {
            Self::Standard { repo_path, .. } | Self::SpecPr { repo_path, .. } => repo_path,
        }
    }

    fn task_branch(&self) -> &str {
        match self {
            Self::Standard { task_branch, .. } => task_branch,
            Self::SpecPr { spec_branch, .. } => spec_branch,
        }
    }

    fn target_branch<'a>(&'a self, task: &'a Task) -> &'a str {
        match self {
            Self::Standard { .. } => task.target_branch.as_str(),
            Self::SpecPr { target_branch, .. } => target_branch.as_str(),
        }
    }

    fn has_hosted_remote(&self) -> bool {
        match self {
            Self::Standard { .. } => false,
            Self::SpecPr { has_hosted_remote, .. } => *has_hosted_remote,
        }
    }
}

/// GET /api/tasks/:id/merge-local
pub(crate) async fn merge_local_info(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let task = load_task(&state, &id).await?;
    Ok(Json(match plan(&state, &task).await {
        Ok(plan) => json!({
            "available": true,
            "task_branch": plan.task_branch(),
            "target_branch": plan.target_branch(&task),
            "repo_path": plan.repo_path().display().to_string(),
            "has_hosted_remote": plan.has_hosted_remote(),
        }),
        Err(e) => json!({ "available": false, "reason": reason_text(&e) }),
    }))
}

/// POST /api/tasks/:id/merge-local
pub(crate) async fn merge_locally(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    info!(id = %id, "POST /tasks/:id/merge-local");
    let task = load_task(&state, &id).await?;
    let plan = plan(&state, &task).await?;
    match plan {
        Plan::Standard { repo_path, worktree, task_branch } => {
            merge_standard_task(state, task, repo_path, worktree, task_branch).await
        }
        Plan::SpecPr { repo_path, spec_branch, target_branch, spec_id, .. } => {
            merge_spec_pr(state, task, repo_path, spec_branch, target_branch, spec_id).await
        }
    }
}

async fn merge_standard_task(
    state: AppState,
    task: Task,
    repo_path: PathBuf,
    worktree: PathBuf,
    task_branch: String,
) -> Result<Json<Value>, AppError> {
    let task_id = task.id.clone();
    if !state.db.call(move |conn| task_service::begin_local_merge(conn, &task_id)).await? {
        return Err(AppError::Conflict(TAKEN.to_string()));
    }
    let plan = Plan::Standard { repo_path, worktree, task_branch };
    // To its end even if the request is dropped: the task is claimed.
    detached("Merge locally", async move {
        match merge_standard(&state, &task, &plan).await {
            Ok(merged) => Ok(Json(finish_standard(&state, &task, &plan, merged).await)),
            Err(e) => {
                let e = readable(e);
                give_back_standard(&state, &task, &reason_text(&e)).await;
                Err(e)
            }
        }
    })
    .await
}

async fn merge_spec_pr(
    state: AppState,
    task: Task,
    repo_path: PathBuf,
    spec_branch: String,
    target_branch: String,
    spec_id: String,
) -> Result<Json<Value>, AppError> {
    let chain = spec_chain::load_chain(&state, &spec_id).await?;
    if let Some(sha) = spec_chain::recover_pr_commit(&state, &chain, &task.id).await? {
        return Err(AppError::Conflict(format!(
            "A change request was committed just before the server stopped ({}). It is recorded on the card now: review it, then merge again.",
            checkout_git::short_sha(&sha)
        )));
    }
    let commits = prepare_spec_local_merge(&state, &chain, &repo_path, &spec_branch)
        .await
        .map_err(readable)?;

    let (task_id, commits_to_store) = (task.id.clone(), commits.clone());
    state
        .db
        .call(move |conn| spec_chain_service::begin_pr_creation(conn, &task_id, commits_to_store.as_ref()))
        .await?;
    if let Some(tip) = &commits {
        spec_chain::log_recorded_commits(&state, &task.id, &tip.commit_sha).await;
    }
    spec_chain::task_changed(&state, &spec_id, &task.id, "approved").await;

    detached("Merge spec locally", async move {
        match local_merge::merge_local_branch(&repo_path, &target_branch, &spec_branch, &task.title).await {
            Ok(merged) => Ok(Json(
                finish_spec_pr(&state, &task, &spec_id, &repo_path, &spec_branch, &target_branch, merged).await,
            )),
            Err(e) => {
                let e = readable(e);
                give_back_spec_pr(&state, &task, &spec_id, &reason_text(&e)).await;
                Err(e)
            }
        }
    })
    .await
}

/// Checks the checkout before claiming a `spec_pr` card for local merge:
/// - no other spec chain holds the checkout;
/// - `spec_branch` still has the card's last recorded commit (`pr_tip`), and if
///   the user added commits on top of it, returns them to record;
/// - if the user's checkout is currently on `spec_branch`, it must have no
///   uncommitted changes or merge in progress so nothing is left out of the merge.
async fn prepare_spec_local_merge(
    state: &AppState,
    chain: &spec_chain::Chain,
    repo_path: &std::path::Path,
    spec_branch: &str,
) -> Result<Option<PrTip>, AppError> {
    let tip = spec_chain::free_pr_tip(state, chain).await?;
    let spec_head = checkout_git::resolve_base(repo_path, spec_branch).await?;
    let commits = match tip.as_deref() {
        Some(recorded) if recorded != spec_head => {
            spec_chain::ensure_has_commit(repo_path, recorded, &spec_head).await?;
            Some(spec_chain::tip_at(chain, repo_path, &spec_head).await)
        }
        _ => None,
    };
    if checkout_git::current_branch(repo_path).await?.as_deref() == Some(spec_branch) {
        checkout_git::ensure_clean_on_branch(repo_path, spec_branch, Some(&spec_head)).await?;
    }
    Ok(commits)
}

/// Whether `task` can be merged locally, and if so what into what. Only reads.
async fn plan(state: &AppState, task: &Task) -> Result<Plan, AppError> {
    match task.kind {
        TaskKind::Standard => plan_standard(state, task).await,
        TaskKind::SpecPr => plan_spec_pr(state, task).await,
        TaskKind::SpecTask => Err(AppError::Conflict(NOT_MERGEABLE_KIND.to_string())),
    }
}

async fn plan_standard(state: &AppState, task: &Task) -> Result<Plan, AppError> {
    if !matches!(task.status, TaskStatus::AwaitingReview | TaskStatus::Review) {
        return Err(AppError::Conflict(format!(
            "Only a task in review can be merged. This one is {}.",
            task.status.as_str()
        )));
    }
    let repo_path = local_repo_path(state, task).await?;
    if let LocalOrigin::Hosted(remote) = GitService::local_origin(&repo_path).await? {
        return Err(AppError::Conflict(format!("The repository's origin is {remote}. Use Create PR.")));
    }
    let worktree = state
        .git_service
        .get_worktree_path(&task.id)
        .await
        .filter(|path| path.is_dir())
        .ok_or_else(|| AppError::Conflict(NO_WORKTREE.to_string()))?;
    let task_branch = state.git_service.get_current_branch(&worktree).await?;
    if task_branch.is_empty() || task_branch == "HEAD" {
        return Err(AppError::Conflict("The task's worktree is not on a branch, so there is nothing to merge.".to_string()));
    }
    Ok(Plan::Standard { repo_path, worktree, task_branch })
}

async fn plan_spec_pr(state: &AppState, task: &Task) -> Result<Plan, AppError> {
    if task.status != TaskStatus::AwaitingReview {
        return Err(AppError::Conflict(format!(
            "Only a Spec PR awaiting review can be merged locally. This one is {}.",
            task.status.as_str()
        )));
    }
    let spec_id = task
        .spec_id
        .clone()
        .ok_or_else(|| AppError::Conflict("The PR card has no spec.".to_string()))?;
    let chain = spec_chain::load_chain(state, &spec_id).await?;
    let (repo, branch) = chain.workspace().map_err(AppError::Conflict)?;
    if !checkout_git::branch_exists(repo, branch).await? {
        return Err(AppError::Conflict(format!(
            "The spec branch {branch} no longer exists in {}.",
            repo.display()
        )));
    }
    let target_branch = chain
        .spec
        .base_branch
        .clone()
        .unwrap_or_else(|| task.target_branch.clone());
    let has_hosted_remote = matches!(GitService::local_origin(repo).await?, LocalOrigin::Hosted(_));
    Ok(Plan::SpecPr {
        repo_path: repo.to_path_buf(),
        spec_branch: branch.to_string(),
        target_branch,
        spec_id,
        has_hosted_remote,
    })
}

/// The folder of the task's repository, which must be one added from this
/// computer (`file://`) and still be there.
async fn local_repo_path(state: &AppState, task: &Task) -> Result<PathBuf, AppError> {
    let repo = match task.repository_id.clone() {
        Some(repo_id) => state.db.call(move |conn| repo_service::get_repository_by_id(conn, &repo_id)).await?,
        None => None,
    };
    let url = repo.map(|repo| repo.url).unwrap_or_else(|| task.repo_url.clone());
    let Some(path) = url.strip_prefix("file://").or_else(|| url.strip_prefix("file:\\\\")) else {
        return Err(AppError::Conflict(NOT_LOCAL.to_string()));
    };
    let path = PathBuf::from(path);
    if !path.is_dir() {
        return Err(AppError::Conflict(format!("The repository is no longer at {}.", path.display())));
    }
    Ok(path)
}

/// Checks what it can first, commits what the agent left uncommitted (as
/// Create PR does: it is part of the task), then merges.
async fn merge_standard(state: &AppState, task: &Task, plan: &Plan) -> Result<Merged, AppError> {
    let Plan::Standard { repo_path, worktree, task_branch } = plan else {
        unreachable!("merge_standard only runs for Plan::Standard");
    };
    let target = task.target_branch.as_str();
    local_merge::ensure_can_merge(repo_path, target).await?;
    if state.git_service.has_changes(worktree).await? {
        let message = format!("feat: {}\n\nAutomated changes by Agent Board", task.title);
        state.git_service.commit_changes(worktree, &message).await?;
    }
    let branch = TaskBranch { source: worktree, branch: task_branch, title: &task.title };
    local_merge::merge_task_branch(repo_path, target, &branch).await
}

/// The standard task is `done`, and its worktree removed. Returns the answer.
async fn finish_standard(state: &AppState, task: &Task, plan: &Plan, merged: Merged) -> Value {
    let Plan::Standard { repo_path, worktree, task_branch } = plan else {
        unreachable!("finish_standard only runs for Plan::Standard");
    };
    let task_id = task.id.clone();
    match state.db.call(move |conn| task_service::finish_local_merge(conn, &task_id)).await {
        Ok(true) => {}
        Ok(false) => warn!(id = %task.id, "Merged locally, but the task was no longer claimed"),
        Err(e) => warn!(id = %task.id, error = %e, "Merged locally, but the task could not be marked done"),
    }
    let warnings: Vec<String> = remove_worktree(state, &task.id, worktree).await.into_iter().collect();
    state.sse_emitter.emit_status(&task.id, "done").await;
    state.data_emitter.emit_change("task", "updated", Some(&task.id));

    merge_response_json(repo_path, task_branch, &task.target_branch, merged, warnings, false)
}

/// The `spec_pr` card is `done` and its spec is closed `ready`. Returns the answer.
async fn finish_spec_pr(
    state: &AppState,
    task: &Task,
    spec_id: &str,
    repo_path: &std::path::Path,
    spec_branch: &str,
    target_branch: &str,
    merged: Merged,
) -> Value {
    let task_id = task.id.clone();
    match state.db.call(move |conn| spec_chain_service::finish_spec_local_merge(conn, &task_id)).await {
        Ok(true) => {}
        Ok(false) => warn!(id = %task.id, "Merged spec locally, but the PR card was no longer claimed"),
        Err(e) => warn!(id = %task.id, error = %e, "Merged spec locally, but the PR card could not be marked done"),
    }
    spec_chain::task_changed(state, spec_id, &task.id, "done").await;

    merge_response_json(repo_path, spec_branch, target_branch, merged, vec![], true)
}

fn merge_response_json(
    repo_path: &std::path::Path,
    branch: &str,
    target: &str,
    merged: Merged,
    warnings: Vec<String>,
    is_spec_pr: bool,
) -> Value {
    let repo = repo_path.display();
    let mut message = match merged.kind {
        MergeKind::FastForward => format!("Merged {branch} into {target} in {repo} (fast-forward)."),
        MergeKind::MergeCommit => format!("Merged {branch} into {target} in {repo} with a merge commit."),
        MergeKind::AlreadyMerged => format!("{target} in {repo} already had the changes. Nothing was merged."),
    };
    if let Some(checkout) = merged.checkout.as_ref().filter(|_| merged.kind != MergeKind::AlreadyMerged) {
        message.push_str(&format!(" The files in {} were updated.", checkout.display()));
    } else if is_spec_pr && merged.kind != MergeKind::AlreadyMerged {
        message.push_str(&format!(" Run `git switch {target}` when ready to switch branches."));
    }
    json!({
        "status": "done",
        "merge": merged.kind,
        "commit": merged.commit,
        "task_branch": branch,
        "target_branch": target,
        "repo_path": repo_path.display().to_string(),
        "checkout": merged.checkout.map(|path| path.display().to_string()),
        "message": message,
        "warnings": warnings,
    })
}

/// Removes the task's worktree, as a merged PR's is: all of it is in the
/// target branch now. Kept when it has changes again, which would be lost.
/// Returns why it was not removed.
async fn remove_worktree(state: &AppState, task_id: &str, worktree: &std::path::Path) -> Option<String> {
    if !matches!(state.git_service.has_changes(worktree).await, Ok(false)) {
        return Some(format!(
            "The task's worktree ({}) was kept: it has changes that are not in the merge.",
            worktree.display()
        ));
    }
    match state.git_service.cleanup_worktree(task_id, true).await {
        Ok(()) => None,
        Err(e) => {
            warn!(id = %task_id, error = %e, "Could not remove the worktree after merging locally");
            Some(format!("The task's worktree ({}) could not be removed: {e}", worktree.display()))
        }
    }
}

/// The merge did not happen: the standard task goes back where it was, with `reason`.
async fn give_back_standard(state: &AppState, task: &Task, reason: &str) {
    let (task_id, status, error) = (task.id.clone(), task.status.clone(), reason.to_string());
    let given_back = state.db.call(move |conn| task_service::end_local_merge(conn, &task_id, status, &error)).await;
    if let Err(e) = given_back {
        warn!(id = %task.id, error = %e, "Could not put the task back in review after Merge locally failed");
    }
    state.sse_emitter.emit_status(&task.id, task.status.as_str()).await;
    state.data_emitter.emit_change("task", "updated", Some(&task.id));
}

/// The spec merge did not happen: the PR card returns to review with `reason`.
async fn give_back_spec_pr(state: &AppState, task: &Task, spec_id: &str, reason: &str) {
    let (task_id, error) = (task.id.clone(), reason.to_string());
    if let Err(e) = state
        .db
        .call(move |conn| spec_chain_service::record_pr_not_created(conn, &task_id, &error))
        .await
    {
        warn!(id = %task.id, error = %e, "Could not put the Spec PR back in review after Merge locally failed");
    }
    spec_chain::task_changed(state, spec_id, &task.id, "awaiting_review").await;
}
