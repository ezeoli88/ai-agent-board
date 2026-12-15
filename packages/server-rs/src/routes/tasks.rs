//! Task management routes.
//!
//! Implements the full task CRUD plus lifecycle endpoints (execute, cancel,
//! approve, request-changes, etc.) mirroring the TypeScript server's
//! `routes/tasks.ts`.
//!
//! Several endpoints are stubs that return 202/501 because they depend on
//! subsystems not yet ported (Agent System = Phase 4, Git+PR = Phase 3).
//!
//! Spec chain cards (`spec_task`, `spec_pr`) follow their own rules here and
//! in the MCP tools alike, through [`guard_spec_task`]: their chain owns their
//! runs, the PR card's change requests come through `feedback`, and its PR is
//! created from the spec branch by [`create_spec_pr`]. Its conflicts with the
//! base branch are in [`spec_conflicts`].

use std::convert::Infallible;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse,
    },
    routing::{delete, get, patch, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::json;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;
use tracing::{error, info, warn};

use crate::agent::cli_prompts;
use crate::agent::{APIRunnerOptions, CLIRunnerOptions, AgentEntityContext};
use crate::services::agent_service::{PendingStart, RunnerOptions};
use crate::error::AppError;
use crate::models::task::{CreateTaskInput, Task, TaskKind, TaskStatus, UpdateTaskInput};
use crate::routes::spec_conflicts::{Mergeable, Resolved};
use crate::routes::{spec_chain, spec_conflicts};
use crate::services::git_service::GitService;
use crate::services::spec_chain_service::PrTip;
use crate::services::{
    checkout_git, editor_service, repo_service, spec_chain_service, spec_service, task_service,
};
use crate::utils::agent_validation;
use crate::utils::{truncate, SSEEvent, SSEEventType};
use crate::AppState;

// ============================================================================
// Query / body types
// ============================================================================

/// Query parameters for `GET /api/tasks`.
#[derive(Debug, Deserialize)]
struct ListTasksQuery {
    #[serde(default)]
    repository_id: Option<String>,
    #[serde(default)]
    repo_url: Option<String>,
    /// A spec's chain: its tasks in order, then its PR card. The other
    /// filters are then ignored.
    #[serde(default)]
    spec_id: Option<String>,
}

/// Body for `POST /:id/request-changes`.
#[derive(Debug, Deserialize)]
struct RequestChangesBody {
    #[serde(default)]
    feedback: Option<String>,
}

/// Body for `POST /:id/feedback`.
#[derive(Debug, Deserialize)]
struct FeedbackBody {
    #[serde(default)]
    message: Option<String>,
}

// ============================================================================
// Router
// ============================================================================

/// Builds the tasks sub-router.
///
/// All paths are relative; the caller nests this under `/api/tasks`.
pub fn router() -> Router<AppState> {
    Router::new()
        // CRUD
        .route("/", post(create_task))
        .route("/", get(list_tasks))
        .route("/{id}", get(get_task))
        .route("/{id}", patch(update_task))
        .route("/{id}", delete(delete_task))
        // Lifecycle (stubs where noted)
        .route("/{id}/execute", post(execute_task))
        .route("/{id}/feedback", post(send_feedback))
        .route("/{id}/verify", post(verify_spec_pr))
        .route("/{id}/cancel", post(cancel_task))
        .route("/{id}/approve", post(approve_task))
        .route("/{id}/request-changes", post(request_changes))
        .route("/{id}/approve-plan", post(approve_plan_stub))
        .route("/{id}/logs", get(task_logs_stream))
        .route("/{id}/changes", get(get_changes))
        .route("/{id}/pr-merged", post(pr_merged))
        .route("/{id}/pr-closed", post(pr_closed))
        .route("/{id}/mark-done", post(mark_done))
        .route("/{id}/start", post(start_task))
        .route("/{id}/extend", post(extend_stub))
        .route("/{id}/cleanup-worktree", post(cleanup_worktree_stub))
        .route("/{id}/open-editor", post(open_editor))
        .route("/{id}/resolve-conflicts", post(resolve_conflicts))
        .route("/{id}/start-merge", post(spec_conflicts::start_merge))
        .route("/{id}/back-to-review", post(spec_conflicts::back_to_review))
        .route("/{id}/pr-comments", get(pr_comments_stub))
        // Deprecated (spec endpoints removed in favour of two-agent workflow)
        .route("/{id}/generate-spec", post(deprecated_gone))
        .route("/{id}/regenerate-spec", post(deprecated_gone))
        .route("/{id}/spec", patch(deprecated_gone))
        .route("/{id}/approve-spec", post(deprecated_gone))
}

// ============================================================================
// Spec chain cards
// ============================================================================

const CHAIN_OWNED: &str = "This task belongs to a spec chain. Use Retry on the spec.";
const SPEC_MANAGED: &str = "Spec tasks are managed by their spec.";
const REMOVED_WITH_SPEC: &str = "Spec tasks are removed with their spec.";
const RETRY_ON_SPEC: &str = "Use Retry on the spec.";
const CHANGES_IN_CHAT: &str = "Send the change request in the chat before creating the PR.";
const CANT_TAKE_MESSAGES: &str =
    "The agent can't take messages while it works. Wait for it to finish, or cancel it and then send your message.";
/// [`CANT_TAKE_MESSAGES`] for a spec task, which takes no message once its agent
/// ends either.
const TASK_TAKES_NO_MESSAGE: &str =
    "The agent can't take messages while it works. Once the spec's tasks are done, ask for changes on its PR card.";
const NO_RUN_TO_CANCEL: &str = "No agent is running for this task.";
const NO_CHECKS: &str = "Only the PR card of a spec has checks to run.";
const NOT_STARTED: &str = "This task has not started yet, so it has no code to open.";
const NO_OWN_CONFLICTS: &str =
    "A spec's tasks have no conflicts of their own. They are resolved on the spec's PR card.";
const RESOLVE_FIRST: &str =
    "The PR has conflicts with its base branch. Resolve them on the PR card, or click Back to review there first.";

/// Why Create PR fails when the checkout has no `origin` remote.
const NO_ORIGIN: &str = "The checkout has no origin remote to push the spec branch to.";

/// A task action that spec chain cards (`spec_task`, `spec_pr`) restrict.
/// Each HTTP route and its MCP tool check it with [`guard_spec_task`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TaskAction {
    /// Edit the task (PATCH; MCP `update_task`).
    Update,
    /// Run the task's agent outside its chain: execute, start, approve-plan
    /// and extend (MCP `execute_task`, `start_task`, `approve_spec`,
    /// `extend_task_timeout`).
    Run,
    /// Delete the task. `orphaned`: it no longer belongs to an existing spec.
    Delete { orphaned: bool },
    /// resolve-conflicts, start-merge and back-to-review.
    ResolveConflicts,
    /// open-editor.
    OpenEditor,
    /// request-changes (MCP `request_changes`).
    RequestChanges,
    /// feedback (MCP `send_feedback`), with the task's agent running or not.
    Feedback { running: bool },
    /// cancel (MCP `cancel_task`), with the task's agent running or not.
    Cancel { running: bool },
    /// verify: run the PR card's checks again.
    Verify,
    /// approve: create the PR (MCP `approve_changes`).
    Approve,
    /// pr-merged and pr-closed (MCP `mark_pr_merged`, `mark_pr_closed`).
    PrOutcome,
    /// mark-done: finish the PR card without a PR.
    MarkDone,
}

/// The rules spec chain cards follow in the task routes and MCP tools. A
/// standard task passes every action. A spec task or PR card is refused (409):
/// - any edit ([`SPEC_MANAGED`]): its spec manages it;
/// - running its agent outside the chain ([`CHAIN_OWNED`]): the chain runs it,
///   Retry on the spec runs it again;
/// - delete while it belongs to an existing spec ([`REMOVED_WITH_SPEC`]);
/// - cancel with no agent running ([`NO_RUN_TO_CANCEL`]);
/// - opening its code before it started ([`NOT_STARTED`]).
///
/// A running agent takes feedback ([`agent_takes_feedback`]) and cancel as a
/// standard task's does. With
/// no agent running, a spec task takes no feedback ([`RETRY_ON_SPEC`]) and no
/// review action ([`CHAIN_OWNED`], and [`NO_CHECKS`] for verify); the PR card
/// takes feedback (its change request), verify and approve only while it awaits
/// review, and request-changes never ([`CHANGES_IN_CHAT`]). Conflicts are resolved only on a PR card that has them
/// (`merge_conflicts`). Its PR outcome is checked by
/// `spec_chain_service::record_pr_outcome`, and mark-done by
/// `spec_chain_service::mark_card_done`.
pub(crate) fn guard_spec_task(task: &Task, action: TaskAction) -> Result<(), AppError> {
    use TaskAction as A;
    let refuse = |message: &str| Err(AppError::Conflict(message.to_string()));
    match (task.kind, action) {
        (TaskKind::Standard, _) => Ok(()),
        (_, A::Update) => refuse(SPEC_MANAGED),
        (_, A::Run) => refuse(CHAIN_OWNED),
        (_, A::OpenEditor) if task.status == TaskStatus::Draft => refuse(NOT_STARTED),
        (_, A::OpenEditor) => Ok(()),
        (TaskKind::SpecTask, A::ResolveConflicts) => refuse(NO_OWN_CONFLICTS),
        (TaskKind::SpecPr, A::ResolveConflicts) if task.status != TaskStatus::MergeConflicts => {
            Err(spec_chain_service::no_conflicts(task))
        }
        (TaskKind::SpecPr, A::ResolveConflicts) => Ok(()),
        (_, A::Delete { orphaned: true }) => Ok(()),
        (_, A::Delete { orphaned: false }) => refuse(REMOVED_WITH_SPEC),
        (_, A::Feedback { running: true } | A::Cancel { running: true }) => Ok(()),
        (_, A::Cancel { running: false }) => refuse(NO_RUN_TO_CANCEL),
        (TaskKind::SpecTask, A::Feedback { running: false }) => refuse(RETRY_ON_SPEC),
        (TaskKind::SpecTask, A::Verify) => refuse(NO_CHECKS),
        (TaskKind::SpecTask, A::RequestChanges | A::Approve | A::PrOutcome | A::MarkDone) => refuse(CHAIN_OWNED),
        (TaskKind::SpecPr, A::RequestChanges) => refuse(CHANGES_IN_CHAT),
        (TaskKind::SpecPr, A::Feedback { running: false } | A::Verify | A::Approve)
            if task.status == TaskStatus::MergeConflicts =>
        {
            refuse(RESOLVE_FIRST)
        }
        (TaskKind::SpecPr, A::Feedback { running: false } | A::Verify | A::Approve)
            if task.status != TaskStatus::AwaitingReview =>
        {
            Err(spec_chain_service::not_awaiting_review(task))
        }
        (TaskKind::SpecPr, A::Feedback { running: false } | A::Verify | A::Approve | A::PrOutcome | A::MarkDone) => {
            Ok(())
        }
    }
}

/// [`guard_spec_task`] for a delete: a spec chain card is orphaned when it has
/// no spec, or its spec is gone.
pub(crate) async fn guard_delete(state: &AppState, task: &Task) -> Result<(), AppError> {
    let orphaned = match (task.kind, task.spec_id.clone()) {
        (TaskKind::Standard, _) | (_, None) => true,
        (_, Some(spec_id)) => match state
            .db
            .call(move |conn| spec_service::get_spec_by_id(conn, &spec_id))
            .await
        {
            Ok(_) => false,
            Err(AppError::NotFound(_)) => true,
            Err(e) => return Err(e),
        },
    };
    guard_spec_task(task, TaskAction::Delete { orphaned })
}

/// The changes of a spec chain card: only what its runs stored (between
/// commits), else none. Never the working tree: the checkout is the user's,
/// and their own edits must not show as the agent's work.
pub(crate) fn spec_changes(task: &Task) -> serde_json::Value {
    task.changes_data
        .as_deref()
        .and_then(|stored| serde_json::from_str::<serde_json::Value>(stored).ok())
        .filter(|changes| changes.get("files").is_some_and(|files| files.is_array()))
        .unwrap_or_else(|| json!({ "files": [], "diff": "" }))
}

/// The user's chat message as the task's log stores it. It is stored, not
/// broadcast: the dashboard shows its own message optimistically.
pub(crate) fn user_chat_event(message: &str) -> SSEEvent {
    SSEEvent {
        event_type: SSEEventType::ChatMessage,
        data: json!({
            "id": uuid::Uuid::new_v4().to_string(),
            "role": "user",
            "content": message,
            "timestamp": chrono::Utc::now().to_rfc3339(),
        }),
    }
}

/// The answer to a change request on the PR card.
pub(crate) fn changes_requested_body() -> serde_json::Value {
    json!({
        "status": "agent_resumed",
        "message": "Agent started on your change request",
    })
}

/// Cancel on a spec chain card while its agent runs: stops its chain, as Stop
/// agent on the spec does ([`spec_chain::request_stop`]), and goes on even if this
/// request is dropped. The run's completion records the outcome (a spec task
/// `canceled`, which stops its chain; the PR card back in review), so no status is
/// written here.
///
/// The card's own agent is always told: it may have outlived its chain, when a
/// late notification of an earlier run failed the task.
pub(crate) async fn cancel_chain_run(state: &AppState, task: &Task) -> Result<serde_json::Value, AppError> {
    let running = state.agent_service.is_running(&task.id).await;
    guard_spec_task(task, TaskAction::Cancel { running })?;
    let (state, id, spec_id) = (state.clone(), task.id.clone(), task.spec_id.clone());
    detached("Stopping the agent", async move {
        let no_run = || AppError::Conflict(NO_RUN_TO_CANCEL.to_string());
        let stopped = match &spec_id {
            Some(spec_id) => spec_chain::request_stop(&state, spec_id).await,
            None => Err(no_run()),
        };
        let told = state.agent_service.cancel_agent(&id).await.is_ok();
        match stopped {
            Err(AppError::Conflict(_)) if told => Ok(()),
            Err(AppError::Conflict(_)) => Err(no_run()),
            other => other,
        }
    })
    .await?;
    Ok(json!({
        "status": "cancel_requested",
        "message": "The agent is stopping. The card updates when its run ends.",
    }))
}

