//! Spec management routes.
//!
//! Implements CRUD plus lifecycle endpoints for the Spec Agent feature:
//! refine, feedback, cancel, approve, and SSE log streaming.

use std::convert::Infallible;
use std::pin::Pin;
use std::time::Duration;

use axum::{
    extract::{DefaultBodyLimit, Multipart, Path, Query, State},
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
use tracing::{info, warn};

use crate::agent::cli_prompts;
use crate::agent::types::AgentType;
use crate::agent::{CLIRunnerOptions, AgentEntityContext};
use crate::error::AppError;
use crate::models::spec::{ensure_spec_agent, CreateSpecInput, Spec, SpecStatus, UpdateSpecInput};
use crate::services::agent_service::RunnerOptions;
use crate::services::{repo_service, spec_attachment_service, spec_service, task_service};
use crate::utils::agent_validation;
use crate::utils::{SSEEvent, SSEEventType};
use crate::AppState;

// ============================================================================
// Query / body types
// ============================================================================

/// Query parameters for `GET /api/specs`.
#[derive(Debug, Deserialize)]
struct ListSpecsQuery {
    #[serde(default)]
    repository_id: Option<String>,
}

/// Body for `POST /:id/feedback`.
#[derive(Debug, Deserialize)]
struct SpecFeedbackBody {
    #[serde(default)]
    message: Option<String>,
}

// ============================================================================
// Router
// ============================================================================

/// Builds the specs sub-router.
///
/// All paths are relative; the caller nests this under `/api/specs`.
pub fn router() -> Router<AppState> {
    Router::new()
        // CRUD
        .route("/", post(create_spec))
        .route("/", get(list_specs))
        .route("/{id}", get(get_spec))
        .route("/{id}", patch(update_spec))
        .route("/{id}", delete(delete_spec))
        // Lifecycle
        .route("/{id}/refine", post(refine_spec))
        .route("/{id}/feedback", post(send_feedback))
        .route("/{id}/cancel", post(cancel_spec))
        .route("/{id}/approve", post(approve_spec))
        .route("/{id}/logs", get(spec_logs_stream))
        // Attachments (uploads need more than axum's 2 MB default body limit)
        .route(
            "/{id}/attachments",
            post(upload_attachments).layer(DefaultBodyLimit::max(50 * 1024 * 1024)),
        )
        .route("/{id}/attachments", get(list_attachments))
        .route(
            "/{id}/attachments/{attachment_id}",
            delete(delete_attachment),
        )
}

// ============================================================================
// Attachment handlers
// ============================================================================

/// POST /api/specs/:id/attachments - Upload one or more files (field `file`).
///
/// Every file is validated before anything is written; if one is rejected
/// no file of the request is stored.
async fn upload_attachments(
    State(state): State<AppState>,
    Path(id): Path<String>,
    mut multipart: Multipart,
) -> Result<impl IntoResponse, AppError> {
    info!(id = %id, "POST /specs/:id/attachments");

    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| AppError::Validation(format!("Invalid multipart body: {e}")))?
    {
        if field.name() != Some("file") {
            continue;
        }
        let filename = field.file_name().unwrap_or("").to_string();
        let bytes = field
            .bytes()
            .await
            .map_err(|e| AppError::Validation(format!("Could not read upload: {e}")))?;
        spec_attachment_service::validate_attachment(&filename, bytes.len())?;
        files.push((filename, bytes.to_vec()));
    }
    if files.is_empty() {
        return Err(AppError::Validation(
            "No files received (multipart field 'file')".into(),
        ));
    }

    let base_dir = state.config.spec_attachments_dir.clone();
    let spec_id = id.clone();
    let saved = state
        .db
        .call(move |conn| {
            let mut saved = Vec::new();
            for (filename, bytes) in &files {
                match spec_attachment_service::save_attachment(
                    conn, &base_dir, &spec_id, filename, bytes,
                ) {
                    Ok(a) => saved.push(a),
                    Err(e) => {
                        // Roll back this request's earlier files.
                        for a in &saved {
                            let _ = spec_attachment_service::delete_attachment(
                                conn, &spec_id, &a.id,
                            );
                        }
                        return Err(e);
                    }
                }
            }
            Ok(saved)
        })
        .await?;

    state
        .data_emitter
        .emit_change("spec", "updated", Some(&id));

    Ok((StatusCode::CREATED, Json(saved)))
}

