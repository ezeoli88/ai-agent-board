//! Merge locally (`/api/tasks/:id/merge-local`): finishes a standard task in
//! review whose repository was added from this computer and has no GitHub or
//! GitLab remote, where Create PR can't. Its branch is merged into its target
//! branch in that repository ([`local_merge`], which says how and when it
//! refuses), and the task ends `done`, its worktree removed, like a merged PR's.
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
use crate::routes::spec_chain::{readable, reason_text};
use crate::routes::tasks::{detached, load_task};
use crate::services::git_service::{GitService, LocalOrigin};
use crate::services::local_merge::{self, MergeKind, Merged, TaskBranch};
use crate::services::{repo_service, task_service};
use crate::AppState;

const NOT_STANDARD: &str = "Only a standard task can be merged locally.";
const NOT_LOCAL: &str = "Merge locally is for repositories added from this computer. Use Create PR.";
const NO_WORKTREE: &str = "The task's worktree is gone, so there is nothing to merge.";
const TAKEN: &str = "The task is no longer in review: its PR or merge may be under way already.";

/// What Merge locally merges, into what.
struct Plan {
    /// The repository the task was created for, as registered.
    repo_path: PathBuf,
    /// The task's worktree, where its branch is.
    worktree: PathBuf,
    /// The task's branch there.
    task_branch: String,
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
            "task_branch": plan.task_branch,
            "target_branch": task.target_branch,
            "repo_path": plan.repo_path.display().to_string(),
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
    let task_id = id.clone();
    if !state.db.call(move |conn| task_service::begin_local_merge(conn, &task_id)).await? {
        return Err(AppError::Conflict(TAKEN.to_string()));
    }
    // To its end even if the request is dropped: the task is claimed.
    detached("Merge locally", async move {
        match merge(&state, &task, &plan).await {
            Ok(merged) => Ok(Json(finish(&state, &task, &plan, merged).await)),
            Err(e) => {
                let e = readable(e);
                give_back(&state, &task, &reason_text(&e)).await;
                Err(e)
            }
        }
    })
    .await
}

/// Whether `task` can be merged locally, and if so what into what. Only reads.
async fn plan(state: &AppState, task: &Task) -> Result<Plan, AppError> {
    if task.kind != TaskKind::Standard {
        return Err(AppError::Conflict(NOT_STANDARD.to_string()));
    }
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
    Ok(Plan { repo_path, worktree, task_branch })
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
async fn merge(state: &AppState, task: &Task, plan: &Plan) -> Result<Merged, AppError> {
    let target = task.target_branch.as_str();
    local_merge::ensure_can_merge(&plan.repo_path, target).await?;
    if state.git_service.has_changes(&plan.worktree).await? {
        let message = format!("feat: {}\n\nAutomated changes by Agent Board", task.title);
        state.git_service.commit_changes(&plan.worktree, &message).await?;
    }
    let branch = TaskBranch { source: &plan.worktree, branch: &plan.task_branch, title: &task.title };
    local_merge::merge_task_branch(&plan.repo_path, target, &branch).await
}

/// The task is `done`, and its worktree removed. Returns the answer.
async fn finish(state: &AppState, task: &Task, plan: &Plan, merged: Merged) -> Value {
    let task_id = task.id.clone();
    match state.db.call(move |conn| task_service::finish_local_merge(conn, &task_id)).await {
        Ok(true) => {}
        Ok(false) => warn!(id = %task.id, "Merged locally, but the task was no longer claimed"),
        Err(e) => warn!(id = %task.id, error = %e, "Merged locally, but the task could not be marked done"),
    }
    let warnings: Vec<String> = remove_worktree(state, &task.id, plan).await.into_iter().collect();
    state.sse_emitter.emit_status(&task.id, "done").await;
    state.data_emitter.emit_change("task", "updated", Some(&task.id));

    let (branch, target, repo) = (&plan.task_branch, &task.target_branch, plan.repo_path.display());
    let mut message = match merged.kind {
        MergeKind::FastForward => format!("Merged {branch} into {target} in {repo} (fast-forward)."),
        MergeKind::MergeCommit => format!("Merged {branch} into {target} in {repo} with a merge commit."),
        MergeKind::AlreadyMerged => format!("{target} in {repo} already had the task's changes. Nothing was merged."),
    };
    if let Some(checkout) = merged.checkout.as_ref().filter(|_| merged.kind != MergeKind::AlreadyMerged) {
        message.push_str(&format!(" The files in {} were updated.", checkout.display()));
    }
    json!({
        "status": "done",
        "merge": merged.kind,
        "commit": merged.commit,
        "task_branch": branch,
        "target_branch": target,
        "repo_path": plan.repo_path.display().to_string(),
        "checkout": merged.checkout.map(|path| path.display().to_string()),
        "message": message,
        "warnings": warnings,
    })
}

/// Removes the task's worktree, as a merged PR's is: all of it is in the
/// target branch now. Kept when it has changes again, which would be lost.
/// Returns why it was not removed.
async fn remove_worktree(state: &AppState, task_id: &str, plan: &Plan) -> Option<String> {
    if !matches!(state.git_service.has_changes(&plan.worktree).await, Ok(false)) {
        return Some(format!(
            "The task's worktree ({}) was kept: it has changes that are not in the merge.",
            plan.worktree.display()
        ));
    }
    match state.git_service.cleanup_worktree(task_id, true).await {
        Ok(()) => None,
        Err(e) => {
            warn!(id = %task_id, error = %e, "Could not remove the worktree after merging locally");
            Some(format!("The task's worktree ({}) could not be removed: {e}", plan.worktree.display()))
        }
    }
}

/// The merge did not happen: the task goes back where it was, with `reason`.
async fn give_back(state: &AppState, task: &Task, reason: &str) {
    let (task_id, status, error) = (task.id.clone(), task.status.clone(), reason.to_string());
    let given_back = state.db.call(move |conn| task_service::end_local_merge(conn, &task_id, status, &error)).await;
    if let Err(e) = given_back {
        warn!(id = %task.id, error = %e, "Could not put the task back in review after Merge locally failed");
    }
    state.sse_emitter.emit_status(&task.id, task.status.as_str()).await;
    state.data_emitter.emit_change("task", "updated", Some(&task.id));
}