/// pr-merged / pr-closed, for the routes and the MCP tools: the task is
/// `done` or `canceled`. The spec PR card also closes its spec (`ready` when
/// merged, else `cancelled`) in the same transaction
/// (`spec_chain_service::record_pr_outcome`).
pub(crate) async fn mark_pr_outcome(state: &AppState, id: &str, merged: bool) -> Result<serde_json::Value, AppError> {
    let task = load_task(state, id).await?;
    guard_spec_task(&task, TaskAction::PrOutcome)?;
    let status = if merged { TaskStatus::Done } else { TaskStatus::Canceled };
    let (task_id, kind) = (id.to_string(), task.kind);
    state
        .db
        .call(move |conn| match kind {
            TaskKind::SpecPr => spec_chain_service::record_pr_outcome(conn, &task_id, merged),
            _ => task_service::update_task(
                conn,
                &task_id,
                &UpdateTaskInput {
                    status: Some(status),
                    ..Default::default()
                },
            )
            .map(|_| ()),
        })
        .await?;

    state.data_emitter.emit_change("task", "updated", Some(id));
    if kind == TaskKind::SpecPr {
        if let Some(spec_id) = task.spec_id.as_deref() {
            state.data_emitter.emit_change("spec", "updated", Some(spec_id));
        }
    }
    Ok(if merged {
        json!({ "status": "done", "message": "PR marked as merged." })
    } else {
        json!({ "status": "canceled", "message": "PR marked as closed." })
    })
}

pub(crate) async fn load_task(state: &AppState, id: &str) -> Result<Task, AppError> {
    let id = id.to_string();
    state
        .db
        .call(move |conn| task_service::get_task_by_id(conn, &id))
        .await
}

// ============================================================================
// CRUD handlers
// ============================================================================

/// POST /api/tasks - Create a new task.
async fn create_task(
    State(state): State<AppState>,
    Json(input): Json<CreateTaskInput>,
) -> Result<impl IntoResponse, AppError> {
    info!(
        repository_id = %input.repository_id,
        user_input = %input.user_input,
        "POST /tasks"
    );

    agent_validation::task_agent_type(input.agent_type.as_deref())?;
    agent_validation::validate_agent_config(
        input.agent_model.as_deref(),
        input.agent_effort.as_deref(),
    )?;

    let service_input: task_service::CreateTaskServiceInput = input.into();

    let task = state
        .db
        .call(move |conn| task_service::create_task(conn, &service_input))
        .await?;

    state
        .data_emitter
        .emit_change("task", "created", Some(&task.id));

    Ok((StatusCode::CREATED, Json(task)))
}

/// GET /api/tasks - List all tasks, with optional filters (`spec_id`: one
/// spec's chain, in chain order).
async fn list_tasks(
    State(state): State<AppState>,
    Query(query): Query<ListTasksQuery>,
) -> Result<impl IntoResponse, AppError> {
    let ListTasksQuery { repository_id, repo_url, spec_id } = query;

    let tasks = state
        .db
        .call(move |conn| match spec_id.as_deref() {
            Some(spec_id) => task_service::list_spec_tasks(conn, spec_id),
            None => task_service::get_all_tasks(
                conn,
                repo_url.as_deref(),
                repository_id.as_deref(),
            ),
        })
        .await?;

    Ok(Json(tasks))
}

/// GET /api/tasks/:id - Get a single task by ID.
async fn get_task(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    let task = state
        .db
        .call(move |conn| task_service::get_task_by_id(conn, &id))
        .await?;

    Ok(Json(task))
}

/// PATCH /api/tasks/:id - Update task fields.
async fn update_task(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<UpdateTaskInput>,
) -> Result<impl IntoResponse, AppError> {
    info!(id = %id, "PATCH /tasks/:id");

    agent_validation::task_agent_type(input.agent_type.as_ref().and_then(|a| a.as_deref()))?;
    agent_validation::validate_agent_config(
        input.agent_model.as_ref().and_then(|m| m.as_deref()),
        input.agent_effort.as_ref().and_then(|e| e.as_deref()),
    )?;
    guard_spec_task(&load_task(&state, &id).await?, TaskAction::Update)?;

    let task_id = id.clone();
    let task = state
        .db
        .call(move |conn| task_service::update_task(conn, &task_id, &input))
        .await?;

    state
        .data_emitter
        .emit_change("task", "updated", Some(&id));

    Ok(Json(task))
}