/// GET /api/specs/:id/attachments - List a spec's attachments.
async fn list_attachments(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    let attachments = state
        .db
        .call(move |conn| spec_attachment_service::list_attachments(conn, &id))
        .await?;
    Ok(Json(attachments))
}

/// DELETE /api/specs/:id/attachments/:attachment_id - Remove an attachment.
async fn delete_attachment(
    State(state): State<AppState>,
    Path((id, attachment_id)): Path<(String, String)>,
) -> Result<impl IntoResponse, AppError> {
    info!(id = %id, attachment_id = %attachment_id, "DELETE /specs/:id/attachments/:attachment_id");

    let spec_id = id.clone();
    state
        .db
        .call(move |conn| {
            spec_attachment_service::delete_attachment(conn, &spec_id, &attachment_id)
        })
        .await?;

    state
        .data_emitter
        .emit_change("spec", "updated", Some(&id));

    Ok(StatusCode::NO_CONTENT)
}

// ============================================================================
// CRUD handlers
// ============================================================================

/// POST /api/specs - Create a new spec.
async fn create_spec(
    State(state): State<AppState>,
    Json(input): Json<CreateSpecInput>,
) -> Result<impl IntoResponse, AppError> {
    info!(
        repository_id = %input.repository_id,
        "POST /specs"
    );

    ensure_spec_agent(input.agent_type.as_deref())?;
    agent_validation::validate_agent_config(
        input.agent_model.as_deref(),
        input.agent_effort.as_deref(),
    )?;

    let spec = state
        .db
        .call(move |conn| spec_service::create_spec(conn, &input))
        .await?;

    state
        .data_emitter
        .emit_change("spec", "created", Some(&spec.id));

    Ok((StatusCode::CREATED, Json(spec)))
}

/// GET /api/specs - List all specs, with optional filter.
async fn list_specs(
    State(state): State<AppState>,
    Query(query): Query<ListSpecsQuery>,
) -> Result<impl IntoResponse, AppError> {
    let repository_id = query.repository_id.clone();

    let specs = state
        .db
        .call(move |conn| {
            spec_service::get_all_specs(conn, repository_id.as_deref())
        })
        .await?;

    Ok(Json(specs))
}

/// GET /api/specs/:id - Get a single spec by ID.
async fn get_spec(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    let spec = state
        .db
        .call(move |conn| spec_service::get_spec_by_id(conn, &id))
        .await?;

    Ok(Json(spec))
}

/// PATCH /api/specs/:id - Update spec fields.
async fn update_spec(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(input): Json<UpdateSpecInput>,
) -> Result<impl IntoResponse, AppError> {
    info!(id = %id, "PATCH /specs/:id");

    // `Some(None)` resets the agent to the default (Claude Code), which is fine.
    if let Some(agent_type) = &input.agent_type {
        ensure_spec_agent(agent_type.as_deref())?;
    }
    agent_validation::validate_agent_config(
        input.agent_model.as_ref().and_then(|m| m.as_deref()),
        input.agent_effort.as_ref().and_then(|e| e.as_deref()),
    )?;

    let spec_id = id.clone();
    let spec = state
        .db
        .call(move |conn| spec_service::update_spec(conn, &spec_id, &input))
        .await?;

    state
        .data_emitter
        .emit_change("spec", "updated", Some(&id));

    Ok(Json(spec))
}

/// DELETE /api/specs/:id - Delete a spec.
///
/// Also cancels any running agent. A task created from the spec stays and
/// only loses its link. Only database rows change: no git commands run.
async fn delete_spec(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    info!(id = %id, "DELETE /specs/:id");

    // Cancel running agent if any
    if state.agent_service.is_running(&id).await {
        info!(id = %id, "Cancelling running agent before deleting spec");
        let _ = state.agent_service.cancel_agent(&id).await;
    }

    let spec_id = id.clone();
    let unlinked_tasks = state
        .db
        .call(move |conn| spec_service::delete_spec(conn, &spec_id))
        .await?;

    for task_id in &unlinked_tasks {
        state
            .data_emitter
            .emit_change("task", "updated", Some(task_id));
    }

    // Remove attachment files (rows are gone via ON DELETE CASCADE)
    if let Err(e) =
        spec_attachment_service::remove_spec_dir(&state.config.spec_attachments_dir, &id)
    {
        warn!(id = %id, error = %e, "Failed to remove spec attachments directory");
    }

    // Clean up SSE history
    state.sse_emitter.clear_history(&id).await;
    state.sse_emitter.close_task(&id).await;

    state
        .data_emitter
        .emit_change("spec", "deleted", Some(&id));

    Ok(StatusCode::NO_CONTENT.into_response())
}