/// DELETE /api/tasks/:id - Delete a task.
///
/// Also cancels any running agent and removes the task's own worktree.
/// It never touches the repository's local checkout: that directory is the
/// user's, and may hold uncommitted work that has nothing to do with the task.
/// A spec chain card is removed with its spec (409), unless it is orphaned;
/// then only its row goes: it never had a worktree, so no git command runs.
async fn delete_task(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    info!(id = %id, "DELETE /tasks/:id");

    // 1. Load task to get repository info for cleanup
    let task = load_task(&state, &id).await;
    if let Ok(task) = &task {
        guard_delete(&state, task).await?;
    }

    // 2. Cancel running agent if any
    if state.agent_service.is_running(&id).await {
        info!(id = %id, "Cancelling running agent before deleting task");
        let _ = state.agent_service.cancel_agent(&id).await;
    }

    // 3. Remove the task's worktree (fire-and-forget, don't block deletion).
    //    Tasks always run in their own worktree (see `setup_worktree`), so there
    //    is nothing of the task's to revert in the local checkout. Never run
    //    `checkout -- .` or `clean` there: it would destroy the user's own
    //    uncommitted work. Same behaviour as the MCP `delete_task` tool.
    if task.is_ok_and(|task| task.kind == TaskKind::Standard) {
        let git_service = Arc::clone(&state.git_service);
        let task_id = id.clone();
        tokio::spawn(async move {
            if let Ok(true) = git_service.worktree_exists(&task_id).await {
                let _ = git_service.cleanup_worktree(&task_id, true).await;
            }
        });
    }

    // 4. Delete from DB (unlinks the spec the task was created from, if any)
    let unlinked_specs = delete_task_row(&state, &id).await?;

    state
        .data_emitter
        .emit_change("task", "deleted", Some(&id));
    for spec_id in &unlinked_specs {
        state
            .data_emitter
            .emit_change("spec", "updated", Some(spec_id));
    }

    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Deletes the task's row, for the route and the MCP tool, and stops its agent
/// if it was being prepared or started meanwhile. Returns the IDs of the specs
/// that lost their link to the task.
pub(crate) async fn delete_task_row(state: &AppState, id: &str) -> Result<Vec<String>, AppError> {
    let (agents, task_id) = (Arc::clone(&state.agent_service), id.to_string());
    let unlinked_specs = state
        .db
        .call(move |conn| {
            let unlinked_specs = task_service::delete_task(conn, &task_id)?;
            agents.cancel_start(&task_id);
            Ok(unlinked_specs)
        })
        .await?;
    let _ = state.agent_service.cancel_agent(id).await;
    Ok(unlinked_specs)
}

// ============================================================================
// Lifecycle handlers
// ============================================================================

/// POST /api/tasks/:id/execute - Start the agent for a task.
///
/// Accepts tasks with status: backlog, approved, failed, changes_requested.
async fn execute_task(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    info!(id = %id, "POST /tasks/:id/execute");

    let task = load_task(&state, &id).await?;
    guard_spec_task(&task, TaskAction::Run)?;

    // Validate status
    let valid_statuses = [
        TaskStatus::Backlog,
        TaskStatus::Approved,
        TaskStatus::Failed,
        TaskStatus::ChangesRequested,
    ];
    if !valid_statuses.contains(&task.status) {
        return Err(AppError::Validation(format!(
            "Cannot execute task with status: {}. Valid statuses: backlog, approved, failed, changes_requested",
            task.status
        )));
    }

    let is_resume = task.status == TaskStatus::ChangesRequested;

    // Update status to 'planning' SYNCHRONOUSLY before responding.
    // This ensures:
    // 1. The frontend receives the updated status and can show logs (SSE connects on planning)
    // 2. The Retry/Execute button is disabled immediately
    launch_agent(&state, &task, UpdateTaskInput::default(), None).await?;

    state
        .data_emitter
        .emit_change("task", "updated", Some(&id));

    Ok(Json(json!({
        "status": "started",
        "task_status": "planning",
        "message": if is_resume { "Agent resumed to address requested changes" } else { "Agent execution started" },
        "resume_mode": is_resume,
    })))
}

/// POST /api/tasks/:id/feedback - Send feedback to the agent during execution.
///
/// If the agent is running, sends the message directly to it (not to one the user
/// canceled), or answers 409 and stores nothing when it can't take messages while
/// it works: see [`agent_takes_feedback`].
/// If the agent is NOT running, resumes the agent with the message as context
/// (matching the TypeScript server behavior). For a spec chain card with no
/// agent running: the PR card awaiting review takes it as a change request
/// (`spec_chain::request_pr_changes`); a spec task refuses it (Retry on the
/// spec runs it again).
async fn send_feedback(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<FeedbackBody>,
) -> Result<impl IntoResponse, AppError> {
    info!(id = %id, "POST /tasks/:id/feedback");

    let message = body
        .message
        .filter(|m| !m.is_empty())
        .ok_or_else(|| AppError::Validation("Message is required".to_string()))?;

    // Build the user chat event for history storage.
    // We use store_event (not emit) because the frontend already shows user messages
    // optimistically. Broadcasting would cause duplicates in the chat UI.
    let chat_event = user_chat_event(&message);

    // If agent is running, send feedback directly
    if agent_takes_feedback(&state, &id).await? {
        state.agent_service.send_feedback(&id, &message).await?;

        // Store user message in history for replay (don't broadcast)
        state.sse_emitter.store_event(&id, chat_event).await;

        state
            .data_emitter
            .emit_change("task", "updated", Some(&id));

        return Ok(Json(json!({ "status": "feedback_sent" })));
    }

    // Agent is NOT running — resume the agent with the user's message
    let task = load_task(&state, &id).await?;
    guard_spec_task(&task, TaskAction::Feedback { running: false })?;
    if task.kind == TaskKind::SpecPr {
        spec_chain::request_pr_changes(&state, &task, &message).await?;
        return Ok(Json(changes_requested_body()));
    }

    // Don't allow resume for terminal/draft statuses
    let terminal = [TaskStatus::Done, TaskStatus::Failed, TaskStatus::Draft];
    if terminal.contains(&task.status) {
        return Err(AppError::Validation(format!(
            "Task is in {} status. Cannot resume the agent.",
            task.status
        )));
    }

    // Store user message in history for replay (don't broadcast)
    state.sse_emitter.store_event(&id, chat_event).await;

    // Start agent asynchronously with the user's message as resume context
    launch_agent(&state, &task, UpdateTaskInput::default(), Some(message)).await?;

    state
        .data_emitter
        .emit_change("task", "updated", Some(&id));

    Ok(Json(json!({
        "status": "agent_resumed",
        "message": "Agent resumed with your message"
    })))
}

/// Whether a message for task `id` goes to the agent that runs; 409 when that
/// agent can't take messages while it works. The agent of a standard task the user
/// canceled does not take it: it is tracked until its run is over, and the message
/// starts the next one.
pub(crate) async fn agent_takes_feedback(state: &AppState, id: &str) -> Result<bool, AppError> {
    let agents = &state.agent_service;
    if !agents.is_running(id).await {
        return Ok(false);
    }
    let kind = load_task(state, id).await?.kind;
    if kind == TaskKind::Standard && agents.cancel_requested(id).await {
        return Ok(false);
    }
    if agents.refuses_messages(id).await {
        let refusal = if kind == TaskKind::SpecTask { TASK_TAKES_NO_MESSAGE } else { CANT_TAKE_MESSAGES };
        return Err(AppError::Conflict(refusal.to_string()));
    }
    Ok(agents.is_running(id).await)
}

/// POST /api/tasks/:id/verify - Runs the checks of a spec's PR card again, on
/// the spec branch as it is now ([`spec_chain::run_checks_again`]). 409 for any
/// other task, and for a card that does not await review.
async fn verify_spec_pr(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, AppError> {
    info!(id = %id, "POST /tasks/:id/verify");

    let task = load_task(&state, &id).await?;
    guard_spec_task(&task, TaskAction::Verify)?;
    if task.kind != TaskKind::SpecPr {
        return Err(AppError::Conflict(NO_CHECKS.to_string()));
    }
    spec_chain::run_checks_again(&state, &task).await?;
    Ok(Json(json!({
        "status": "verification_started",
        "message": "Agent started on the checks",
    })))
}

/// POST /api/tasks/:id/cancel - Cancel task execution.
///
/// Updates the task status to `canceled` and emits SSE error + data-change events.
/// A spec chain card only has its running agent stopped ([`cancel_chain_run`]).
async fn cancel_task(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    info!(id = %id, "POST /tasks/:id/cancel");

    let task = load_task(&state, &id).await?;
    if task.kind != TaskKind::Standard {
        return Ok(Json(cancel_chain_run(&state, &task).await?));
    }

    Ok(Json(cancel_standard_task(&state, &id).await?))
}

/// Cancel on a standard task, for the route and the MCP tool: the task is
/// `canceled` at once, and its agent stops, whether it runs or is still being
/// prepared. Its run's completion then records nothing. It goes on even if this
/// request is dropped.
///
/// The start is canceled in the database call that writes the status, so the
/// user's next message starts the agent again ([`PendingStart`]).
pub(crate) async fn cancel_standard_task(state: &AppState, id: &str) -> Result<serde_json::Value, AppError> {
    let (state, id) = (state.clone(), id.to_string());
    detached("Canceling the task", async move {
        let (agents, task_id) = (Arc::clone(&state.agent_service), id.clone());
        let update = UpdateTaskInput {
            status: Some(TaskStatus::Canceled),
            error: Some(Some("Task canceled by user".to_string())),
            ..Default::default()
        };
        state
            .db
            .call(move |conn| {
                task_service::update_task(conn, &task_id, &update)?;
                agents.cancel_start(&task_id);
                Ok(())
            })
            .await?;

        // Cancel the running agent if any
        let _ = state.agent_service.cancel_agent(&id).await;

        // Emit SSE events
        state.sse_emitter.emit_error(&id, "Task canceled by user").await;
        state.sse_emitter.emit_status(&id, "canceled").await;

        // Emit data-change
        state
            .data_emitter
            .emit_change("task", "updated", Some(&id));
        Ok(())
    })
    .await?;
    Ok(json!({ "status": "canceled" }))
}

/// POST /api/tasks/:id/approve - Approve changes and create PR.
async fn approve_task(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    info!(id = %id, "POST /tasks/:id/approve");

    // 1. Load task & validate status
    let task = load_task(&state, &id).await?;
    guard_spec_task(&task, TaskAction::Approve)?;
    if task.kind == TaskKind::SpecPr {
        return create_spec_pr(&state, task).await;
    }

    if task.status != TaskStatus::AwaitingReview && task.status != TaskStatus::Review {
        return Err(AppError::Validation(format!(
            "Cannot approve task with status: {}. Expected: awaiting_review or review",
            task.status.as_str()
        )));
    }

    // 2. Set status to approved
    let task_id = id.clone();
    state
        .db
        .call(move |conn| {
            task_service::update_task(
                conn,
                &task_id,
                &UpdateTaskInput {
                    status: Some(TaskStatus::Approved),
                    ..Default::default()
                },
            )
        })
        .await?;
    state.sse_emitter.emit_status(&id, "approved").await;

    push_and_create_pr(state, id, task).await
}

/// Shared logic for push + PR creation, used by both `approve_task` and `resolve_conflicts`.
///
/// Resolves the workspace path, commits uncommitted changes, fetches & merges the target branch,
/// pushes, and creates a PR/MR. On failure, reverts the task to `awaiting_review`.
pub async fn push_and_create_pr(
    state: AppState,
    id: String,
    task: crate::models::task::Task,
) -> Result<Json<serde_json::Value>, AppError> {
    let pr_already_exists = task.pr_url.is_some();

    // 1. Resolve workspace path
    let workspace_path = if let Some(wt) = state.git_service.get_worktree_path(&id).await {
        wt
    } else if let Some(ref repo_id) = task.repository_id {
        let repo_id = repo_id.clone();
        let repo = state
            .db
            .call(move |conn| repo_service::get_repository_by_id(conn, &repo_id))
            .await?;
        match repo {
            Some(r) => repo_service::get_repo_local_path(&r).ok_or_else(|| {
                AppError::Validation(format!(
                    "Repository path not found for repo: {}",
                    r.url
                ))
            })?,
            None => {
                revert_to_awaiting_review(&state, &id, "Repository not found").await;
                return Err(AppError::NotFound("Repository not found".to_string()));
            }
        }
    } else {
        revert_to_awaiting_review(&state, &id, "No workspace found for task").await;
        return Err(AppError::Validation(
            "No workspace found for task".to_string(),
        ));
    };

    // If PR already exists but workspace might have been cleaned up
    if pr_already_exists && !workspace_path.exists() {
        let task_id = id.clone();
        let pr_url = task.pr_url.clone().unwrap_or_default();
        state
            .db
            .call(move |conn| {
                task_service::update_task(
                    conn,
                    &task_id,
                    &UpdateTaskInput {
                        status: Some(TaskStatus::PrCreated),
                        error: Some(None),
                        ..Default::default()
                    },
                )
            })
            .await?;
        state
            .sse_emitter
            .emit_complete(&id, Some(&pr_url), Some("PR already exists"))
            .await;
        state.sse_emitter.emit_status(&id, "pr_created").await;
        state
            .data_emitter
            .emit_change("task", "updated", Some(&id));
        return Ok(Json(json!({ "status": "approved", "pr_url": pr_url })));
    }

    // 2. Prepare remote for PR (handles local file:// repos)
    if let Err(e) = state
        .git_service
        .prepare_worktree_remote_for_pr(&workspace_path, &task.repo_url)
        .await
    {
        revert_to_awaiting_review(&state, &id, &e.to_string()).await;
        return Err(e);
    }

    let target_branch = if task.target_branch.is_empty() {
        "main".to_string()
    } else {
        task.target_branch.clone()
    };

    // 3. Commit any uncommitted changes before merge
    let has_changes = state
        .git_service
        .has_changes(&workspace_path)
        .await
        .unwrap_or(false);
    if has_changes {
        let commit_msg = format!("feat: {}\n\nAutomated changes by Agent Board", task.title);
        state
            .sse_emitter
            .emit_log(&id, "info", "Committing uncommitted changes...", None)
            .await;
        if let Err(e) = state
            .git_service
            .commit_changes(&workspace_path, &commit_msg)
            .await
        {
            let err_msg = format!("Failed to commit changes: {e}");
            revert_to_awaiting_review(&state, &id, &err_msg).await;
            return Err(AppError::Internal(anyhow::anyhow!(err_msg)));
        }
    }

    // 4. Fetch & merge target branch
    state
        .sse_emitter
        .emit_log(&id, "info", &format!("Fetching latest changes from {target_branch}..."), None)
        .await;

    if let Err(e) = state
        .git_service
        .fetch_in_worktree(&workspace_path, &target_branch)
        .await
    {
        warn!(id = %id, error = %e, "Fetch failed, continuing without update");
        state
            .sse_emitter
            .emit_log(&id, "warn", &format!("Could not fetch {target_branch}: {e}"), None)
            .await;
    }

    // Merge
    let merge_ref = format!("origin/{target_branch}");
    let merge_result = GitService::exec_git(
        &["merge", &merge_ref, "--no-edit"],
        &workspace_path,
        None,
    )
    .await;

    if let Ok(ref r) = merge_result {
        if r.exit_code != 0 {
            // Check for merge conflicts
            let conflict_files = state
                .git_service
                .get_conflicting_files(&workspace_path)
                .await
                .unwrap_or_default();

            if !conflict_files.is_empty() {
                let conflict_json = serde_json::to_string(&conflict_files).unwrap_or_default();
                let error_msg = format!(
                    "Merge conflicts with {} in {} file(s)",
                    target_branch,
                    conflict_files.len()
                );

                let task_id = id.clone();
                state
                    .db
                    .call(move |conn| {
                        task_service::update_task(
                            conn,
                            &task_id,
                            &UpdateTaskInput {
                                status: Some(TaskStatus::MergeConflicts),
                                error: Some(Some(error_msg.clone())),
                                conflict_files: Some(Some(conflict_json)),
                                ..Default::default()
                            },
                        )
                    })
                    .await?;
                state
                    .sse_emitter
                    .emit_status(&id, "merge_conflicts")
                    .await;
                state
                    .sse_emitter
                    .emit_error(
                        &id,
                        &format!(
                            "Conflictos de merge detectados en {} archivo(s). Abrí VS Code para resolverlos.",
                            conflict_files.len()
                        ),
                    )
                    .await;
                state
                    .data_emitter
                    .emit_change("task", "updated", Some(&id));
                return Ok(Json(json!({
                    "status": "merge_conflicts",
                    "conflict_files": conflict_files,
                })));
            }

            // Not a conflict, revert
            let err_msg = format!("Merge failed: {}", r.stderr);
            revert_to_awaiting_review(&state, &id, &err_msg).await;
            return Err(AppError::Internal(anyhow::anyhow!(err_msg)));
        }
    }

    // 5. Get branch name
    let branch_name = match state
        .git_service
        .get_current_branch(&workspace_path)
        .await
    {
        Ok(b) => b,
        Err(e) => {
            let err_msg = format!("Failed to get branch name: {e}");
            revert_to_awaiting_review(&state, &id, &err_msg).await;
            return Err(AppError::Internal(anyhow::anyhow!(err_msg)));
        }
    };

    state
        .sse_emitter
        .emit_log(&id, "info", &format!("Pushing branch: {branch_name}"), None)
        .await;

    // 6. Push
    if let Err(e) = state
        .git_service
        .push_branch(&workspace_path, &branch_name)
        .await
    {
        let err_msg = format!("Failed to push branch: {e}");
        revert_to_awaiting_review(&state, &id, &err_msg).await;
        return Err(AppError::Internal(anyhow::anyhow!(err_msg)));
    }

    state
        .sse_emitter
        .emit_log(&id, "info", "Branch pushed successfully", None)
        .await;

    // If PR already existed, just update status
    if pr_already_exists {
        let pr_url = task.pr_url.clone().unwrap_or_default();
        let task_id = id.clone();
        state
            .db
            .call(move |conn| {
                task_service::update_task(
                    conn,
                    &task_id,
                    &UpdateTaskInput {
                        status: Some(TaskStatus::PrCreated),
                        error: Some(None),
                        ..Default::default()
                    },
                )
            })
            .await?;
        state
            .sse_emitter
            .emit_complete(&id, Some(&pr_url), Some("Changes pushed to existing PR"))
            .await;
        state.sse_emitter.emit_status(&id, "pr_created").await;
        state
            .data_emitter
            .emit_change("task", "updated", Some(&id));
        return Ok(Json(json!({ "status": "approved", "pr_url": pr_url })));
    }

    // 7. Get remote URL for PR creation
    let raw_remote_url = state
        .git_service
        .get_remote_url(&workspace_path)
        .await
        .unwrap_or_else(|| task.repo_url.clone());
    let pr_repo_url =
        crate::services::gitlab_service::strip_credentials_from_url(&raw_remote_url);

    // 8. Build PR body
    let changed_files = state
        .git_service
        .get_changed_files(&workspace_path, &target_branch)
        .await
        .unwrap_or_default();
    let files_description: String = changed_files
        .iter()
        .map(|f| format!("- {} ({:?}: +{}/-{})", f.path, f.status, f.additions, f.deletions))
        .collect::<Vec<_>>()
        .join("\n");

    let pr_body = format!(
        "## Summary\n\n\
         This PR was automatically generated by Agent Board.\n\n\
         **Task:** {}\n\n\
         **Description:** {}\n\n\
         ## Changes\n\n\
         {}\n\n\
         ---\n\
         *Generated by Agent Board*\n",
        task.title,
        task.description,
        if files_description.is_empty() {
            "No file changes detected.".to_string()
        } else {
            files_description
        }
    );

    // 9. Create PR/MR based on provider
    let pr_result: Result<(String, i64), AppError> = async {
        let target = pr_target(&state, &pr_repo_url).await?;
        open_pr(&state, &id, &target, &branch_name, &target_branch, &task.title, &pr_body).await
    }
    .await;

    match pr_result {
        Ok((pr_url, pr_number)) => {
            let task_id = id.clone();
            let pr_url_clone = pr_url.clone();
            state
                .db
                .call(move |conn| {
                    task_service::update_task(
                        conn,
                        &task_id,
                        &UpdateTaskInput {
                            status: Some(TaskStatus::PrCreated),
                            pr_url: Some(Some(pr_url_clone)),
                            ..Default::default()
                        },
                    )
                })
                .await?;

            state
                .sse_emitter
                .emit_log(&id, "info", &format!("PR created: {pr_url}"), None)
                .await;
            state
                .sse_emitter
                .emit_complete(
                    &id,
                    Some(&pr_url),
                    Some(&format!("PR #{pr_number} created. Worktree preserved.")),
                )
                .await;
            state.sse_emitter.emit_status(&id, "pr_created").await;
            state
                .data_emitter
                .emit_change("task", "updated", Some(&id));

            Ok(Json(json!({ "status": "approved", "pr_url": pr_url })))
        }
        Err(e) => {
            let err_msg = format!("Failed to create PR: {e}");
            revert_to_awaiting_review(&state, &id, &err_msg).await;
            Err(AppError::Internal(anyhow::anyhow!(err_msg)))
        }
    }
}

/// Where a PR is created, read from the repository's remote URL.
#[derive(Debug, PartialEq, Eq)]
enum PrProvider {
    /// A GitLab merge request on this (credential-free) repository URL.
    GitLab { url: String },
    /// A GitHub pull request on `owner/repo`.
    GitHub { owner: String, repo: String },
}

/// The provider of a credential-free `repo_url`: GitLab when it names
/// gitlab.com, else GitHub. Either way the owner and repository must parse
/// from it, with the errors PR creation has always given.
fn pr_provider(repo_url: &str) -> Result<PrProvider, AppError> {
    if crate::services::gitlab_service::is_gitlab_url(repo_url) {
        crate::services::gitlab_service::parse_gitlab_url(repo_url)?;
        return Ok(PrProvider::GitLab { url: repo_url.to_string() });
    }
    let (owner, repo) = crate::services::github_service::parse_github_url(repo_url).ok_or_else(|| {
        AppError::Validation(format!("Cannot parse GitHub owner/repo from URL: {repo_url}"))
    })?;
    Ok(PrProvider::GitHub { owner, repo })
}

/// A provider and its token (Settings > Connections): everything a PR needs
/// besides its content. Never logged: it holds the token.
struct PrTarget {
    provider: PrProvider,
    token: String,
}

/// Parses the provider of `repo_url` and reads its token. Fails, before
/// anything is pushed, when either is missing.
async fn pr_target(state: &AppState, repo_url: &str) -> Result<PrTarget, AppError> {
    let provider = pr_provider(repo_url)?;
    let token = match provider {
        PrProvider::GitLab { .. } => state
            .db
            .call(|conn| crate::services::secrets_service::get_gitlab_credentials(conn))
            .await
            .map_err(|e| AppError::Internal(anyhow::anyhow!(
                "Failed to read GitLab token (you may need to re-save it in Settings > Connections): {e}"
            )))?
            .ok_or_else(|| AppError::Validation(
                "GitLab token not configured. Set it in Settings > Connections.".to_string(),
            ))?,
        PrProvider::GitHub { .. } => state
            .db
            .call(|conn| crate::services::secrets_service::get_github_credentials(conn))
            .await
            .map_err(|e| AppError::Internal(anyhow::anyhow!(
                "Failed to read GitHub token (you may need to re-save it in Settings > Connections): {e}"
            )))?
            .ok_or_else(|| AppError::Validation(
                "GitHub token not configured. Set it in Settings > Connections.".to_string(),
            ))?,
    };
    Ok(PrTarget { provider, token })
}

/// Opens the PR (GitHub) or MR (GitLab) from `head` into `base`, logged on
/// `task_id`'s stream. Returns its url and number. Both PR paths (a task's
/// worktree and a spec's branch) create it here. Test builds never reach a
/// provider: there the PR is always created.
async fn open_pr(
    state: &AppState,
    task_id: &str,
    target: &PrTarget,
    head: &str,
    base: &str,
    title: &str,
    body: &str,
) -> Result<(String, i64), AppError> {
    if cfg!(test) {
        return Ok((format!("https://example.invalid/{base}...{head}"), 7));
    }
    match &target.provider {
        PrProvider::GitLab { url } => {
            state
                .sse_emitter
                .emit_log(task_id, "info", "Creating GitLab Merge Request", None)
                .await;
            let mr = crate::services::gitlab_service::create_merge_request(
                &target.token, url, head, base, title, body,
            )
            .await?;
            Ok((mr.url, mr.number))
        }
        PrProvider::GitHub { owner, repo } => {
            state
                .sse_emitter
                .emit_log(task_id, "info", "Creating GitHub Pull Request", None)
                .await;
            let pr = crate::services::github_service::create_pull_request(
                &target.token, owner, repo, head, base, title, body,
            )
            .await?;
            Ok((pr.html_url, pr.number))
        }
    }
}

/// How long a spec's PR waits for its provider: the HTTP clients have no time
/// limit of their own, and the card is held until the request ends.
const PR_PROVIDER_TIMEOUT: Duration = Duration::from_secs(60);

/// The result of `opening` a PR, or an error once `limit` has passed. The
/// provider may still have created the PR by then.
async fn answered_within<T>(
    limit: Duration,
    opening: impl std::future::Future<Output = Result<T, AppError>>,
) -> Result<T, AppError> {
    tokio::time::timeout(limit, opening).await.unwrap_or_else(|_| {
        Err(AppError::Internal(anyhow::anyhow!(
            "The PR provider did not answer within {} seconds. Check whether the PR was created before trying again.",
            PR_PROVIDER_TIMEOUT.as_secs()
        )))
    })
}

/// Approve on the spec PR card (awaiting review, see [`guard_spec_task`]):
/// pushes the spec branch by name and opens its PR into the spec's base
/// branch. The checkout is never merged into, committed to or reconfigured.
///
/// Refuses once (409) when the server stopped right after committing the
/// card's last change request: that commit is only now recorded on the card
/// ([`spec_chain::recover_pr_commit`]), and creating the PR would publish
/// changes the user has not seen.
///
/// Refuses, changing nothing, when [`spec_chain::ensure_pr_checkout`] does
/// (`CHAIN_RUNNING`, no checkout, `WRONG_BRANCH` / `HEAD_MOVED` /
/// `MERGE_IN_PROGRESS` / `DIRTY_TREE`) or the card can't be claimed (409). Then
/// the card is `approved`, with the commits the user made on the spec branch
/// recorded, and, in order: `origin` must be a GitHub or GitLab repository
/// whose token is set; the base branch must not conflict; the branch is pushed;
/// the PR is opened ([`push_and_open_spec_pr`]). Neither git's network commands
/// (`checkout_git::fetch_branch`, `push_branch`) nor the provider
/// ([`PR_PROVIDER_TIMEOUT`]) can hold the card forever.
/// - Success: the card is `pr_created` with the PR's url and number, answered
///   as `{status: "approved", pr_url}`, with `warnings` when there is something
///   the user should know ([`spec_conflicts::with_warnings`]).
/// - Conflicts: nothing is pushed and the card is `merge_conflicts`, answered
///   as `{status: "merge_conflicts", conflict_files, message}`
///   ([`spec_conflicts::record_conflicts`]).
/// - Any failure: the card returns to `awaiting_review` with the error, which is
///   also the answer (409). Nothing was pushed when the provider or token is
///   wrong.
///
/// Once claimed, the card settles even if this request is dropped, as when the
/// page is reloaded ([`create_claimed_pr`]).
pub(crate) async fn create_spec_pr(state: &AppState, card: Task) -> Result<Json<serde_json::Value>, AppError> {
    let id = card.id.clone();
    let spec_id = card
        .spec_id
        .clone()
        .ok_or_else(|| AppError::Conflict("The PR card has no spec.".to_string()))?;
    let chain = spec_chain::load_chain(state, &spec_id).await?;
    if let Some(sha) = spec_chain::recover_pr_commit(state, &chain, &id).await? {
        return Err(AppError::Conflict(format!(
            "A change request was committed just before the server stopped ({}). It is recorded on the card now: review it, then create the PR again.",
            checkout_git::short_sha(&sha)
        )));
    }
    let commits = spec_chain::ensure_pr_checkout(state, &chain, None).await.map_err(spec_chain::readable)?;
    let base = chain
        .spec
        .base_branch
        .clone()
        .ok_or_else(|| AppError::Conflict("The spec has no base branch.".to_string()))?;

    let opening = push_and_open_spec_pr(state.clone(), chain, card, base);
    create_claimed_pr(state, &id, &spec_id, commits, opening).await.map(Json)
}

/// What came of opening a spec's PR.
pub(crate) enum SpecPr {
    Opened { url: String, number: i64, warnings: Vec<String> },
    /// Nothing was pushed: the PR's `base` branch conflicts in `files` (git may
    /// name none).
    Conflicts { base: String, files: Vec<String> },
}

/// Pushes the spec branch and opens its PR into `base` for the PR `card`,
/// unless `base` conflicts with it.
pub(crate) async fn push_and_open_spec_pr(
    state: AppState,
    chain: spec_chain::Chain,
    card: Task,
    base: String,
) -> Result<SpecPr, AppError> {
    let (repo, branch) = chain.workspace().map_err(AppError::Validation)?;
    let origin = checkout_git::origin_url(repo)
        .await?
        .ok_or_else(|| AppError::Validation(NO_ORIGIN.to_string()))?;
    let target = pr_target(&state, &origin).await?;
    let mut warnings = vec![];
    match spec_conflicts::find_conflicts(&state, &card.id, repo, branch, &base).await {
        Mergeable::Yes => {}
        Mergeable::No(files) => return Ok(SpecPr::Conflicts { base, files }),
        Mergeable::Unknown(warning) => warnings.push(warning),
    }
    let spec_id = chain.spec.id.clone();
    let tasks = state
        .db
        .call(move |conn| task_service::list_spec_tasks(conn, &spec_id))
        .await?;
    state
        .sse_emitter
        .emit_log(&card.id, "info", &format!("Pushing {branch} to origin"), None)
        .await;
    checkout_git::push_branch(repo, branch).await?;
    // As it is now: claiming it may have recorded new commits.
    let card = tasks.iter().find(|task| task.id == card.id).unwrap_or(&card);
    let body = spec_pr_body(card, &tasks);
    let opening = open_pr(&state, &card.id, &target, branch, &base, &card.title, &body);
    let (url, number) = answered_within(PR_PROVIDER_TIMEOUT, opening).await?;
    Ok(SpecPr::Opened { url, number, warnings })
}

/// Runs `work` to its end in a task of its own. The server drops a request
/// whose client disconnects, and run by the request, `work` would stop half way
/// and nothing would settle its card until a restart. The log gets the error
/// that such a client doesn't.
pub(crate) async fn detached<T: Send + 'static>(
    what: &'static str,
    work: impl std::future::Future<Output = Result<T, AppError>> + Send + 'static,
) -> Result<T, AppError> {
    let work = tokio::spawn(work);
    let (answer, answered) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let result =
            work.await.unwrap_or_else(|e| Err(AppError::Internal(anyhow::anyhow!("{what} stopped: {e}"))));
        // Without a request to take it, the result comes back.
        if let Err(Err(e)) = answer.send(result) {
            warn!(error = %e, "{what} failed after its request was dropped");
        }
    });
    // Only a server that is shutting down drops `answer`.
    answered.await.unwrap_or_else(|_| Err(AppError::Internal(anyhow::anyhow!("{what} stopped"))))
}