// ============================================================================
// Lifecycle handlers
// ============================================================================

/// POST /api/specs/:id/refine - Start or continue refining a spec.
///
/// Validates status (draft, generating, or ready without a task), resolves
/// the workspace, builds the prompt and runner options, and only then sets
/// the status to generating and starts the agent. A failed lookup therefore
/// leaves the spec as it was.
async fn refine_spec(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    info!(id = %id, "POST /specs/:id/refine");

    let spec_id = id.clone();
    let spec = state
        .db
        .call(move |conn| spec_service::get_spec_by_id(conn, &spec_id))
        .await?;

    // Validate status
    if spec.status != SpecStatus::Draft
        && spec.status != SpecStatus::Generating
        && !(spec.status == SpecStatus::Ready && spec.task_id.is_none())
    {
        return Err(AppError::Validation(format!(
            "Cannot refine spec with status: {}. Valid statuses: draft, generating, ready without task",
            spec.status
        )));
    }

    // start_agent would reject a second run, but only after the status flip.
    if state.agent_service.is_running(&id).await {
        return Err(AppError::Conflict(format!(
            "Agent is already running for spec {id}"
        )));
    }

    // Only agents that run read-only may refine (before the status change).
    let agent_type = spec_agent_type(spec.agent_type.as_deref())?;

    // Validate (hard error) and drop stale model/effort values the detected
    // agent no longer offers (with a warning in the spec log). Done before the
    // status change so a validation error doesn't leave the spec "generating".
    let (model, effort) = agent_validation::resolve_agent_config_for_run(
        &state,
        &id,
        &agent_type,
        spec.agent_model.as_deref(),
        spec.agent_effort.as_deref(),
    )
    .await?;

    // Resolve workspace: get repo, find local path, build repo context
    let repo_id = spec.repository_id.clone();
    let repo = state
        .db
        .call(move |conn| repo_service::get_repository_by_id(conn, &repo_id))
        .await?
        .ok_or_else(|| {
            AppError::NotFound(format!(
                "Repository not found: {}",
                spec.repository_id
            ))
        })?;

    let workspace_path = repo_service::get_repo_local_path(&repo).ok_or_else(|| {
        AppError::Validation(format!(
            "Repository path not found for repo: {}",
            repo.url
        ))
    })?;

    // Build repository context string
    let repo_context = build_repo_context(&repo);

    let cwd_str = workspace_path
        .to_str()
        .unwrap_or("")
        .to_string();

    let prompt = refine_prompt(&spec, repo_context.as_deref(), &cwd_str);

    // Build runner options. Spec agents are always CLIs (see
    // `ensure_spec_agent`), run read-only.
    let runner_options = RunnerOptions::CLI(CLIRunnerOptions {
        entity_id: id.clone(),
        agent_type,
        prompt,
        model,
        effort,
        cwd: workspace_path.clone(),
        env: std::collections::HashMap::new(),
        plan_only: true, // Spec agent is read-only
        read_dirs: vec![],
    });

    // Everything that can fail has been resolved: mark the spec generating.
    let previous_status = spec.status.clone();
    set_generating(&state, &id).await?;

    // Start agent
    if let Err(e) = state
        .agent_service
        .start_agent(AgentEntityContext::Spec { spec_id: id.clone() }, runner_options)
        .await
    {
        restore_status_after_failed_start(&state, &id, previous_status).await;
        return Err(e);
    }

    state
        .data_emitter
        .emit_change("spec", "updated", Some(&id));

    Ok(Json(json!({
        "status": "generating",
        "message": "Spec agent started"
    })))
}

/// POST /api/specs/:id/feedback - Send feedback to the spec agent.
///
/// If the agent is running, sends feedback directly. If not, relaunches
/// the agent with a resume prompt incorporating the feedback.
async fn send_feedback(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<SpecFeedbackBody>,
) -> Result<impl IntoResponse, AppError> {
    info!(id = %id, "POST /specs/:id/feedback");

    let message = body
        .message
        .filter(|m| !m.is_empty())
        .ok_or_else(|| AppError::Validation("Message is required".to_string()))?;

    // Store user chat message for history (don't broadcast — frontend shows optimistically)
    let user_chat_event = SSEEvent {
        event_type: SSEEventType::ChatMessage,
        data: json!({
            "id": uuid::Uuid::new_v4().to_string(),
            "role": "user",
            "content": message,
            "timestamp": chrono::Utc::now().to_rfc3339(),
        }),
    };

    // If agent is running, send feedback directly
    if state.agent_service.is_running(&id).await {
        state.agent_service.send_feedback(&id, &message).await?;
        state.sse_emitter.store_event(&id, user_chat_event).await;

        state
            .data_emitter
            .emit_change("spec", "updated", Some(&id));

        return Ok(Json(json!({ "status": "feedback_sent" })));
    }

    // Agent is NOT running — relaunch with resume prompt
    let spec_id = id.clone();
    let spec = state
        .db
        .call(move |conn| spec_service::get_spec_by_id(conn, &spec_id))
        .await?;

    // Don't allow resume for terminal statuses
    let is_terminal = matches!(spec.status, SpecStatus::Failed | SpecStatus::Cancelled)
        || (spec.status == SpecStatus::Ready && spec.task_id.is_some());
    if is_terminal {
        return Err(AppError::Validation(format!(
            "Spec is in {} status. Cannot resume the agent.",
            spec.status
        )));
    }

    // Only agents that run read-only may resume a spec.
    let agent_type = spec_agent_type(spec.agent_type.as_deref())?;

    let (model, effort) = agent_validation::resolve_agent_config_for_run(
        &state,
        &id,
        &agent_type,
        spec.agent_model.as_deref(),
        spec.agent_effort.as_deref(),
    )
    .await?;

    // Resolve workspace
    let repo_id = spec.repository_id.clone();
    let repo = state
        .db
        .call(move |conn| repo_service::get_repository_by_id(conn, &repo_id))
        .await?
        .ok_or_else(|| {
            AppError::NotFound(format!(
                "Repository not found: {}",
                spec.repository_id
            ))
        })?;

    let workspace_path = repo_service::get_repo_local_path(&repo).ok_or_else(|| {
        AppError::Validation(format!(
            "Repository path not found for repo: {}",
            repo.url
        ))
    })?;

    let repo_context = build_repo_context(&repo);
    let cwd_str = workspace_path.to_str().unwrap_or("").to_string();

    let prompt = resume_prompt(&spec, &message, repo_context.as_deref(), &cwd_str);

    let runner_options = RunnerOptions::CLI(CLIRunnerOptions {
        entity_id: id.clone(),
        agent_type,
        prompt,
        model,
        effort,
        cwd: workspace_path.clone(),
        env: std::collections::HashMap::new(),
        plan_only: true,
        read_dirs: vec![],
    });

    // Everything that can fail has been resolved: store the user message and
    // mark the spec generating.
    state.sse_emitter.store_event(&id, user_chat_event).await;

    let previous_status = spec.status.clone();
    set_generating(&state, &id).await?;

    if let Err(e) = state
        .agent_service
        .start_agent(AgentEntityContext::Spec { spec_id: id.clone() }, runner_options)
        .await
    {
        restore_status_after_failed_start(&state, &id, previous_status).await;
        return Err(e);
    }

    state
        .data_emitter
        .emit_change("spec", "updated", Some(&id));

    Ok(Json(json!({
        "status": "agent_resumed",
        "message": "Agent resumed with your feedback"
    })))
}