/// Claims the PR card (`approved`, 409 when it can't be), which records the
/// user's `commits` on it, runs `opening`, and settles the card with its result
/// ([`open_claimed_pr`]). Returns what the request answers.
pub(crate) async fn create_claimed_pr(
    state: &AppState,
    card_id: &str,
    spec_id: &str,
    commits: Option<PrTip>,
    opening: impl std::future::Future<Output = Result<SpecPr, AppError>> + Send + 'static,
) -> Result<serde_json::Value, AppError> {
    let (state, id, spec_id) = (state.clone(), card_id.to_string(), spec_id.to_string());
    detached("Creating the PR", async move {
        let claimed = id.clone();
        let sha = commits.as_ref().map(|tip| tip.commit_sha.clone());
        state
            .db
            .call(move |conn| spec_chain_service::begin_pr_creation(conn, &claimed, commits.as_ref()))
            .await?;
        if let Some(sha) = sha {
            spec_chain::log_recorded_commits(&state, &id, &sha).await;
        }
        state.sse_emitter.emit_status(&id, "approved").await;
        state.data_emitter.emit_change("task", "updated", Some(&id));
        open_claimed_pr(&state, &id, &spec_id, None, opening).await
    })
    .await
}

/// Runs `opening` for a claimed PR card (`approved`), records how it ended and
/// announces it: `pr_created`, `merge_conflicts`, or `awaiting_review` with the
/// error. `resolved` is what Conflicts resolved did just before, if it was that:
/// it stays whatever happens here, and the texts say so.
///
/// A failure is a warning on the card's log, not an `error` event: the card goes
/// on, and an open page takes one for a failed task and stops listening.
pub(crate) async fn open_claimed_pr(
    state: &AppState,
    id: &str,
    spec_id: &str,
    resolved: Option<Resolved>,
    opening: impl std::future::Future<Output = Result<SpecPr, AppError>> + Send + 'static,
) -> Result<serde_json::Value, AppError> {
    // Another task, so that a panic in it is one more error here.
    let opened = tokio::spawn(opening).await.unwrap_or_else(|e| {
        error!(task_id = %id, error = %e, "Creating the spec PR stopped");
        Err(AppError::Internal(anyhow::anyhow!(
            "It stopped unexpectedly. Check whether the PR was created before trying again."
        )))
    });
    match opened {
        Ok(SpecPr::Conflicts { base, files }) => {
            spec_conflicts::record_conflicts(state, id, spec_id, &base, files, resolved).await
        }
        Ok(SpecPr::Opened { url: pr_url, number: pr_number, warnings: found }) => {
            let (task_id, url) = (id.to_string(), pr_url.clone());
            state
                .db
                .call(move |conn| {
                    task_service::update_task(
                        conn,
                        &task_id,
                        &UpdateTaskInput {
                            status: Some(TaskStatus::PrCreated),
                            pr_url: Some(Some(url)),
                            pr_number: Some(Some(pr_number)),
                            error: Some(None),
                            ..Default::default()
                        },
                    )
                })
                .await?;
            state
                .sse_emitter
                .emit_log(id, "info", &format!("PR created: {pr_url}"), None)
                .await;
            state
                .sse_emitter
                .emit_complete(id, Some(&pr_url), Some(&format!("PR #{pr_number} created.")))
                .await;
            state.sse_emitter.emit_status(id, "pr_created").await;
            state.data_emitter.emit_change("task", "updated", Some(id));
            state.data_emitter.emit_change("spec", "updated", Some(spec_id));
            let mut warnings = resolved.map(|resolved| resolved.warnings).unwrap_or_default();
            warnings.extend(found);
            Ok(spec_conflicts::with_warnings(json!({ "status": "approved", "pr_url": pr_url }), warnings))
        }
        Err(e) => {
            let reason = spec_chain::reason_text(&e);
            let message = match resolved {
                None => format!("Failed to create PR: {reason}"),
                Some(Resolved { done, warnings }) => {
                    let parts = [
                        vec![format!("{done}, but the PR was not created.")],
                        warnings,
                        vec![format!("Click Create PR to try again. Reason: {reason}")],
                    ];
                    parts.concat().join(" ")
                }
            };
            warn!(task_id = %id, error = %message, "Spec PR not created");
            let (card_id, error) = (id.to_string(), message.clone());
            match state
                .db
                .call(move |conn| spec_chain_service::record_pr_not_created(conn, &card_id, &error))
                .await
            {
                Ok(()) => {
                    state.sse_emitter.emit_log(id, "warn", &message, None).await;
                    spec_chain::task_changed(state, spec_id, id, "awaiting_review").await;
                }
                // A restart returns it.
                Err(e) => error!(task_id = %id, error = %e, "Could not return the PR card to review"),
            }
            Err(AppError::Conflict(message))
        }
    }
}

/// The body of a spec's PR: its tasks with their commits, then what the
/// verification found. Once the card has commits that it did not see (a change
/// request's, a merge, the user's), the body says so.
fn spec_pr_body(card: &Task, tasks: &[Task]) -> String {
    let listed: Vec<String> = tasks
        .iter()
        .filter(|t| t.kind == TaskKind::SpecTask)
        .map(|t| {
            let label = t.spec_order.map(|order| format!("T{order:03}")).unwrap_or_default();
            let sha = t
                .commit_sha
                .as_deref()
                .map(|sha| sha.get(..7).unwrap_or(sha))
                .unwrap_or("not committed");
            format!("- {label} · {} (`{sha}`)", t.title)
        })
        .collect();
    let checks = match &card.verification {
        Some(v) => {
            let mut checks = vec![format!("**Result:** {} · **Tests:** {}", v.result, v.tests)];
            if let Some(sha) = card.commit_sha.as_ref().filter(|_| v.is_stale(card)) {
                checks.push(format!(
                    "These checks ran before the last commits on this branch (up to `{}`).",
                    checkout_git::short_sha(sha)
                ));
            }
            let notes = v.notes.trim();
            if !notes.is_empty() {
                checks.push(notes.to_string());
            }
            checks.join("\n\n")
        }
        None => "No verification was recorded.".to_string(),
    };
    format!(
        "## Summary\n\n\
         This PR was generated by Agent Board from a spec: one commit per task, on the spec branch.\n\n\
         ## Tasks\n\n\
         {}\n\n\
         ## Verification\n\n\
         {checks}\n\n\
         ---\n\
         *Generated by Agent Board*\n",
        listed.join("\n")
    )
}

/// Reverts a task to `awaiting_review` after a PR creation failure.
async fn revert_to_awaiting_review(state: &AppState, task_id: &str, error_msg: &str) {
    let tid = task_id.to_string();
    let err = error_msg.to_string();
    let _ = state
        .db
        .call(move |conn| {
            task_service::update_task(
                conn,
                &tid,
                &UpdateTaskInput {
                    status: Some(TaskStatus::AwaitingReview),
                    error: Some(Some(err)),
                    ..Default::default()
                },
            )
        })
        .await;
    state
        .sse_emitter
        .emit_error(task_id, error_msg)
        .await;
    state
        .sse_emitter
        .emit_status(task_id, "awaiting_review")
        .await;
}

/// What the error of a task in `changes_requested` starts with, before the text
/// of the user. The MCP tool stores the text alone.
const CHANGES_REQUESTED: &str = "Changes requested: ";

/// The changes the user requested on a task that still waits for its agent to be
/// resumed: its error holds them until then.
fn requested_changes(task: &Task) -> Option<String> {
    let text = task.error.as_deref().filter(|_| task.status == TaskStatus::ChangesRequested)?;
    Some(text.strip_prefix(CHANGES_REQUESTED).unwrap_or(text).to_string())
}

/// POST /api/tasks/:id/request-changes - Request changes on a task.
///
/// Updates status to `changes_requested`, adds the request to the task's chat and
/// emits a data-change event. The next start of the agent, on Resume or on a
/// message, takes the request with it ([`mark_planning`]).
async fn request_changes(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<RequestChangesBody>,
) -> Result<impl IntoResponse, AppError> {
    info!(id = %id, "POST /tasks/:id/request-changes");

    // Validate feedback is present
    let feedback = body
        .feedback
        .filter(|f| !f.is_empty())
        .ok_or_else(|| AppError::Validation("Feedback is required".to_string()))?;
    guard_spec_task(&load_task(&state, &id).await?, TaskAction::RequestChanges)?;

    let task_id = id.clone();
    let update = UpdateTaskInput {
        status: Some(TaskStatus::ChangesRequested),
        error: Some(Some(format!("{CHANGES_REQUESTED}{feedback}"))),
        ..Default::default()
    };

    let task = state
        .db
        .call(move |conn| task_service::update_task(conn, &task_id, &update))
        .await?;

    state.sse_emitter.emit_chat_message(&id, "user", &feedback).await;
    state
        .data_emitter
        .emit_change("task", "updated", Some(&id));

    Ok(Json(json!({
        "status": "changes_requested",
        "message": "Changes requested. Call POST /tasks/:id/execute to resume the agent.",
        "task": task,
    })))
}

/// POST /api/tasks/:id/approve-plan - STUB (Agent System, Phase 4). A spec
/// chain card is refused first.
async fn approve_plan_stub(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    guard_spec_task(&load_task(&state, &id).await?, TaskAction::Run)?;
    Ok((
        StatusCode::NOT_IMPLEMENTED,
        Json(json!({
            "error": "Not Implemented",
            "message": "Plan approval requires Agent service (Phase 4)"
        })),
    ))
}

/// GET /api/tasks/:id/logs - SSE stream of task log events.
///
/// On connect:
/// 1. Replays historical events (logs, chat messages, tool activity) — excluding
///    terminal events (status, complete, error) which are handled separately.
/// 2. Sends the current task status.
/// 3. If the task is in a terminal state, sends the appropriate terminal event
///    so the client knows to stop reconnecting.
/// 4. Otherwise, streams new live events via the broadcast channel.
///
/// This matches the TypeScript server behavior: historical logs + chat history
/// first, then status, then terminal event if applicable.
async fn task_logs_stream(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    info!(id = %id, "GET /tasks/:id/logs (SSE)");

    // 1. Fetch historical events for replay (in-memory first, then DB fallback)
    let history = state.sse_emitter.get_history(&id).await;
    let history = if history.is_empty() {
        // Server may have restarted — try loading from DB
        let task_id_for_db = id.clone();
        let db_events = state
            .db
            .call(move |conn| {
                crate::services::task_event_service::get_events_for_entity(conn, &task_id_for_db)
            })
            .await
            .unwrap_or_default();

        if !db_events.is_empty() {
            info!(id = %id, count = db_events.len(), "Warming SSE cache from DB");
            // Warm in-memory cache without re-persisting to DB
            for event in &db_events {
                state
                    .sse_emitter
                    .store_event_no_persist(&id, event.clone())
                    .await;
            }
        }
        db_events
    } else {
        history
    };

    // 2. Get current task from DB for status and terminal event data
    let task_id_for_status = id.clone();
    let task_opt = state
        .db
        .call(move |conn| task_service::get_task_by_id(conn, &task_id_for_status))
        .await
        .ok();

    let current_status = task_opt.as_ref().map(|t| t.status.to_string());

    // 3. Subscribe to new events (after fetching history to avoid gaps)
    let rx = state.sse_emitter.subscribe(&id).await;

    // Build replay events: filter OUT terminal events (Status, Complete, Error)
    // to match the TS server behavior. The TS server replays logs + chat history
    // separately from status/terminal events. If we replay Complete/Error events,
    // the frontend closes the SSE connection immediately, potentially before
    // processing the chat messages that precede them.
    let mut replay_events: Vec<Result<Event, Infallible>> = history
        .into_iter()
        .filter(|event| {
            !matches!(
                event.event_type,
                SSEEventType::Status
                    | SSEEventType::Complete
                    | SSEEventType::Error
                    | SSEEventType::AwaitingReview
            )
        })
        .map(|event| {
            let event_name = event.event_type.as_event_name();
            let data = serde_json::to_string(&event.data).unwrap_or_default();
            Ok(Event::default().event(event_name).data(data))
        })
        .collect();

    // Append current status (always sent, matching TS server)
    if let Some(ref status) = current_status {
        let data = serde_json::to_string(&json!({ "status": status })).unwrap_or_default();
        replay_events.push(Ok(Event::default().event("status").data(data)));
    }

    // Determine if task is in a terminal state
    let is_terminal = matches!(
        current_status.as_deref(),
        Some("done") | Some("failed") | Some("canceled")
    );

    if is_terminal {
        // Append terminal event so the client stops reconnecting
        if let Some(ref task) = task_opt {
            match current_status.as_deref() {
                Some("done") => {
                    let data = serde_json::to_string(&json!({
                        "pr_url": task.pr_url.as_deref().unwrap_or("")
                    }))
                    .unwrap_or_default();
                    replay_events.push(Ok(Event::default().event("complete").data(data)));
                }
                Some("failed") | Some("canceled") => {
                    let msg = task.error.as_deref().unwrap_or("Task failed");
                    let data = serde_json::to_string(&json!({ "message": msg }))
                        .unwrap_or_default();
                    replay_events.push(Ok(Event::default().event("error").data(data)));
                }
                _ => {}
            }
        }
    } else {
        // Non-terminal: append awaiting_review for review/plan_review states
        match current_status.as_deref() {
            Some("review") | Some("awaiting_review") => {
                let data = serde_json::to_string(&json!({
                    "message": "Agent completed. Review changes before creating PR."
                }))
                .unwrap_or_default();
                replay_events.push(Ok(Event::default().event("awaiting_review").data(data)));
            }
            Some("plan_review") => {
                let data = serde_json::to_string(&json!({
                    "message": "Plan created. Review the plan and approve to start implementation."
                }))
                .unwrap_or_default();
                replay_events.push(Ok(Event::default().event("awaiting_review").data(data)));
            }
            _ => {}
        }
    }

    let replay_stream = tokio_stream::iter(replay_events);

    let stream: Pin<Box<dyn tokio_stream::Stream<Item = Result<Event, Infallible>> + Send>> =
        if is_terminal {
            // Terminal task: only replay, no live stream
            Box::pin(replay_stream)
        } else {
            // Non-terminal: chain replay with live broadcast events
            let id_for_filter = id.clone();
            let id_for_map = id.clone();
            let live_stream = BroadcastStream::new(rx)
                .filter_map(move |result| match result {
                    Ok(event) => Some(event),
                    Err(e) => {
                        warn!(task_id = %id_for_filter, error = %e, "BroadcastStream recv error");
                        None
                    }
                })
                .map(move |event| {
                    info!(
                        task_id = %id_for_map,
                        event_type = %event.event_type.as_event_name(),
                        "SSE live stream yielding event to client"
                    );
                    let event_name = event.event_type.as_event_name();
                    let data = serde_json::to_string(&event.data).unwrap_or_default();
                    Ok(Event::default().event(event_name).data(data))
                });
            Box::pin(replay_stream.chain(live_stream))
        };

    Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(30))
            .text("heartbeat"),
    )
}

/// GET /api/tasks/:id/changes - Return changes data for a task.
///
/// First tries persisted `changes_data` from the DB, then falls back to
/// reading the live workspace directory (matching the TS server behavior).
/// A spec chain card only ever returns what it stored ([`spec_changes`]).
async fn get_changes(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    let task = load_task(&state, &id).await?;
    if task.kind != TaskKind::Standard {
        return Ok(Json(spec_changes(&task)).into_response());
    }

    // 1. Try persisted changes_data from DB
    if let Some(ref changes_json) = task.changes_data {
        match serde_json::from_str::<serde_json::Value>(changes_json) {
            Ok(parsed) => {
                // Verify it has actual content (not just empty arrays)
                let has_files = parsed
                    .get("files")
                    .and_then(|f| f.as_array())
                    .map_or(false, |a| !a.is_empty());
                let has_diff = parsed
                    .get("diff")
                    .and_then(|d| d.as_str())
                    .map_or(false, |s| !s.is_empty());
                if has_files || has_diff {
                    return Ok(Json(parsed).into_response());
                }
            }
            Err(_) => {
                warn!(task_id = %task.id, "Failed to parse persisted changes_data");
            }
        }
    }

    // 2. Fallback: try to read live workspace directory
    if let Some(ref repo_id) = task.repository_id {
        let repo_id = repo_id.clone();
        let repo = state
            .db
            .call(move |conn| repo_service::get_repository_by_id(conn, &repo_id))
            .await?;

        if let Some(repo) = repo {
            if let Some(local_path) = repo_service::get_repo_local_path(&repo) {
                info!(task_id = %id, path = %local_path.display(), "Trying live workspace for changes");

                // Prefer base_commit (scoped to this task) over target_branch
                // (which includes changes from all tasks on the branch).
                let base_ref = if let Some(ref bc) = task.base_commit {
                    // Verify the commit still exists in this workspace
                    if let Ok(r) = GitService::exec_git(
                        &["rev-parse", "--verify", &format!("{bc}^{{commit}}")],
                        &local_path,
                        None,
                    )
                    .await
                    {
                        if r.exit_code == 0 {
                            Some(bc.clone())
                        } else {
                            let tb = if task.target_branch.is_empty() { None } else { Some(task.target_branch.as_str()) };
                            resolve_workspace_base(&local_path, tb).await
                        }
                    } else {
                        let tb = if task.target_branch.is_empty() { None } else { Some(task.target_branch.as_str()) };
                        resolve_workspace_base(&local_path, tb).await
                    }
                } else {
                    let tb = if task.target_branch.is_empty() { None } else { Some(task.target_branch.as_str()) };
                    resolve_workspace_base(&local_path, tb).await
                };
                let diff = get_workspace_diff_text(&local_path, base_ref.as_deref()).await;
                let files = get_workspace_changed_files(&local_path, base_ref.as_deref()).await;

                if !files.is_empty() || !diff.is_empty() {
                    return Ok(Json(json!({
                        "files": files,
                        "diff": diff,
                    }))
                    .into_response());
                }
            }
        }
    }

    // 3. No changes found
    Ok(Json(json!({ "files": [], "diff": "" })).into_response())
}

/// Resolves the best base ref for diffing in a workspace.
async fn resolve_workspace_base(
    workspace_path: &std::path::Path,
    target_branch: Option<&str>,
) -> Option<String> {
    if let Some(branch) = target_branch {
        let remote_ref = format!("origin/{branch}");
        if let Ok(r) = GitService::exec_git(&["rev-parse", "--verify", &remote_ref], workspace_path, None).await {
            if r.exit_code == 0 {
                return Some(remote_ref);
            }
        }
        if let Ok(r) = GitService::exec_git(&["rev-parse", "--verify", branch], workspace_path, None).await {
            if r.exit_code == 0 {
                return Some(branch.to_string());
            }
        }
    }
    for candidate in &["origin/main", "origin/master", "main", "master"] {
        if let Ok(r) = GitService::exec_git(&["rev-parse", "--verify", candidate], workspace_path, None).await {
            if r.exit_code == 0 {
                return Some(candidate.to_string());
            }
        }
    }
    None
}

/// Gets the full diff text from a workspace.
async fn get_workspace_diff_text(workspace_path: &std::path::Path, base_ref: Option<&str>) -> String {
    let mut diff = String::new();
    if let Some(base) = base_ref {
        if let Ok(r) = GitService::exec_git(&["diff", base, "HEAD"], workspace_path, None).await {
            if r.exit_code == 0 && !r.stdout.is_empty() {
                diff.push_str(&r.stdout);
                diff.push('\n');
            }
        }
    }
    if let Ok(r) = GitService::exec_git(&["diff", "--cached"], workspace_path, None).await {
        if r.exit_code == 0 && !r.stdout.is_empty() {
            diff.push_str(&r.stdout);
            diff.push('\n');
        }
    }
    if let Ok(r) = GitService::exec_git(&["diff"], workspace_path, None).await {
        if r.exit_code == 0 && !r.stdout.is_empty() {
            diff.push_str(&r.stdout);
            diff.push('\n');
        }
    }
    diff
}