/// POST /api/specs/:id/cancel - Cancel spec refinement.
///
/// Only a `generating` spec can be cancelled: sets status to cancelled
/// atomically, then cancels the running agent. Returns 404 if the spec does
/// not exist and 409 if it is in any other status (e.g. the run just
/// finished); in those cases nothing else happens.
async fn cancel_spec(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    info!(id = %id, "POST /specs/:id/cancel");

    let spec_id = id.clone();
    state
        .db
        .call(move |conn| {
            if spec_service::cancel_if_generating(conn, &spec_id)? {
                return Ok(());
            }
            // Not cancelled: 404 if missing, otherwise report its status.
            let spec = spec_service::get_spec_by_id(conn, &spec_id)?;
            Err(AppError::Conflict(format!(
                "Spec is not generating (status: {})",
                spec.status
            )))
        })
        .await?;

    // Cancel the running agent if any. A spec left `generating` by a killed
    // server has no agent; it is still cancelled, so the error is ignored.
    let _ = state.agent_service.cancel_agent(&id).await;

    // Emit SSE events
    state
        .sse_emitter
        .emit_error(&id, "Spec refinement canceled by user")
        .await;
    state.sse_emitter.emit_status(&id, "cancelled").await;

    state
        .data_emitter
        .emit_change("spec", "updated", Some(&id));

    Ok(Json(json!({ "status": "cancelled" })))
}

/// POST /api/specs/:id/approve - Approve the spec and create a Task.
///
/// Takes final_spec or draft_spec, creates a Task via task_service,
/// and updates the spec with the task_id and approved status.
async fn approve_spec(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    info!(id = %id, "POST /specs/:id/approve");

    let spec_id = id.clone();
    let spec = state
        .db
        .call(move |conn| spec_service::get_spec_by_id(conn, &spec_id))
        .await?;

    // Get the spec content (prefer final_spec, fallback to draft_spec)
    let spec_content = spec
        .final_spec
        .as_ref()
        .or(spec.draft_spec.as_ref())
        .ok_or_else(|| {
            AppError::Validation("No spec content to approve. Generate a spec first.".to_string())
        })?
        .clone();

    // Create a task from the spec
    let task_input = task_service::CreateTaskServiceInput {
        repository_id: Some(spec.repository_id.clone()),
        user_input: Some(spec_content.clone()),
        title: Some(spec.title.clone()),
        description: Some(spec_content),
        agent_type: spec.agent_type.clone(),
        agent_model: spec.agent_model.clone(),
        agent_effort: spec.agent_effort.clone(),
        spec_id: Some(spec.id.clone()),
        ..Default::default()
    };

    let task = state
        .db
        .call(move |conn| task_service::create_task(conn, &task_input))
        .await?;

    // Approve the task immediately (skip PM agent phase)
    let task_id = task.id.clone();
    let approved_task = state
        .db
        .call(move |conn| {
            task_service::update_task(
                conn,
                &task_id,
                &crate::models::task::UpdateTaskInput {
                    status: Some(crate::models::task::TaskStatus::Approved),
                    ..Default::default()
                },
            )
        })
        .await?;

    // Update spec with task_id and approved status
    let now = chrono::Utc::now().to_rfc3339();
    let spec_id = id.clone();
    let task_id_for_spec = task.id.clone();
    state
        .db
        .call(move |conn| {
            spec_service::update_spec(
                conn,
                &spec_id,
                &UpdateSpecInput {
                    status: Some(SpecStatus::Ready),
                    task_id: Some(Some(task_id_for_spec)),
                    approved_at: Some(Some(now)),
                    ..Default::default()
                },
            )
        })
        .await?;

    state
        .data_emitter
        .emit_change("spec", "updated", Some(&id));
    state
        .data_emitter
        .emit_change("task", "created", Some(&task.id));

    Ok(Json(json!({
        "status": "ready",
        "task": {
            "id": approved_task.id,
            "title": approved_task.title,
            "status": approved_task.status.as_str(),
        }
    })))
}