/// Gets the list of changed files with status, line counts, and content.
async fn get_workspace_changed_files(workspace_path: &std::path::Path, base_ref: Option<&str>) -> Vec<serde_json::Value> {
    let mut file_statuses: std::collections::HashMap<String, &str> = std::collections::HashMap::new();

    // Committed changes via name-status
    let diff_args: Vec<&str> = if let Some(base) = base_ref {
        vec!["diff", "--name-status", base, "HEAD"]
    } else {
        vec!["diff", "--name-status", "--root", "HEAD"]
    };

    if let Ok(r) = GitService::exec_git(&diff_args, workspace_path, None).await {
        if r.exit_code == 0 {
            for line in r.stdout.lines().filter(|l| !l.is_empty()) {
                let parts: Vec<&str> = line.splitn(2, '\t').collect();
                if parts.len() >= 2 {
                    let status = match parts[0] { "A" => "added", "D" => "deleted", _ => "modified" };
                    file_statuses.insert(parts[1].to_string(), status);
                }
            }
        }
    }

    // Uncommitted changes via status --porcelain
    // NOTE: exec_git() trims the full stdout, which can strip the leading space
    // from " M filename" on the first line. Parse defensively.
    if let Ok(r) = GitService::exec_git(&["status", "--porcelain"], workspace_path, None).await {
        if r.exit_code == 0 {
            for line in r.stdout.lines().filter(|l| !l.is_empty()) {
                let file_path = if line.len() >= 4 && line.as_bytes()[2] == b' ' {
                    &line[3..]
                } else if line.len() >= 3 && line.as_bytes()[1] == b' ' {
                    &line[2..]
                } else {
                    continue;
                };
                let file_path = file_path.trim().to_string();
                if file_path.is_empty() { continue; }

                let status = if line.contains("??") || line.contains('A') {
                    "added"
                } else if line.contains('D') {
                    "deleted"
                } else {
                    "modified"
                };
                file_statuses.entry(file_path).or_insert(status);
            }
        }
    }

    let mut files = Vec::new();
    let max_content_size = 500_000; // 500KB limit per file

    for (file_path, status) in &file_statuses {
        let (mut additions, mut deletions) = (0i64, 0i64);

        // Try committed numstat first
        let numstat_args: Vec<&str> = if let Some(base) = base_ref {
            vec!["diff", "--numstat", base, "HEAD", "--", file_path]
        } else {
            vec!["diff", "--numstat", "--root", "HEAD", "--", file_path]
        };
        if let Ok(r) = GitService::exec_git(&numstat_args, workspace_path, None).await {
            if r.exit_code == 0 && !r.stdout.is_empty() {
                let parts: Vec<&str> = r.stdout.split('\t').collect();
                if parts.len() >= 2 {
                    additions = parts[0].trim().parse().unwrap_or(0);
                    deletions = parts[1].trim().parse().unwrap_or(0);
                }
            }
        }

        // Fallback: uncommitted numstat
        if additions == 0 && deletions == 0 && *status != "deleted" {
            if let Ok(r) = GitService::exec_git(&["diff", "--numstat", "--", file_path], workspace_path, None).await {
                if r.exit_code == 0 && !r.stdout.is_empty() {
                    let parts: Vec<&str> = r.stdout.split('\t').collect();
                    if parts.len() >= 2 {
                        additions = parts[0].trim().parse().unwrap_or(0);
                        deletions = parts[1].trim().parse().unwrap_or(0);
                    }
                }
            }
        }

        // Get file content for diff rendering
        let mut file_json = json!({
            "path": file_path,
            "status": status,
            "additions": additions,
            "deletions": deletions,
        });

        match *status {
            "added" => {
                file_json["oldContent"] = json!("");
                if let Some(content) = read_file_content(workspace_path, file_path, max_content_size).await {
                    if additions == 0 {
                        additions = content.lines().count() as i64;
                        file_json["additions"] = json!(additions);
                    }
                    file_json["newContent"] = json!(content);
                }
            }
            "deleted" => {
                if let Some(base) = base_ref {
                    if let Some(content) = read_file_at_ref(workspace_path, file_path, base, max_content_size).await {
                        file_json["oldContent"] = json!(content);
                    }
                }
                file_json["newContent"] = json!("");
            }
            "modified" => {
                if let Some(base) = base_ref {
                    if let Some(content) = read_file_at_ref(workspace_path, file_path, base, max_content_size).await {
                        file_json["oldContent"] = json!(content);
                    }
                } else {
                    file_json["oldContent"] = json!("");
                }
                if let Some(content) = read_file_content(workspace_path, file_path, max_content_size).await {
                    file_json["newContent"] = json!(content);
                }
            }
            _ => {}
        }

        files.push(file_json);
    }
    files
}

/// Reads a file from the workspace directory.
async fn read_file_content(workspace_path: &std::path::Path, file_path: &str, max_size: usize) -> Option<String> {
    let full_path = workspace_path.join(file_path);
    match tokio::fs::read_to_string(&full_path).await {
        Ok(content) if content.len() <= max_size => Some(content),
        _ => None,
    }
}

/// Reads a file at a specific git ref.
async fn read_file_at_ref(workspace_path: &std::path::Path, file_path: &str, git_ref: &str, max_size: usize) -> Option<String> {
    let spec = format!("{git_ref}:{file_path}");
    match GitService::exec_git(&["show", &spec], workspace_path, None).await {
        Ok(r) if r.exit_code == 0 && r.stdout.len() <= max_size => Some(r.stdout),
        _ => None,
    }
}

/// POST /api/tasks/:id/pr-merged - Mark PR as merged, set status to done
/// (a spec PR card also closes its spec, see [`mark_pr_outcome`]).
async fn pr_merged(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    info!(id = %id, "POST /tasks/:id/pr-merged");
    Ok(Json(mark_pr_outcome(&state, &id, true).await?))
}

/// POST /api/tasks/:id/pr-closed - Mark PR as closed, set status to canceled
/// (a spec PR card also closes its spec, see [`mark_pr_outcome`]).
async fn pr_closed(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    info!(id = %id, "POST /tasks/:id/pr-closed");
    Ok(Json(mark_pr_outcome(&state, &id, false).await?))
}

/// POST /api/tasks/:id/mark-done - Finish a spec's PR card without a PR: the
/// repository has no remote, or the user merged the branch by hand. The card
/// is `done` and its spec closes `ready` (`spec_chain_service::mark_card_done`).
/// It only writes to the database: no git runs.
async fn mark_done(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    info!(id = %id, "POST /tasks/:id/mark-done");

    let task = load_task(&state, &id).await?;
    guard_spec_task(&task, TaskAction::MarkDone)?;
    let task_id = id.clone();
    state
        .db
        .call(move |conn| spec_chain_service::mark_card_done(conn, &task_id))
        .await?;

    state.data_emitter.emit_change("task", "updated", Some(&id));
    if let Some(spec_id) = task.spec_id.as_deref() {
        state.data_emitter.emit_change("spec", "updated", Some(spec_id));
    }
    Ok(Json(json!({ "status": "done", "message": "Marked as done." })))
}

/// POST /api/tasks/:id/start - Start task execution directly (chat mode).
///
/// Replaces the old generate-spec -> approve-spec -> execute flow.
/// Creates a branch and starts the agent in one step.
/// Accepts tasks with status: draft, failed.
async fn start_task(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    info!(id = %id, "POST /tasks/:id/start");

    let task = load_task(&state, &id).await?;
    guard_spec_task(&task, TaskAction::Run)?;

    // Validate status - only draft or failed
    if task.status != TaskStatus::Draft && task.status != TaskStatus::Failed {
        return Err(AppError::Validation(format!(
            "Cannot start task with status: {}. Expected: draft or failed",
            task.status
        )));
    }

    // Update task: set branch, status to planning. Then start agent in background
    let update = UpdateTaskInput {
        branch_name: Some(Some(task_branch_name(&task))),
        ..Default::default()
    };
    launch_agent(&state, &task, update, None).await?;

    state
        .data_emitter
        .emit_change("task", "updated", Some(&id));

    Ok(Json(json!({ "status": "started", "message": "Agent started" })))
}

/// The branch of a standard task, for the route and the MCP tool that start it:
/// `feature/{title-slug}-{task-id-prefix}`.
pub(crate) fn task_branch_name(task: &Task) -> String {
    let title_slug = task
        .title
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    format!("feature/{}-{}", truncate(&title_slug, 40), truncate(&task.id, 8))
}

/// POST /api/tasks/:id/extend - STUB (Agent System, Phase 4). A spec chain
/// card is refused first.
async fn extend_stub(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    guard_spec_task(&load_task(&state, &id).await?, TaskAction::Run)?;
    Ok((
        StatusCode::NOT_IMPLEMENTED,
        Json(json!({
            "error": "Not Implemented",
            "message": "Timeout extension requires Agent service (Phase 4)"
        })),
    ))
}

/// POST /api/tasks/:id/cleanup-worktree - STUB (Git service, Phase 3).
async fn cleanup_worktree_stub() -> impl IntoResponse {
    Json(json!({
        "status": "no_worktree",
        "message": "No worktree exists for this task"
    }))
}

/// POST /api/tasks/:id/open-editor - Opens the task's code in VS Code.
///
/// It only opens a window, so the task can be in any status and its agent can
/// be running. Answers `{opened: true, path}`, or 400 when there is no folder
/// to open or VS Code can't be started.
async fn open_editor(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    info!(id = %id, "POST /tasks/:id/open-editor");
    let task = load_task(&state, &id).await?;
    guard_spec_task(&task, TaskAction::OpenEditor)?;
    let folder = code_folder(&state, &task).await?;
    editor_service::open_in_vscode(&folder)?;
    Ok(Json(json!({ "opened": true, "path": folder.display().to_string() })))
}

/// Where the task's code is: its worktree, or for a spec card the repository's
/// checkout. Runs no git.
async fn code_folder(state: &AppState, task: &Task) -> Result<std::path::PathBuf, AppError> {
    if task.kind == TaskKind::Standard {
        let worktree = state.git_service.get_worktree_path(&task.id).await;
        return worktree.filter(|path| path.is_dir()).ok_or_else(|| {
            AppError::Validation(
                "This task has no worktree to open: it has not started yet, or its worktree was removed.".to_string(),
            )
        });
    }
    let repository = match task.repository_id.clone() {
        Some(id) => state.db.call(move |conn| repo_service::get_repository_by_id(conn, &id)).await?,
        None => None,
    };
    repository.as_ref().and_then(repo_service::get_repo_local_path).ok_or_else(|| {
        AppError::Validation("The repository has no local checkout, so there is no folder to open.".to_string())
    })
}

/// POST /api/tasks/:id/resolve-conflicts - Mark conflicts as resolved and create PR.
///
/// Called when the user finishes resolving merge conflicts in VS Code.
/// Validates that no conflict markers remain, completes the merge commit,
/// then pushes and creates the PR. On a spec's PR card, [`spec_conflicts::resolve`].
async fn resolve_conflicts(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    info!(id = %id, "POST /tasks/:id/resolve-conflicts");

    // 1. Load task & validate status
    let task = load_task(&state, &id).await?;
    guard_spec_task(&task, TaskAction::ResolveConflicts)?;
    if task.kind == TaskKind::SpecPr {
        return Ok(spec_conflicts::resolve(&state, task).await?.into_response());
    }

    if task.status != TaskStatus::MergeConflicts {
        return Err(AppError::Validation(format!(
            "Cannot resolve conflicts for task with status: {}. Expected: merge_conflicts",
            task.status.as_str()
        )));
    }

    // 2. Get worktree path
    let worktree_path = state.git_service.get_worktree_path(&id).await.ok_or_else(|| {
        AppError::Validation("No worktree found for this task.".to_string())
    })?;

    // 3. Parse conflict files from task, or detect via git
    let mut conflict_file_list: Vec<String> = task
        .conflict_files
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();

    if conflict_file_list.is_empty() {
        conflict_file_list = state
            .git_service
            .get_conflicting_files(&worktree_path)
            .await
            .unwrap_or_default();
    }

    // 4. Check for remaining conflict markers
    let files_with_markers = state
        .git_service
        .has_conflict_markers(&worktree_path, &conflict_file_list)
        .await?;

    if !files_with_markers.is_empty() {
        return Ok((
            StatusCode::CONFLICT,
            Json(json!({
                "error": "Aún hay archivos con conflictos",
                "files": files_with_markers
            })),
        )
            .into_response());
    }

    // 5. Stage all changes and complete the merge commit
    if let Err(e) =
        GitService::exec_git_or_throw(&["add", "."], &worktree_path, None).await
    {
        let err_msg = format!("Failed to stage changes: {e}");
        return Err(AppError::Internal(anyhow::anyhow!(err_msg)));
    }
    if let Err(e) =
        GitService::exec_git_or_throw(&["commit", "--no-edit"], &worktree_path, None).await
    {
        let err_msg = format!("Failed to complete merge commit: {e}");
        return Err(AppError::Internal(anyhow::anyhow!(err_msg)));
    }

    // 6. Clear conflict data, set status to approved
    let task_id = id.clone();
    state
        .db
        .call(move |conn| {
            task_service::update_task(
                conn,
                &task_id,
                &UpdateTaskInput {
                    status: Some(TaskStatus::Approved),
                    conflict_files: Some(None),
                    error: Some(None),
                    ..Default::default()
                },
            )
        })
        .await?;
    state.sse_emitter.emit_status(&id, "approved").await;
    state
        .sse_emitter
        .emit_log(&id, "info", "Conflictos resueltos, creando PR...", None)
        .await;

    // 7. Push and create PR asynchronously
    let state_clone = state.clone();
    let id_clone = id.clone();
    tokio::spawn(async move {
        if let Err(e) = push_and_create_pr(state_clone.clone(), id_clone.clone(), task).await {
            let err_msg = format!("Failed to create PR: {e}");
            warn!(id = %id_clone, error = %err_msg, "PR creation failed after conflict resolution");
            let task_id = id_clone.clone();
            let err_clone = err_msg.clone();
            let _ = state_clone
                .db
                .call(move |conn| {
                    task_service::update_task(
                        conn,
                        &task_id,
                        &UpdateTaskInput {
                            status: Some(TaskStatus::AwaitingReview),
                            error: Some(Some(err_clone)),
                            ..Default::default()
                        },
                    )
                })
                .await;
            state_clone
                .sse_emitter
                .emit_status(&id_clone, "awaiting_review")
                .await;
            state_clone
                .sse_emitter
                .emit_error(&id_clone, &err_msg)
                .await;
        }
    });

    Ok(Json(json!({
        "status": "resolving",
        "message": "Conflictos resueltos. Creando PR..."
    }))
    .into_response())
}

/// GET /api/tasks/:id/pr-comments - STUB: return empty comments array.
async fn pr_comments_stub() -> impl IntoResponse {
    Json(json!({ "comments": [] }))
}

// ============================================================================
// Agent launch helper
// ============================================================================

/// Resolves the workspace (worktree) and repository context for a task.
///
/// Creates an isolated git worktree per task, matching the TS server behavior.
/// If the worktree already exists (e.g. on retry), it is reused.
///
/// Returns `(workspace_path, repo_context_string, task)` — the task may have
/// its `target_branch` updated if the git service resolved a different branch.
async fn resolve_workspace(
    state: &AppState,
    task_id: &str,
    task: &mut crate::models::task::Task,
) -> Result<(std::path::PathBuf, Option<String>), AppError> {
    let repo_id = task.repository_id.as_ref().ok_or_else(|| {
        AppError::Validation("Task has no repository_id - cannot determine working directory".to_string())
    })?;

    let repo_id_clone = repo_id.clone();
    let repo = state
        .db
        .call(move |conn| repo_service::get_repository_by_id(conn, &repo_id_clone))
        .await?
        .ok_or_else(|| {
            AppError::NotFound(format!(
                "Repository not found: {}",
                task.repository_id.as_deref().unwrap_or("unknown")
            ))
        })?;

    // Set up an isolated worktree for this task
    state.sse_emitter.emit_log(task_id, "info", "Setting up worktree for task", None).await;

    let worktree_result = state
        .git_service
        .setup_worktree(task_id, &repo.url, &task.target_branch)
        .await?;

    let workspace_path = worktree_result.worktree_path;

    // Keep target_branch aligned with what git service resolved
    if task.target_branch != worktree_result.target_branch {
        let tid = task_id.to_string();
        let new_branch = worktree_result.target_branch.clone();
        let _ = state
            .db
            .call(move |conn| {
                task_service::update_task(
                    conn,
                    &tid,
                    &UpdateTaskInput {
                        target_branch: Some(new_branch),
                        ..Default::default()
                    },
                )
            })
            .await;
        task.target_branch = worktree_result.target_branch.clone();
        state
            .sse_emitter
            .emit_log(
                task_id,
                "info",
                &format!("Target branch resolved: {}", task.target_branch),
                None,
            )
            .await;
    }

    if worktree_result.reused {
        state
            .sse_emitter
            .emit_log(task_id, "info", &format!("Reusing existing worktree at: {}", workspace_path.display()), None)
            .await;
    } else {
        state
            .sse_emitter
            .emit_log(task_id, "info", &format!("New worktree created at: {}", workspace_path.display()), None)
            .await;
    }

    if worktree_result.is_empty_repo {
        state
            .sse_emitter
            .emit_log(task_id, "info", "Repository is empty (no commits) - agent will create initial project structure", None)
            .await;
    }

    // Capture the current HEAD as base_commit for scoped diffs.
    // This ensures get_changes only shows files changed by THIS task,
    // not changes from previous tasks in the same worktree.
    if let Ok(r) = crate::services::git_service::GitService::exec_git(
        &["rev-parse", "HEAD"],
        &workspace_path,
        None,
    )
    .await
    {
        if r.exit_code == 0 {
            let base_commit = r.stdout.trim().to_string();
            if !base_commit.is_empty() {
                let tid = task_id.to_string();
                let commit = base_commit.clone();
                let _ = state
                    .db
                    .call(move |conn| {
                        task_service::update_task(
                            conn,
                            &tid,
                            &UpdateTaskInput {
                                base_commit: Some(Some(commit)),
                                ..Default::default()
                            },
                        )
                    })
                    .await;
                state
                    .sse_emitter
                    .emit_log(
                        task_id,
                        "info",
                        &format!("Base commit captured for diff: {}", &base_commit[..8.min(base_commit.len())]),
                        None,
                    )
                    .await;
            }
        }
    }

    // Build repository context string
    let repo_context = {
        let mut ctx = String::new();
        ctx.push_str(&format!("## Repository: {}\n", repo.name));

        if let Ok(stack_str) = serde_json::to_string_pretty(&repo.detected_stack) {
            if stack_str != "{}" {
                ctx.push_str(&format!(
                    "\n### Detected Stack\n```json\n{}\n```\n",
                    stack_str
                ));
            }
        }

        if !repo.conventions.is_empty() {
            ctx.push_str(&format!("\n### Conventions\n{}\n", repo.conventions));
        }

        if !repo.learned_patterns.is_empty() {
            ctx.push_str("\n### Learned Patterns\n");
            for pattern in &repo.learned_patterns {
                ctx.push_str(&format!("- {}\n", pattern.pattern));
            }
        }

        if ctx.is_empty() { None } else { Some(ctx) }
    };

    Ok((workspace_path, repo_context))
}

/// Marks `task` `planning`, with the other fields of `update` and without the
/// error that stopped it, and starts its agent in the background: on the task
/// itself, or resumed with the user's `feedback`. Every route and MCP tool that
/// runs a standard task's agent starts it here, so a cancel stops it whenever it
/// arrives.
pub(crate) async fn launch_agent(
    state: &AppState,
    task: &Task,
    update: UpdateTaskInput,
    feedback: Option<String>,
) -> Result<(), AppError> {
    let start = mark_planning(state, task, update, feedback).await?;

    // Emit SSE status event so the frontend updates immediately
    state.sse_emitter.emit_status(&task.id, "planning").await;

    let (state, task) = (state.clone(), task.clone());
    tokio::spawn(async move { run_start(&state, &task, &start).await });
    Ok(())
}

/// Marks `task` `planning` and begins the start of its agent, on the changes the
/// user requested, if any, and their `feedback`. From then on the start has the
/// requested changes, and the retry of it or of its run if one fails, so the task's
/// error no longer holds them. 409 when the user canceled the task after the caller
/// read it.
pub(crate) async fn mark_planning(
    state: &AppState,
    task: &Task,
    update: UpdateTaskInput,
    feedback: Option<String>,
) -> Result<PendingStart, AppError> {
    let (agents, id) = (Arc::clone(&state.agent_service), task.id.clone());
    let was_canceled = task.status == TaskStatus::Canceled;
    let update = UpdateTaskInput { status: Some(TaskStatus::Planning), error: Some(None), ..update };
    state
        .db
        .call(move |conn| {
            let current = task_service::get_task_by_id(conn, &id)?;
            if current.status == TaskStatus::Canceled && !was_canceled {
                return Err(AppError::Conflict("The task was canceled meanwhile.".to_string()));
            }
            task_service::update_task(conn, &id, &update)?;
            let message = match (requested_changes(&current), feedback) {
                (Some(changes), Some(feedback)) => Some(format!("{changes}\n\n{feedback}")),
                (changes, feedback) => changes.or(feedback),
            };
            Ok(agents.begin_start(&id, message, current.status == TaskStatus::Failed))
        })
        .await
}

/// Prepares and starts the agent of a `task` marked by [`mark_planning`], and
/// records why it could not start.
pub(crate) async fn run_start(state: &AppState, task: &Task, start: &PendingStart) {
    // A start of the task canceled just now may still be preparing its worktree,
    // or a canceled agent still be working there.
    let _turn = state.agent_service.wait_for_turn(&task.id, start).await;
    if start.is_canceled() {
        info!(task_id = %task.id, "Start canceled before it was prepared");
        return;
    }
    if state.agent_service.hand_to_running_agent(&task.id, start).await {
        info!(task_id = %task.id, "The agent already runs; no other one starts");
        return;
    }
    let started = if start.first_run {
        start_agent_for_task(state, &task.id, task, start).await
    } else {
        resume_agent_for_task(state, &task.id, task, start).await
    };
    if let Err(e) = started {
        record_start_failed(state, &task.id, start, &e).await;
    }
}

/// Marks a task whose agent could not start as `failed`, unless its `start` was
/// canceled: the task is then the user's to keep `canceled`, or a later start's.
pub(crate) async fn record_start_failed(state: &AppState, task_id: &str, start: &PendingStart, reason: &AppError) {
    let (id, start, error) = (task_id.to_string(), start.clone(), reason.to_string());
    let recorded = state
        .db
        .call(move |conn| {
            if start.is_canceled() {
                return Ok(false);
            }
            let failed = UpdateTaskInput {
                status: Some(TaskStatus::Failed),
                error: Some(Some(error)),
                ..Default::default()
            };
            task_service::update_task(conn, &id, &failed).map(|_| true)
        })
        .await;
    if matches!(recorded, Ok(false)) {
        info!(task_id, reason = %reason, "Start canceled; no agent started");
        return;
    }
    warn!(task_id, error = %reason, "Agent failed to start");
    state.sse_emitter.emit_error(task_id, &reason.to_string()).await;
    state.sse_emitter.emit_status(task_id, "failed").await;
    state.data_emitter.emit_change("task", "updated", Some(task_id));
}

/// Builds CLIRunnerOptions from a task and starts the agent.
///
/// This is shared between `/start` and `/execute` endpoints. The messages the
/// user sent before the agent ran are added to the task. It:
/// 0. Resolves the task's agent ([`agent_validation::task_agent_type`]): an
///    error, recorded by [`run_start`], when it can't run tasks
/// 1. Sets up an isolated git worktree for the task
/// 2. Builds repository context for the prompt
/// 3. Builds the CLI runner options
/// 4. Calls agent_service.start_pending(), an error if `start` was canceled
async fn start_agent_for_task(
    state: &AppState,
    task_id: &str,
    task: &crate::models::task::Task,
    start: &PendingStart,
) -> Result<(), AppError> {
    let mut task = task.clone();
    // Before the worktree: a task whose agent can't run gets none.
    let agent_type = agent_validation::task_agent_type(task.agent_type.as_deref())?;
    let (cwd, repo_context) = resolve_workspace(state, task_id, &mut task).await?;

    // Validate (hard error) and drop stale model/effort values the detected
    // agent no longer offers (with a warning in the task log).
    let (model, effort) = agent_validation::resolve_agent_config_for_run(
        state,
        task_id,
        &agent_type,
        task.agent_model.as_deref(),
        task.agent_effort.as_deref(),
    )
    .await?;

    let env = std::collections::HashMap::new();

    let cwd_str = cwd.to_str().unwrap_or("");
    let mut spec = task.user_input.as_deref().unwrap_or(&task.description).to_string();
    if !start.messages.is_empty() {
        spec.push_str("\n\n**Messages the user added:**\n");
        spec.push_str(&start.messages.join("\n\n"));
    }

    let prompt = cli_prompts::build_task_prompt(
        &task.title,
        &spec,
        &task.context_files,
        repo_context.as_deref(),
        task.agent_type.as_deref(),
        Some(cwd_str),
    );

    // Dispatch based on agent type: API-based vs CLI
    let runner_options = if agent_type.is_api_based() {
        // Fetch API key from secrets
        let api_key = state
            .db
            .call(|conn| {
                crate::services::secrets_service::get_secret(conn, "ai_api_key", Some("minimax"))
            })
            .await?
            .ok_or_else(|| {
                AppError::Validation("MiniMax API key not configured. Go to Settings → Connections to add it.".into())
            })?;

        RunnerOptions::API(APIRunnerOptions {
            entity_id: task_id.to_string(),
            agent_type,
            prompt,
            model,
            effort,
            cwd,
            api_key,
        })
    } else {
        RunnerOptions::CLI(CLIRunnerOptions {
            entity_id: task_id.to_string(),
            agent_type,
            prompt,
            model,
            effort,
            cwd,
            env,
            plan_only: false,
            read_dirs: vec![],
        })
    };

    state
        .agent_service
        .start_pending(start, AgentEntityContext::Task { task_id: task_id.to_string() }, runner_options)
        .await?;

    Ok(())
}

/// Resumes an agent for a task with user feedback as additional context.
///
/// Similar to `start_agent_for_task` but uses `build_resume_prompt` instead
/// of `build_task_prompt`, incorporating the user's feedback messages.
async fn resume_agent_for_task(
    state: &AppState,
    task_id: &str,
    task: &crate::models::task::Task,
    start: &PendingStart,
) -> Result<(), AppError> {
    let mut task = task.clone();
    let agent_type = agent_validation::task_agent_type(task.agent_type.as_deref())?;
    let (cwd, repo_context) = resolve_workspace(state, task_id, &mut task).await?;

    let (model, effort) = agent_validation::resolve_agent_config_for_run(
        state,
        task_id,
        &agent_type,
        task.agent_model.as_deref(),
        task.agent_effort.as_deref(),
    )
    .await?;

    let env = std::collections::HashMap::new();

    let cwd_str = cwd.to_str().unwrap_or("");
    let spec = task.user_input.as_deref().unwrap_or(&task.description);

    let prompt = cli_prompts::build_resume_prompt(
        &task.title,
        spec,
        &start.messages.join("\n\n"),
        repo_context.as_deref(),
        task.agent_type.as_deref(),
        Some(cwd_str),
    );

    let runner_options = if agent_type.is_api_based() {
        let api_key = state
            .db
            .call(|conn| {
                crate::services::secrets_service::get_secret(conn, "ai_api_key", Some("minimax"))
            })
            .await?
            .ok_or_else(|| {
                AppError::Validation("MiniMax API key not configured.".into())
            })?;

        RunnerOptions::API(APIRunnerOptions {
            entity_id: task_id.to_string(),
            agent_type,
            prompt,
            model,
            effort,
            cwd,
            api_key,
        })
    } else {
        RunnerOptions::CLI(CLIRunnerOptions {
            entity_id: task_id.to_string(),
            agent_type,
            prompt,
            model,
            effort,
            cwd,
            env,
            plan_only: false,
            read_dirs: vec![],
        })
    };

    state
        .agent_service
        .start_pending(start, AgentEntityContext::Task { task_id: task_id.to_string() }, runner_options)
        .await?;

    Ok(())
}

// ============================================================================
// Deprecated endpoints (spec workflow removed)
// ============================================================================