/// GET /api/specs/:id/logs - SSE stream of spec log events.
///
/// Follows the same pattern as task_logs_stream in tasks.rs:
/// 1. Replays historical events (logs, chat messages, tool activity)
/// 2. Sends current spec status
/// 3. If terminal, sends terminal event; otherwise streams live events
async fn spec_logs_stream(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    info!(id = %id, "GET /specs/:id/logs (SSE)");

    // 1. Fetch historical events for replay
    let history = state.sse_emitter.get_history(&id).await;
    let history = if history.is_empty() {
        // Try loading from DB (server may have restarted)
        let spec_id_for_db = id.clone();
        let db_events = state
            .db
            .call(move |conn| {
                crate::services::task_event_service::get_events_for_entity(conn, &spec_id_for_db)
            })
            .await
            .unwrap_or_default();

        if !db_events.is_empty() {
            info!(id = %id, count = db_events.len(), "Warming SSE cache from DB for spec");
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

    // 2. Get current spec status from DB
    let spec_id_for_status = id.clone();
    let spec_opt = state
        .db
        .call(move |conn| spec_service::get_spec_by_id(conn, &spec_id_for_status))
        .await
        .ok();

    let current_status = spec_opt.as_ref().map(|s| s.status.as_str().to_string());

    // 3. Subscribe to new events
    let rx = state.sse_emitter.subscribe(&id).await;

    // Build replay events: filter OUT terminal events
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

    // Append current status
    if let Some(ref status) = current_status {
        let data = serde_json::to_string(&json!({ "status": status })).unwrap_or_default();
        replay_events.push(Ok(Event::default().event("status").data(data)));
    }

    // Determine if spec is in a terminal state
    let is_terminal = matches!(
        current_status.as_deref(),
        Some("ready") | Some("failed") | Some("cancelled")
    );

    if is_terminal {
        if let Some(ref spec) = spec_opt {
            match current_status.as_deref() {
                Some("ready") => {
                    let data = serde_json::to_string(&json!({
                        "message": "Spec approved and task created"
                    }))
                    .unwrap_or_default();
                    replay_events.push(Ok(Event::default().event("complete").data(data)));
                }
                Some("failed") | Some("cancelled") => {
                    let msg = if spec.status == SpecStatus::Cancelled {
                        "Spec refinement was canceled"
                    } else {
                        "Spec refinement failed"
                    };
                    let data =
                        serde_json::to_string(&json!({ "message": msg })).unwrap_or_default();
                    replay_events.push(Ok(Event::default().event("error").data(data)));
                }
                _ => {}
            }
        }
    }

    let replay_stream = tokio_stream::iter(replay_events);

    let stream: Pin<Box<dyn tokio_stream::Stream<Item = Result<Event, Infallible>> + Send>> =
        if is_terminal {
            Box::pin(replay_stream)
        } else {
            let id_for_filter = id.clone();
            let id_for_map = id.clone();
            let live_stream = BroadcastStream::new(rx)
                .filter_map(move |result| match result {
                    Ok(event) => Some(event),
                    Err(e) => {
                        warn!(spec_id = %id_for_filter, error = %e, "BroadcastStream recv error");
                        None
                    }
                })
                .map(move |event| {
                    info!(
                        spec_id = %id_for_map,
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

// ============================================================================
// Helpers
// ============================================================================

/// Marks a spec `generating` and tells its log stream. Called only once
/// every lookup a run needs has succeeded.
async fn set_generating(state: &AppState, id: &str) -> Result<(), AppError> {
    let spec_id = id.to_string();
    state
        .db
        .call(move |conn| {
            spec_service::update_spec(
                conn,
                &spec_id,
                &UpdateSpecInput {
                    status: Some(SpecStatus::Generating),
                    ..Default::default()
                },
            )
        })
        .await?;

    state.sse_emitter.emit_status(id, "generating").await;
    Ok(())
}

/// Undoes [`set_generating`] after `start_agent` failed, putting the spec
/// back to `previous` (draft, or ready if it had a draft) so the user can
/// retry. If an agent is running for the spec, a concurrent request started
/// it and `generating` is accurate, so nothing changes. Best effort: the
/// caller returns the start error either way.
async fn restore_status_after_failed_start(state: &AppState, id: &str, previous: SpecStatus) {
    if state.agent_service.is_running(id).await {
        return;
    }

    let spec_id = id.to_string();
    let status_name = previous.as_str();
    let update = UpdateSpecInput {
        status: Some(previous),
        ..Default::default()
    };
    match state
        .db
        .call(move |conn| spec_service::update_spec(conn, &spec_id, &update))
        .await
    {
        Ok(_) => {
            state.sse_emitter.emit_status(id, status_name).await;
            state.data_emitter.emit_change("spec", "updated", Some(id));
        }
        Err(e) => {
            warn!(spec_id = %id, error = %e, "Failed to restore spec status after the agent failed to start");
        }
    }
}

/// The agent a spec run uses: the spec's own agent if it may run specs
/// read-only, Claude Code when the spec has none. Anything else is a
/// validation error, never a silent switch to another agent.
fn spec_agent_type(agent_type: Option<&str>) -> Result<AgentType, AppError> {
    ensure_spec_agent(agent_type)?;
    match agent_type {
        Some(agent) => agent.parse::<AgentType>().map_err(AppError::Validation),
        None => Ok(AgentType::ClaudeCode),
    }
}

/// The prompt for a refine run: improve the current spec, or write the first
/// one when there is none yet.
fn refine_prompt(spec: &Spec, repo_context: Option<&str>, cwd: &str) -> String {
    match spec.current_spec() {
        Some(current) => {
            cli_prompts::build_spec_refine_prompt(&spec.user_input, current, repo_context, Some(cwd))
        }
        None => cli_prompts::build_spec_prompt(&spec.user_input, repo_context, Some(cwd)),
    }
}

/// The prompt for a run relaunched with the user's feedback.
fn resume_prompt(spec: &Spec, message: &str, repo_context: Option<&str>, cwd: &str) -> String {
    let current = spec.current_spec().unwrap_or("");
    cli_prompts::build_spec_resume_prompt(&spec.user_input, current, message, repo_context, Some(cwd))
}

/// Builds a repository context string from a Repository model.
///
/// This mirrors the `build_repo_context` section in tasks.rs `resolve_workspace`.
fn build_repo_context(repo: &crate::models::repository::Repository) -> Option<String> {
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

    if ctx.is_empty() {
        None
    } else {
        Some(ctx)
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::SpecStage;

    fn spec(draft: Option<&str>, edit: Option<&str>) -> Spec {
        Spec {
            id: "spec-1".into(),
            repository_id: "repo-1".into(),
            title: "Idea".into(),
            user_input: "Idea".into(),
            draft_spec: draft.map(String::from),
            final_spec: edit.map(String::from),
            agent_type: None,
            agent_model: None,
            agent_effort: None,
            status: SpecStatus::Ready,
            task_id: None,
            created_at: String::new(),
            updated_at: String::new(),
            approved_at: None,
            stage: SpecStage::Refine,
            brief: None,
            brief_state: None,
            brief_confirmed_at: None,
            refine_messages: Vec::new(),
        }
    }

    #[test]
    fn refine_prompt_starts_from_the_users_edit() {
        let prompt = refine_prompt(&spec(Some("OLD DRAFT"), Some("USER EDIT")), None, "/repo");
        assert!(prompt.contains("USER EDIT"));
        assert!(!prompt.contains("OLD DRAFT"));
    }

    #[test]
    fn refine_prompt_uses_the_draft_when_there_is_no_edit() {
        let prompt = refine_prompt(&spec(Some("OLD DRAFT"), None), None, "/repo");
        assert!(prompt.contains("OLD DRAFT"));
    }

    #[test]
    fn refine_prompt_writes_a_first_spec_when_there_is_none() {
        let first = refine_prompt(&spec(None, None), None, "/repo");
        let blank = refine_prompt(&spec(Some("   "), None), None, "/repo");
        assert_eq!(blank, first);
        assert!(!first.contains("Current Spec"));
    }

    #[test]
    fn spec_agent_type_defaults_to_claude_code_and_parses_allowed_agents() {
        assert_eq!(spec_agent_type(None).unwrap(), AgentType::ClaudeCode);
        assert_eq!(spec_agent_type(Some("codex")).unwrap(), AgentType::Codex);
        assert_eq!(spec_agent_type(Some("copilot")).unwrap(), AgentType::Copilot);
        assert_eq!(spec_agent_type(Some("gemini")).unwrap(), AgentType::Gemini);
    }

    #[test]
    fn spec_agent_type_rejects_minimax_and_unknown_agents() {
        // No silent fallback to Claude Code any more.
        for agent in ["minimax", "openrouter", "bogus", ""] {
            assert!(
                matches!(spec_agent_type(Some(agent)), Err(AppError::Validation(_))),
                "{agent:?}"
            );
        }
    }

    #[test]
    fn resume_prompt_starts_from_the_users_edit() {
        let prompt = resume_prompt(&spec(Some("OLD DRAFT"), Some("USER EDIT")), "add tests", None, "/repo");
        assert!(prompt.contains("USER EDIT"));
        assert!(!prompt.contains("OLD DRAFT"));
        assert!(prompt.contains("add tests"));
    }
}