/// Returns 410 Gone for all deprecated spec-related endpoints.
async fn deprecated_gone() -> impl IntoResponse {
    (
        StatusCode::GONE,
        Json(json!({
            "error": "Gone",
            "message": "This endpoint has been removed. Use the two-agent workflow instead."
        })),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::task::{SpecPrVerification, Task, TaskKind};

    const CHAIN: &str = "This task belongs to a spec chain. Use Retry on the spec.";

    #[tokio::test]
    async fn detached_work_logs_the_error_that_its_caller_is_not_there_to_get() {
        #[derive(Clone, Default)]
        struct Log(Arc<std::sync::Mutex<Vec<u8>>>);
        impl std::io::Write for Log {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().write(bytes)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        impl Log {
            fn take(&self) -> String {
                String::from_utf8(std::mem::take(&mut *self.0.lock().unwrap())).unwrap()
            }
        }
        async fn fail(what: &str) -> Result<(), AppError> {
            tokio::time::sleep(Duration::from_millis(20)).await;
            Err(AppError::Conflict(what.to_string()))
        }
        async fn panic() -> Result<(), AppError> {
            tokio::time::sleep(Duration::from_millis(20)).await;
            panic!("on purpose")
        }
        let log = Log::default();
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt().with_ansi(false).with_writer(move || writer.clone()).finish();
        // Of this thread, where this test's tasks run too.
        let _guard = tracing::subscriber::set_default(subscriber);

        // Their caller gets them.
        assert!(matches!(detached("Stopping", fail("refused")).await, Err(AppError::Conflict(m)) if m == "refused"));
        let stopped = detached("Stopping", panic()).await.unwrap_err().to_string();
        assert!(stopped.contains("Stopping stopped: "), "{stopped}");
        assert_eq!(log.take(), "");

        // The request was dropped.
        let leave = Duration::from_millis(1);
        assert!(tokio::time::timeout(leave, detached("Starting", fail("no base"))).await.is_err());
        assert!(tokio::time::timeout(leave, detached("Merging", panic())).await.is_err());
        tokio::time::sleep(Duration::from_millis(200)).await;
        let logged = log.take();
        assert_eq!(logged.lines().count(), 2, "{logged}");
        assert!(logged.contains("WARN") && logged.contains("Starting") && logged.contains("no base"), "{logged}");
        assert!(logged.contains("Merging stopped: "), "{logged}");
    }

    fn task(kind: TaskKind, status: TaskStatus) -> Task {
        serde_json::from_value(json!({
            "id": "t1",
            "title": "Task 1",
            "description": "",
            "repo_url": "",
            "target_branch": "main",
            "context_files": [],
            "was_spec_edited": false,
            "kind": kind,
            "touches": [],
            "extra_files": [],
            "status": status,
            "created_at": "",
            "updated_at": "",
        }))
        .unwrap()
    }

    /// The guard's refusal message, or `None` when it lets the action through.
    fn refusal(task: &Task, action: TaskAction) -> Option<String> {
        match guard_spec_task(task, action) {
            Ok(()) => None,
            Err(AppError::Conflict(message)) => Some(message),
            Err(other) => panic!("{action:?}: not a conflict: {other}"),
        }
    }

    fn every_action() -> Vec<TaskAction> {
        vec![
            TaskAction::Update,
            TaskAction::Run,
            TaskAction::Delete { orphaned: false },
            TaskAction::Delete { orphaned: true },
            TaskAction::ResolveConflicts,
            TaskAction::OpenEditor,
            TaskAction::RequestChanges,
            TaskAction::Feedback { running: true },
            TaskAction::Feedback { running: false },
            TaskAction::Cancel { running: true },
            TaskAction::Cancel { running: false },
            TaskAction::Verify,
            TaskAction::Approve,
            TaskAction::PrOutcome,
            TaskAction::MarkDone,
        ]
    }

    #[test]
    fn standard_tasks_pass_every_guard() {
        for status in [
            TaskStatus::Draft,
            TaskStatus::Coding,
            TaskStatus::AwaitingReview,
            TaskStatus::MergeConflicts,
            TaskStatus::PrCreated,
        ] {
            let standard = task(TaskKind::Standard, status);
            for action in every_action() {
                assert_eq!(refusal(&standard, action), None, "{action:?}");
            }
        }
    }

    #[test]
    fn spec_cards_refuse_what_their_chain_owns() {
        for kind in [TaskKind::SpecTask, TaskKind::SpecPr] {
            let card = task(kind, TaskStatus::AwaitingReview);
            assert_eq!(refusal(&card, TaskAction::Update).as_deref(), Some("Spec tasks are managed by their spec."));
            assert_eq!(refusal(&card, TaskAction::Run).as_deref(), Some(CHAIN), "{kind}");
            assert_eq!(
                refusal(&card, TaskAction::Delete { orphaned: false }).as_deref(),
                Some("Spec tasks are removed with their spec.")
            );
            assert_eq!(refusal(&card, TaskAction::Delete { orphaned: true }), None, "{kind}");
            // A running agent takes feedback and cancel as before.
            assert_eq!(refusal(&card, TaskAction::Feedback { running: true }), None, "{kind}");
            assert_eq!(refusal(&card, TaskAction::Cancel { running: true }), None, "{kind}");
            assert!(refusal(&card, TaskAction::Cancel { running: false }).is_some(), "{kind}");
        }
    }

    #[test]
    fn a_spec_task_takes_no_review_actions() {
        for status in [TaskStatus::Failed, TaskStatus::Done, TaskStatus::AwaitingReview] {
            let spec_task = task(TaskKind::SpecTask, status);
            assert_eq!(
                refusal(&spec_task, TaskAction::Feedback { running: false }).as_deref(),
                Some("Use Retry on the spec.")
            );
            for action in [
                TaskAction::RequestChanges,
                TaskAction::Approve,
                TaskAction::PrOutcome,
                TaskAction::MarkDone,
            ] {
                assert_eq!(refusal(&spec_task, action).as_deref(), Some(CHAIN), "{action:?}");
            }
            assert_eq!(
                refusal(&spec_task, TaskAction::Verify).as_deref(),
                Some("Only the PR card of a spec has checks to run.")
            );
        }
    }

    #[test]
    fn the_pr_card_takes_review_actions_while_it_awaits_review() {
        let card = task(TaskKind::SpecPr, TaskStatus::AwaitingReview);
        assert_eq!(
            refusal(&card, TaskAction::RequestChanges).as_deref(),
            Some("Send the change request in the chat before creating the PR.")
        );
        assert_eq!(refusal(&card, TaskAction::Feedback { running: false }), None);
        assert_eq!(refusal(&card, TaskAction::Verify), None);
        assert_eq!(refusal(&card, TaskAction::Approve), None);
        assert_eq!(refusal(&card, TaskAction::PrOutcome), None);
        assert_eq!(refusal(&card, TaskAction::MarkDone), None);

        let created = task(TaskKind::SpecPr, TaskStatus::PrCreated);
        for action in [TaskAction::Feedback { running: false }, TaskAction::Verify, TaskAction::Approve] {
            assert_eq!(
                refusal(&created, action).as_deref(),
                Some("The PR card is not awaiting review (status: pr_created)."),
                "{action:?}"
            );
        }
        // Its PR's outcome and mark-done: the service checks the card's status atomically.
        assert_eq!(refusal(&created, TaskAction::PrOutcome), None);
        assert_eq!(refusal(&created, TaskAction::MarkDone), None);
    }

    const EVERY_STATUS: [TaskStatus; 9] = [
        TaskStatus::Draft,
        TaskStatus::Coding,
        TaskStatus::AwaitingReview,
        TaskStatus::Approved,
        TaskStatus::MergeConflicts,
        TaskStatus::PrCreated,
        TaskStatus::Done,
        TaskStatus::Failed,
        TaskStatus::Canceled,
    ];

    #[test]
    fn only_a_pr_card_with_conflicts_resolves_them() {
        for status in EVERY_STATUS {
            assert_eq!(
                refusal(&task(TaskKind::SpecTask, status.clone()), TaskAction::ResolveConflicts).as_deref(),
                Some("A spec's tasks have no conflicts of their own. They are resolved on the spec's PR card."),
                "{status}"
            );
            let expected = (status != TaskStatus::MergeConflicts).then(|| {
                format!("The PR card has no conflicts to resolve now (status: {status}). Reload the page to see where it is.")
            });
            assert_eq!(refusal(&task(TaskKind::SpecPr, status), TaskAction::ResolveConflicts), expected);
        }
    }

    #[test]
    fn a_pr_card_with_conflicts_takes_no_review_action_but_their_resolution() {
        let card = task(TaskKind::SpecPr, TaskStatus::MergeConflicts);
        let resolve_first = "The PR has conflicts with its base branch. Resolve them on the PR card, or click Back to review there first.";
        for action in [TaskAction::Approve, TaskAction::Verify, TaskAction::Feedback { running: false }] {
            assert_eq!(refusal(&card, action).as_deref(), Some(resolve_first), "{action:?}");
        }
        assert_eq!(refusal(&card, TaskAction::Run).as_deref(), Some(CHAIN));
        assert!(refusal(&card, TaskAction::RequestChanges).is_some());
        assert!(refusal(&card, TaskAction::Cancel { running: false }).is_some());
    }

    #[test]
    fn a_spec_card_opens_its_code_once_it_started() {
        for kind in [TaskKind::SpecTask, TaskKind::SpecPr] {
            for status in EVERY_STATUS {
                let expected = (status == TaskStatus::Draft)
                    .then(|| "This task has not started yet, so it has no code to open.".to_string());
                assert_eq!(refusal(&task(kind, status.clone()), TaskAction::OpenEditor), expected, "{kind} {status}");
            }
        }
    }

    #[test]
    fn pr_provider_parses_github_and_gitlab_urls() {
        for url in ["https://github.com/acme/app.git", "git@github.com:acme/app.git", "https://github.com/acme/app"] {
            assert_eq!(
                pr_provider(url).unwrap(),
                PrProvider::GitHub { owner: "acme".into(), repo: "app".into() },
                "{url}"
            );
        }
        for url in ["https://github.com/acme/my.app.git", "git@github.com:acme/my.app.git", "https://github.com/acme/my.app/"] {
            assert_eq!(
                pr_provider(url).unwrap(),
                PrProvider::GitHub { owner: "acme".into(), repo: "my.app".into() },
                "{url}"
            );
        }
        assert_eq!(
            pr_provider("https://gitlab.com/acme/app.git").unwrap(),
            PrProvider::GitLab { url: "https://gitlab.com/acme/app.git".into() }
        );

        let not_github = "/tmp/agent-board-git-test-x/origin";
        match pr_provider(not_github) {
            Err(AppError::Validation(message)) => {
                assert_eq!(message, format!("Cannot parse GitHub owner/repo from URL: {not_github}"))
            }
            other => panic!("expected the GitHub parse error, got {other:?}"),
        }
        assert!(matches!(pr_provider("https://gitlab.com/acme"), Err(AppError::Validation(_))));
    }

    #[test]
    fn spec_pr_body_lists_the_tasks_and_the_checks() {
        let mut card = task(TaskKind::SpecPr, TaskStatus::AwaitingReview);
        card.title = "Email alerts".into();
        card.verification = Some(SpecPrVerification {
            result: "done".into(),
            tests: "fail".into(),
            notes: "2 tests fail.".into(),
            dirty_files: vec![],
            commit_sha: Some("2222222abcdef0123".into()),
        });
        let tasks: Vec<Task> = (1..=2)
            .map(|n| {
                let mut t = task(TaskKind::SpecTask, TaskStatus::Done);
                t.title = format!("Task {n}");
                t.spec_order = Some(n);
                t.commit_sha = Some(format!("{n}{n}{n}{n}{n}{n}{n}abcdef0123"));
                t
            })
            .chain(std::iter::once(card.clone()))
            .collect();

        let body = spec_pr_body(&card, &tasks);

        assert!(body.contains("- T001 · Task 1 (`1111111`)\n- T002 · Task 2 (`2222222`)\n"), "{body}");
        assert!(body.contains("**Result:** done · **Tests:** fail"), "{body}");
        assert!(body.contains("2 tests fail."), "{body}");
        assert!(!body.contains("Email alerts ("), "the card is not a task: {body}");
        assert!(!body.contains("These checks ran before"), "{body}");

        // A merge, a change request or the user's commits came after them.
        card.commit_sha = Some("abcdef0123456789".into());
        let body = spec_pr_body(&card, &tasks);
        let checks = "**Result:** done · **Tests:** fail\n\nThese checks ran before the last commits on this branch (up to `abcdef0`).\n\n2 tests fail.\n";
        assert!(body.contains(checks), "{body}");

        // The checks ran again on them.
        card.verification.as_mut().unwrap().commit_sha = card.commit_sha.clone();
        let body = spec_pr_body(&card, &tasks);
        assert!(!body.contains("These checks ran before"), "{body}");

        // Checks stored before they had their commit.
        card.verification.as_mut().unwrap().commit_sha = None;
        assert!(spec_pr_body(&card, &tasks).contains(checks));

        card.verification = None;
        assert!(spec_pr_body(&card, &tasks).contains("No verification was recorded."));
    }

    #[tokio::test]
    async fn a_pr_provider_that_does_not_answer_is_given_up() {
        let silent = std::future::pending::<Result<(String, i64), AppError>>();
        let given_up = answered_within(Duration::from_millis(20), silent);

        let err = tokio::time::timeout(Duration::from_secs(5), given_up)
            .await
            .expect("still waiting for the provider")
            .unwrap_err();

        assert_eq!(
            err.to_string(),
            "Internal error: The PR provider did not answer within 60 seconds. Check whether the PR was created before trying again."
        );
    }

    #[tokio::test]
    async fn a_pr_providers_answer_is_returned_as_it_is() {
        let opened = answered_within(Duration::from_secs(5), async { Ok(("https://x/1".to_string(), 1)) }).await;
        assert_eq!(opened.unwrap(), ("https://x/1".to_string(), 1));

        let refused: Result<(), _> =
            answered_within(Duration::from_secs(5), async { Err(AppError::Validation("No.".into())) }).await;
        assert!(matches!(refused, Err(AppError::Validation(m)) if m == "No."));
    }
}
