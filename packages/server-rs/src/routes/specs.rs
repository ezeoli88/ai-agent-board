//! Spec management routes.
//!
//! Implements CRUD plus lifecycle endpoints for the Spec Agent feature:
//! refine, confirm/reopen brief, generate, validate, override, feedback,
//! cancel, send to Tasks, retry or cancel the chain, and SSE log streaming.
//! Generate/validate runs live in [`super::spec_runs`]; Send to Tasks and the
//! implement chain in [`super::spec_chain`].

use std::convert::Infallible;
use std::path::{Path as FsPath, PathBuf};
use std::pin::Pin;
use std::time::Duration;

use axum::{
    extract::{DefaultBodyLimit, Multipart, Path, Query, State},
    http::StatusCode,
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse,
    },
    routing::{delete, get, patch, post, put},
    Json, Router,
};
use serde::Deserialize;
use serde_json::json;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;
use tracing::{info, warn};

use crate::agent::sdd_prompts::{
    build_refine_prompt, FileAttachment, RefinePromptInput, TextAttachment, Workspace, MAX_INLINE_TEXT_BYTES,
};
use crate::agent::types::AgentType;
use crate::agent::{CLIRunnerOptions, AgentEntityContext};
use crate::error::AppError;
use crate::models::sdd::{SpecAttachment, SpecStage};
use crate::models::spec::{ensure_spec_agent, CreateSpecInput, Spec, SpecStatus, UpdateSpecInput};
use crate::routes::{spec_chain, spec_runs, tasks};
use crate::services::agent_service::RunnerOptions;
use crate::services::spec_worktree::{PlanDir, PlanSource};
use crate::services::{checkout_git, repo_service, spec_attachment_service, spec_service};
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

/// Body for `POST /:id/confirm-brief`: the user's edit of the proposed brief,
/// or `null` to confirm the stored text.
#[derive(Debug, Deserialize)]
struct ConfirmBriefBody {
    #[serde(default)]
    brief: Option<String>,
}

/// Body for `PUT /:id/brief`: the user's edit of the proposed brief.
#[derive(Debug, Deserialize)]
struct SaveBriefBody {
    #[serde(default)]
    brief: Option<String>,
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
        .route("/{id}/send", post(spec_chain::send_spec))
        .route("/{id}/resume", post(spec_chain::resume_spec))
        .route("/{id}/cancel-chain", post(spec_chain::cancel_spec_chain))
        .route("/{id}/brief", put(save_brief))
        .route("/{id}/confirm-brief", post(confirm_brief))
        .route("/{id}/reopen-brief", post(reopen_brief))
        .route("/{id}/generate", post(generate_spec))
        .route("/{id}/validate", post(validate_spec))
        .route("/{id}/override-validation", post(override_validation))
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
///
/// In stage generate or validate, a new spec text (`final_spec`) is refused
/// while a run is going (409), and otherwise makes the validation stale (the
/// override goes with it): the check, the update and the stale mark run in
/// one `db.call`, so no run can start in between. A sent or closed spec takes
/// only title edits (see [`ensure_sent_spec_edit`]).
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
        .call(move |conn| {
            let current = spec_service::get_spec_by_id(conn, &spec_id)?;
            if matches!(current.stage, SpecStage::Sent | SpecStage::Closed) {
                ensure_sent_spec_edit(&input)?;
            }
            let edits_generated_spec = input.final_spec.is_some()
                && matches!(current.stage, SpecStage::Generate | SpecStage::Validate);
            if edits_generated_spec && current.status == SpecStatus::Generating {
                return Err(AppError::Conflict(spec_service::AGENT_STILL_RUNNING.to_string()));
            }
            let updated = spec_service::update_spec(conn, &spec_id, &input)?;
            if edits_generated_spec {
                return spec_service::mark_validation_stale(conn, &spec_id);
            }
            Ok(updated)
        })
        .await?;

    state
        .data_emitter
        .emit_change("spec", "updated", Some(&id));

    Ok(Json(spec))
}

/// DELETE /api/specs/:id - Delete a spec.
///
/// Also cancels any running agent. A sent spec's chain tasks and PR card are
/// deleted with it, but not while its chain runs (409). Any other task created
/// from the spec stays and only loses its link. Its planning directory is
/// removed (see [`spec_runs::discard_plan_dir`]); the checkout is not touched.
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
    let deleted = state
        .db
        .call(move |conn| spec_service::delete_spec(conn, &spec_id))
        .await?;

    for task_id in &deleted.deleted_tasks {
        state
            .data_emitter
            .emit_change("task", "deleted", Some(task_id));
    }
    for task_id in &deleted.unlinked_tasks {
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

    spec_runs::discard_plan_dir(&state, &id);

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

/// POST /api/specs/:id/refine - Start or retry a refine turn.
///
/// Only a spec in stage `refine` runs refine, checked before anything else.
/// The turn is one read-only Q&A run (see [`refine_stage_prompt`]) for a spec
/// that is `draft` (start) or `failed` / `cancelled` (retry). It resolves the
/// workspace, builds the prompt and runner options, and only then claims the
/// turn and starts the agent, so a failed lookup leaves the spec as it was.
///
/// Like every request that starts a run, it goes on to the end even if it is
/// dropped meanwhile, as when the page is reloaded: preparing the directory can
/// take a while, and what the user wrote must not be lost in it.
async fn refine_spec(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    info!(id = %id, "POST /specs/:id/refine");

    tasks::detached("Starting the run", async move { start_refine(&state, &id).await }).await?;

    Ok(Json(json!({
        "status": "generating",
        "message": "Spec agent started"
    })))
}

/// The work of [`refine_spec`].
async fn start_refine(state: &AppState, id: &str) -> Result<(), AppError> {
    let spec_id = id.to_string();
    let spec = state
        .db
        .call(move |conn| spec_service::get_spec_by_id(conn, &spec_id))
        .await?;

    if spec.stage != SpecStage::Refine {
        return Err(AppError::Validation(format!(
            "Only a spec in the refine stage can run refine (stage: {}).",
            spec.stage
        )));
    }
    // `begin_refine_turn` checks the status again, atomically, after the
    // slow lookups below.
    spec_service::ensure_can_start_refine(&spec)?;

    // start_agent would reject a second run, but only after the status flip.
    if state.agent_service.is_running(id).await {
        return Err(AppError::Conflict(format!(
            "Agent is already running for spec {id}"
        )));
    }

    let setup = prepare_spec_run(state, &spec).await?;
    let attachments = load_refine_attachments(state, id).await?;
    // Everything slow is done: claim the turn (re-checks stage and status).
    let started = begin_refine_turn(state, id, None).await?;
    let run = refine_runner_options(state, &started.spec, setup, &attachments);
    start_spec_agent(state, id, started.previous_status, run).await
}

/// POST /api/specs/:id/feedback - Send the user's message to the spec agent.
///
/// Refused while the spec's agent is running or starting (see
/// [`ensure_can_answer`]), and in any stage past validate. Otherwise:
/// - stage `refine`: the message is the user's answer; it is saved to the
///   conversation and a new refine turn starts;
/// - stage `generate` / `validate`: the message is a requested change; it is
///   saved to `generate_messages` and generate re-runs with it (validate then
///   follows on its own).
///
/// Either way the message is stored before the agent starts, so a failed
/// start does not lose it, and neither does a dropped request (see
/// [`refine_spec`]).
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

    tasks::detached("Starting the run", async move { answer_agent(&state, &id, message).await }).await?;

    Ok(Json(json!({
        "status": "agent_resumed",
        "message": "Agent resumed with your feedback"
    })))
}

/// The work of [`send_feedback`].
async fn answer_agent(state: &AppState, id: &str, message: String) -> Result<(), AppError> {
    let spec_id = id.to_string();
    let spec = state
        .db
        .call(move |conn| spec_service::get_spec_by_id(conn, &spec_id))
        .await?;

    let agent_running = state.agent_service.is_running(id).await;
    // Early, cheap refusal before the slow lookups; `begin_refine_turn` /
    // `begin_generate_run` check again atomically. `generating` without a
    // tracked agent is the moment between the status flip and `start_agent`.
    ensure_can_answer(
        &spec.stage,
        agent_running || spec.status == SpecStatus::Generating,
    )?;

    if spec.stage != SpecStage::Refine {
        return spec_runs::start_generate(state, id, Some(message)).await.map(drop);
    }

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

    let setup = prepare_spec_run(state, &spec).await?;
    let attachments = load_refine_attachments(state, id).await?;

    // Everything slow is done: claim the turn and save the answer in one
    // transaction (refused if the stage or status changed meanwhile, e.g.
    // a confirm or a second answer). The prompt (pure, no I/O) is built from
    // the conversation exactly as stored.
    let started = begin_refine_turn(state, id, Some(message)).await?;
    state.sse_emitter.store_event(id, user_chat_event).await;

    let run = refine_runner_options(state, &started.spec, setup, &attachments);
    start_spec_agent(state, id, started.previous_status, run).await
}

/// PUT /api/specs/:id/brief - Store the user's edit of the proposed brief (body
/// `{ "brief": string }`) without confirming it (see
/// `spec_service::save_brief`). Returns the spec.
async fn save_brief(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<SaveBriefBody>,
) -> Result<Json<Spec>, AppError> {
    info!(id = %id, "PUT /specs/:id/brief");

    let spec_id = id.clone();
    let brief = body.brief.unwrap_or_default();
    let spec = state
        .db
        .call(move |conn| spec_service::save_brief(conn, &spec_id, &brief))
        .await?;

    state
        .data_emitter
        .emit_change("spec", "updated", Some(&id));

    Ok(Json(spec))
}

/// POST /api/specs/:id/confirm-brief - Confirm the proposed brief (body
/// `{ "brief": string | null }`: the user's edit, or `null` to keep the
/// stored text), move the spec to stage `generate` and start generating.
///
/// Refused while an earlier agent of the spec is still tracked, like
/// `/generate`. The run's agent and workspace are resolved first, so an agent
/// that cannot run refuses the confirm and nothing changes. Once confirmed,
/// the confirm stands: if the generate run then fails to start,
/// [`start_spec_agent`] puts the reason in the spec's log and the response is
/// still the spec as stored (Retry starts generate again). A claim refused
/// after the confirm (another request changed the spec first: a run started,
/// or the brief was reopened) or a database error is only logged here. A dropped
/// request loses nothing (see [`refine_spec`]).
async fn confirm_brief(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<ConfirmBriefBody>,
) -> Result<Json<Spec>, AppError> {
    info!(id = %id, "POST /specs/:id/confirm-brief");

    tasks::detached("Starting the run", async move { confirm_and_generate(&state, &id, body.brief).await })
        .await
        .map(Json)
}

/// The work of [`confirm_brief`].
async fn confirm_and_generate(state: &AppState, id: &str, edited: Option<String>) -> Result<Spec, AppError> {
    let spec_id = id.to_string();
    let spec = state
        .db
        .call(move |conn| spec_service::get_spec_by_id(conn, &spec_id))
        .await?;
    // Like `/generate`: `start_agent` would refuse only after the confirm and
    // the claim, leaving the spec `generating` with no agent.
    spec_runs::ensure_no_tracked_agent(state, id).await?;
    let setup = prepare_spec_run(state, &spec).await?;

    let spec_id = id.to_string();
    let confirmed = state
        .db
        .call(move |conn| spec_service::confirm_brief(conn, &spec_id, edited.as_deref()))
        .await?;

    let spec = match spec_runs::launch_generate(state, id, setup, None).await {
        Ok(spec) => spec,
        Err(e) => {
            warn!(id = %id, error = %e, "Could not start generate after the brief was confirmed");
            let spec_id = id.to_string();
            state
                .db
                .call(move |conn| spec_service::get_spec_by_id(conn, &spec_id))
                .await
                .unwrap_or(confirmed)
        }
    };

    state
        .data_emitter
        .emit_change("spec", "updated", Some(id));

    Ok(spec)
}

/// POST /api/specs/:id/reopen-brief - Take a confirmed brief back to the
/// refine stage so the user can change it.
async fn reopen_brief(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Spec>, AppError> {
    info!(id = %id, "POST /specs/:id/reopen-brief");

    let spec_id = id.clone();
    let spec = state
        .db
        .call(move |conn| spec_service::reopen_brief(conn, &spec_id))
        .await?;

    state
        .data_emitter
        .emit_change("spec", "updated", Some(&id));

    Ok(Json(spec))
}

/// POST /api/specs/:id/generate - Start a generate run (the first after a
/// confirm whose start failed, or a retry). A pending adjustment, the user's
/// last message, is applied.
async fn generate_spec(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    info!(id = %id, "POST /specs/:id/generate");

    tasks::detached("Starting the run", async move { spec_runs::start_generate(&state, &id, None).await }).await?;

    Ok(Json(json!({ "status": "generating" })))
}

/// POST /api/specs/:id/validate - Start a validate run over the current spec
/// and tasks (a retry, or "Validate again" after the user edited the spec).
async fn validate_spec(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    info!(id = %id, "POST /specs/:id/validate");

    tasks::detached("Starting the run", async move { spec_runs::start_validate(&state, &id).await }).await?;

    Ok(Json(json!({ "status": "generating" })))
}

/// POST /api/specs/:id/override-validation - "Send anyway": record that the
/// user accepts the open gaps of the current validation.
async fn override_validation(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Spec>, AppError> {
    info!(id = %id, "POST /specs/:id/override-validation");

    let spec_id = id.clone();
    let spec = state
        .db
        .call(move |conn| spec_service::record_validation_override(conn, &spec_id))
        .await?;

    state
        .data_emitter
        .emit_change("spec", "updated", Some(&id));

    Ok(Json(spec))
}

/// POST /api/specs/:id/cancel - Cancel the spec's agent run.
///
/// Only a `generating` spec can be cancelled. Returns 404 if the spec does not
/// exist and 409 if it is in any other status (e.g. the run just finished) or
/// closed; in those cases nothing else happens.
/// - Refine, generate or validate: sets status to cancelled atomically, then
///   cancels the running agent, and answers `{"status": "cancelled"}`.
/// - Sent: stops its chain, whatever of it runs, and answers
///   `{"status": "cancel_requested"}`. The spec changes when the agent is gone
///   ([`spec_chain::request_stop`]).
async fn cancel_spec(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, AppError> {
    info!(id = %id, "POST /specs/:id/cancel");

    // To its end even if this request is dropped, as when the page is reloaded:
    // the agent must be told.
    crate::routes::tasks::detached("Stopping the agent", async move {
        let spec_id = id.clone();
        let stage = state
            .db
            .call(move |conn| {
                let spec = spec_service::get_spec_by_id(conn, &spec_id)?;
                if spec.stage == SpecStage::Closed {
                    return Err(AppError::Conflict("The spec is closed: no agent runs for it.".to_string()));
                }
                if spec.stage == SpecStage::Sent || spec_service::cancel_if_generating(conn, &spec_id)? {
                    return Ok(spec.stage);
                }
                Err(AppError::Conflict(format!(
                    "Spec is not generating (status: {})",
                    spec.status
                )))
            })
            .await?;
        if stage == SpecStage::Sent {
            spec_chain::request_stop(&state, &id).await?;
            return Ok(Json(json!({ "status": "cancel_requested" })));
        }

        // Cancel the running agent if any. A spec left `generating` by a killed
        // server has no agent; it is still cancelled, so the error is ignored.
        let _ = state.agent_service.cancel_agent(&id).await;

        // Emit SSE events
        state
            .sse_emitter
            .emit_error(&id, "Agent run canceled by user")
            .await;
        state.sse_emitter.emit_status(&id, "cancelled").await;

        state
            .data_emitter
            .emit_change("spec", "updated", Some(&id));

        Ok(Json(json!({ "status": "cancelled" })))
    })
    .await
}

/// GET /api/specs/:id/logs - SSE stream of spec log events.
///
/// Follows the same pattern as task_logs_stream in tasks.rs:
/// 1. Replays the latest run's events (logs, chat messages, tool activity):
///    those after the last `status: generating` (see [`latest_run_start`]),
///    or the whole history when no run start is stored
/// 2. Sends current spec status
/// 3. If terminal, sends terminal event (for a failed or cancelled spec, the
///    last run's own error: see [`terminal_error_message`]); otherwise streams
///    live events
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

    // Read before the history is filtered: the replay drops stored errors.
    let failure_message = spec_opt
        .as_ref()
        .filter(|s| matches!(s.status, SpecStatus::Failed | SpecStatus::Cancelled))
        .map(|s| terminal_error_message(&history, &s.status));

    // 3. Subscribe to new events
    let rx = state.sse_emitter.subscribe(&id).await;

    // Build replay events: only the latest run's (the log shows the current
    // run, not the spec's whole history), and no terminal events.
    let replay_from = latest_run_start(&history).map_or(0, |start| start + 1);
    let mut replay_events: Vec<Result<Event, Infallible>> = history
        .into_iter()
        .skip(replay_from)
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
                        "message": ready_complete_message(&spec.stage)
                    }))
                    .unwrap_or_default();
                    replay_events.push(Ok(Event::default().event("complete").data(data)));
                }
                Some("failed") | Some("cancelled") => {
                    let data = serde_json::to_string(&json!({ "message": failure_message }))
                        .unwrap_or_default();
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

/// What every spec run needs, resolved before anything changes, so a failed
/// lookup leaves the spec as it was.
pub(crate) struct SpecRunSetup {
    agent_type: AgentType,
    model: Option<String>,
    effort: Option<String>,
    workspace_path: PathBuf,
    pub(crate) repo_context: Option<String>,
    /// What the run reads, e.g. `Reading main at 1a2b3c4.`. `None` when it
    /// reads the checkout, which a warning says.
    reading: Option<String>,
    /// Stored model/effort values that were dropped, and why the run reads the
    /// checkout. Shown in the log right after the run's `status: generating`
    /// (see [`start_spec_agent`]): the log replay starts there, so an earlier
    /// warning would be hidden.
    warnings: Vec<String>,
    /// The spec's planning directory, locked until the agent has started.
    plan_dir: Option<PlanDir>,
}

/// A spec run ready to start: the agent's options, what to show in the run's
/// log, and the lock on the directory it reads (see [`SpecRunSetup`]).
pub(crate) struct SpecRun {
    pub(crate) runner_options: RunnerOptions,
    pub(crate) reading: Option<String>,
    pub(crate) warnings: Vec<String>,
    pub(crate) plan_dir: Option<PlanDir>,
}

impl SpecRunSetup {
    /// The workspace as the prompts show it.
    pub(crate) fn workspace(&self) -> Workspace<'_> {
        Workspace { path: self.workspace_path.to_str().unwrap_or(""), temporary: self.reading.is_some() }
    }
}

/// Resolves the agent, model/effort and workspace for a spec run. Only agents
/// that run read-only may run a spec; stale model/effort values the detected
/// agent no longer offers are dropped (with a warning in the spec log).
///
/// The run reads the commit its implementation would start from, in the spec's
/// own planning directory (see [`prepare_plan_dir`]), never what the checkout
/// happens to have. If that can't be, the run reads the checkout, and a warning
/// says so and why.
pub(crate) async fn prepare_spec_run(state: &AppState, spec: &Spec) -> Result<SpecRunSetup, AppError> {
    let agent_type = spec_agent_type(spec.agent_type.as_deref())?;

    let config = agent_validation::resolve_agent_config(
        state,
        &agent_type,
        spec.agent_model.as_deref(),
        spec.agent_effort.as_deref(),
    )
    .await?;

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

    let checkout = repo_service::get_repo_local_path(&repo).ok_or_else(|| {
        AppError::Validation(format!(
            "Repository path not found for repo: {}",
            repo.url
        ))
    })?;

    let mut warnings = config.warnings;
    let branch = &repo.default_branch;
    let (plan_dir, source) = prepare_plan_dir(state, &spec.id, &checkout, branch).await?;
    let (workspace_path, reading) = match source {
        Ok(source) => {
            let commit = checkout_git::short_sha(&source.commit);
            (source.cwd, Some(format!("Reading {branch} at {commit}.")))
        }
        Err(reason) => {
            warnings.push(format!("This run reads the checkout as it is now, not {branch}: {reason}"));
            (checkout, None)
        }
    };

    Ok(SpecRunSetup {
        agent_type,
        model: config.model,
        effort: config.effort,
        workspace_path,
        repo_context: build_repo_context(&repo),
        reading,
        warnings,
        plan_dir,
    })
}

/// Locks the spec's planning directory and puts in it the commit that `branch`,
/// the repository's default branch, is at now. The inner error is why it can't,
/// for the user.
///
/// Refuses the run, with the directory untouched, while the spec has another one
/// or is no longer planned. A run keeps the lock from here until its agent is
/// tracked, so no other request can move the directory under that agent: here
/// it waits for the lock, and then finds the run. A dropped request must not stop
/// this half way (see [`refine_spec`]): git would go on writing a directory that
/// nobody holds.
async fn prepare_plan_dir(
    state: &AppState,
    spec_id: &str,
    checkout: &FsPath,
    branch: &str,
) -> Result<(Option<PlanDir>, Result<PlanSource, String>), AppError> {
    let dir = match PlanDir::lock(&state.config.spec_worktrees_dir, spec_id).await {
        Ok(dir) => dir,
        Err(e) => return Ok((None, Err(user_text(e)))),
    };

    let id = spec_id.to_string();
    let now = state
        .db
        .call(move |conn| spec_service::get_spec_by_id(conn, &id))
        .await?;
    if !spec_service::is_planned(&now.stage) {
        return Err(AppError::Conflict(format!(
            "The spec is no longer being planned (stage: {}). Reload it.",
            now.stage
        )));
    }
    if now.status == SpecStatus::Generating {
        return Err(AppError::Conflict(spec_service::AGENT_STILL_RUNNING.to_string()));
    }
    spec_runs::ensure_no_tracked_agent(state, spec_id).await?;

    let source = dir.checkout(checkout, branch).await.map_err(user_text);
    Ok((Some(dir), source))
}

/// An error's message as the user reads it, without the kind of error.
fn user_text(e: AppError) -> String {
    match e {
        AppError::Validation(message) => message,
        AppError::Internal(inner) => inner.to_string(),
        other => other.to_string(),
    }
}

/// Runner options for a spec run. Spec agents are always CLIs (see
/// `ensure_spec_agent`) and always run read-only.
pub(crate) fn spec_runner_options(
    id: &str,
    setup: SpecRunSetup,
    prompt: String,
    read_dirs: Vec<PathBuf>,
) -> SpecRun {
    SpecRun {
        runner_options: RunnerOptions::CLI(CLIRunnerOptions {
            entity_id: id.to_string(),
            agent_type: setup.agent_type,
            prompt,
            model: setup.model,
            effort: setup.effort,
            cwd: setup.workspace_path,
            env: std::collections::HashMap::new(),
            plan_only: true,
            read_dirs,
        }),
        reading: setup.reading,
        warnings: setup.warnings,
        plan_dir: setup.plan_dir,
    }
}

/// Runner options for one refine turn of `spec`, which must already hold the
/// conversation the turn answers.
fn refine_runner_options(
    state: &AppState,
    spec: &Spec,
    setup: SpecRunSetup,
    attachments: &RefineAttachments,
) -> SpecRun {
    let prompt = refine_stage_prompt(spec, attachments, setup.repo_context.as_deref(), setup.workspace());
    let read_dirs = refine_read_dirs(&state.config.spec_attachments_dir, &spec.id, attachments);
    spec_runner_options(&spec.id, setup, prompt, read_dirs)
}

/// Claims a refine turn (see `spec_service::begin_refine_turn`): one
/// transaction that re-checks stage and status, appends `answer` if given and
/// sets `generating`.
async fn begin_refine_turn(
    state: &AppState,
    id: &str,
    answer: Option<String>,
) -> Result<spec_service::StartedSpecRun, AppError> {
    let spec_id = id.to_string();
    state
        .db
        .call(move |conn| spec_service::begin_refine_turn(conn, &spec_id, answer.as_deref()))
        .await
}

/// Starts the agent of a spec already marked `generating` and tells its log
/// stream. If the start fails, the reason goes to the spec's log as an
/// `error` (after the run's `status: generating`, so the log stream replays it
/// as the run's failure reason after a reload), the spec is put back (see
/// [`restore_status_after_failed_start`]) and the start error is returned.
/// What the run reads and its warnings (dropped model/effort) are logged right
/// after the `generating` status, inside the run the log replays.
pub(crate) async fn start_spec_agent(
    state: &AppState,
    id: &str,
    previous: SpecStatus,
    run: SpecRun,
) -> Result<(), AppError> {
    // Until the agent is tracked (or the spec put back), when this returns.
    let _plan_dir = run.plan_dir;
    state.sse_emitter.emit_status(id, "generating").await;
    if let Some(reading) = &run.reading {
        state.sse_emitter.emit_log(id, "info", reading, None).await;
    }
    for warning in &run.warnings {
        tracing::warn!(spec_id = %id, "{warning}");
        state.sse_emitter.emit_log(id, "warn", warning, None).await;
    }

    if let Err(e) = state
        .agent_service
        .start_agent(AgentEntityContext::Spec { spec_id: id.to_string() }, run.runner_options)
        .await
    {
        state
            .sse_emitter
            .emit_error(id, &format!("Could not start the agent: {e}"))
            .await;
        restore_status_after_failed_start(state, id, previous).await;
        return Err(e);
    }

    state.data_emitter.emit_change("spec", "updated", Some(id));
    Ok(())
}

/// Whether the user may send a message to the spec agent now. Only the
/// refine, generate and validate stages take messages, and only once the
/// agent has finished its run (`agent_running`: tracked, or the spec is
/// `generating`): the CLIs that read the prompt from stdin until EOF would
/// never see a message sent mid-run, so the message starts the next run.
fn ensure_can_answer(stage: &SpecStage, agent_running: bool) -> Result<(), AppError> {
    match stage {
        SpecStage::Refine if agent_running => {
            Err(AppError::Conflict(spec_service::AGENT_STILL_THINKING.to_string()))
        }
        SpecStage::Generate | SpecStage::Validate if agent_running => {
            Err(AppError::Conflict(spec_service::AGENT_STILL_RUNNING.to_string()))
        }
        SpecStage::Refine | SpecStage::Generate | SpecStage::Validate => Ok(()),
        other => Err(AppError::Validation(format!(
            "This spec no longer takes messages (stage: {other})."
        ))),
    }
}

/// Refuses a PATCH of a sent or closed spec that sets any field but the
/// title: its tasks were made from the rest (the spec text, the tasks, the
/// brief, the agent), so it is frozen, fields added later included.
fn ensure_sent_spec_edit(input: &UpdateSpecInput) -> Result<(), AppError> {
    let title_only = UpdateSpecInput { title: input.title.clone(), ..Default::default() };
    if *input != title_only {
        return Err(AppError::Conflict(
            "Coding has started for this spec: only its title can change.".to_string(),
        ));
    }
    Ok(())
}

/// Text of the synthetic `complete` event the log stream sends for a `ready`
/// spec: a refine spec is waiting for the user, a generate or validate run
/// finished, a legacy one was approved.
fn ready_complete_message(stage: &SpecStage) -> &'static str {
    match stage {
        SpecStage::Refine => "Waiting for your answer",
        SpecStage::Generate | SpecStage::Validate => "Run finished",
        _ => "Spec approved and task created",
    }
}

/// Index of the last `status: generating` event in a spec's history: where
/// its latest run started. `None` when no run start is stored.
fn latest_run_start(history: &[SSEEvent]) -> Option<usize> {
    history.iter().rposition(|e| {
        e.event_type == SSEEventType::Status && e.data["status"] == "generating"
    })
}

/// Text of the `error` event the log stream ends with for a `failed` or
/// `cancelled` spec: the message of the last `error` stored after the last
/// `status: generating` (the latest run's start, see [`latest_run_start`]),
/// so an earlier run's error is never reused. Without one, stage-neutral text
/// for the status.
fn terminal_error_message(history: &[SSEEvent], status: &SpecStatus) -> String {
    latest_run_start(history)
        .and_then(|start| {
            history[start + 1..]
                .iter()
                .rev()
                .find(|e| e.event_type == SSEEventType::Error)
                .and_then(|e| e.data["message"].as_str())
        })
        .map(str::to_string)
        .unwrap_or_else(|| {
            match status {
                SpecStatus::Cancelled => "Agent run canceled by user",
                _ => "Agent run failed",
            }
            .to_string()
        })
}

/// A spec's attachments as one refine turn receives them.
#[derive(Debug, Default, PartialEq)]
struct RefineAttachments {
    /// `(filename, content)` of text attachments inlined in the prompt.
    text: Vec<(String, String)>,
    /// `(filename, absolute path)` of attachments the agent reads itself.
    files: Vec<(String, String)>,
}

/// Attachment types whose content is inlined in the refine prompt.
const INLINE_TEXT_EXTENSIONS: [&str; 4] = ["md", "txt", "html", "htm"];

fn is_inline_text(filename: &str) -> bool {
    filename
        .rsplit_once('.')
        .is_some_and(|(_, ext)| INLINE_TEXT_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
}

/// Splits attachments (in creation order) into inlined text and paths for the
/// agent to read. Text files (read with `read`, lossy UTF-8) are inlined until
/// the next one would push the total past `MAX_INLINE_TEXT_BYTES`; from then
/// on text files go by path, like every image and PDF. A text file that cannot
/// be read is skipped with a warning rather than failing the run.
fn split_refine_attachments<F>(attachments: &[SpecAttachment], read: F) -> RefineAttachments
where
    F: Fn(&str) -> std::io::Result<Vec<u8>>,
{
    let mut out = RefineAttachments::default();
    let mut inlined_bytes = 0usize;
    let mut inlining = true;

    for a in attachments {
        let by_path = (a.filename.clone(), a.stored_path.clone());
        if !inlining || !is_inline_text(&a.filename) {
            out.files.push(by_path);
            continue;
        }
        let content = match read(&a.stored_path) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(e) => {
                warn!(
                    spec_id = %a.spec_id,
                    attachment = %a.filename,
                    error = %e,
                    "Skipping an attachment the refine run could not read"
                );
                continue;
            }
        };
        if inlined_bytes + content.len() > MAX_INLINE_TEXT_BYTES {
            inlining = false;
            out.files.push(by_path);
            continue;
        }
        inlined_bytes += content.len();
        out.text.push((a.filename.clone(), content));
    }
    out
}

/// Lists a spec's attachments and reads the text ones (off the async runtime).
async fn load_refine_attachments(state: &AppState, spec_id: &str) -> Result<RefineAttachments, AppError> {
    let id = spec_id.to_string();
    let attachments = state
        .db
        .call(move |conn| spec_attachment_service::list_attachments(conn, &id))
        .await?;
    Ok(tokio::task::spawn_blocking(move || {
        split_refine_attachments(&attachments, |path| std::fs::read(path))
    })
    .await?)
}

/// Directories outside the repo a refine run may read: the spec's attachment
/// directory, and only when the prompt lists files there for the agent to
/// open (a spec without such files gets no extra directory, which also keeps
/// a never-created directory away from the CLIs' `--add-dir`).
fn refine_read_dirs(base_dir: &FsPath, spec_id: &str, attachments: &RefineAttachments) -> Vec<PathBuf> {
    if attachments.files.is_empty() {
        Vec::new()
    } else {
        vec![base_dir.join(spec_id)]
    }
}

/// The prompt for one refine turn: the request, attachments, conversation,
/// category state and current brief, all as stored on the spec.
fn refine_stage_prompt(
    spec: &Spec,
    attachments: &RefineAttachments,
    repo_context: Option<&str>,
    workspace: Workspace,
) -> String {
    let text: Vec<TextAttachment> = attachments
        .text
        .iter()
        .map(|(filename, content)| TextAttachment { filename, content })
        .collect();
    let files: Vec<FileAttachment> = attachments
        .files
        .iter()
        .map(|(filename, path)| FileAttachment { filename, path })
        .collect();
    build_refine_prompt(&RefinePromptInput {
        user_input: &spec.user_input,
        text_attachments: &text,
        file_attachments: &files,
        messages: &spec.refine_messages,
        brief_state: spec.brief_state.as_ref(),
        current_brief: spec.brief.as_deref(),
        repo_context,
        workspace,
    })
}

/// Undoes a `begin_*` claim (refine turn, generate or validate run) after
/// `start_agent` failed (see `spec_service::restore_after_failed_start`): the
/// spec becomes `failed`, so Retry re-runs it with the answer or adjustment
/// already stored; other stages go back to `previous`. If an agent is running
/// for the spec, a concurrent request started it and `generating` is
/// accurate, so nothing changes. Best effort: the caller returns the start
/// error either way.
async fn restore_status_after_failed_start(state: &AppState, id: &str, previous: SpecStatus) {
    if state.agent_service.is_running(id).await {
        return;
    }

    let spec_id = id.to_string();
    match state
        .db
        .call(move |conn| spec_service::restore_after_failed_start(conn, &spec_id, previous))
        .await
    {
        Ok(spec) => {
            state.sse_emitter.emit_status(id, spec.status.as_str()).await;
            state.data_emitter.emit_change("spec", "updated", Some(id));
        }
        Err(e) => {
            warn!(spec_id = %id, error = %e, "Failed to restore spec status after the agent failed to start");
        }
    }
}

/// The agent a spec run uses (and its implement chain's runs, see
/// `spec_chain`): the spec's own agent if it may run specs read-only, Claude
/// Code when the spec has none. Anything else is a validation error, never a
/// silent switch to another agent.
pub(crate) fn spec_agent_type(agent_type: Option<&str>) -> Result<AgentType, AppError> {
    ensure_spec_agent(agent_type)?;
    match agent_type {
        Some(agent) => agent.parse::<AgentType>().map_err(AppError::Validation),
        None => Ok(AgentType::ClaudeCode),
    }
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
            generated_tasks: Vec::new(),
            generate_messages: Vec::new(),
            validation: None,
            validation_override: None,
            branch_name: None,
            base_branch: None,
            base_commit: None,
            pr_task_id: None,
        }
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

    // ------------------------------------------------------------------------
    // Refine stage
    // ------------------------------------------------------------------------

    use crate::agent::sdd_prompts::MAX_INLINE_TEXT_BYTES;
    use crate::models::sdd::{
        BriefCategories, BriefState, CategoryState, RefineMessage, RefineRole, SpecAttachment,
    };
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};

    #[test]
    fn ensure_can_answer_rejects_an_answer_while_the_refine_agent_runs() {
        match ensure_can_answer(&SpecStage::Refine, true) {
            Err(AppError::Conflict(msg)) => assert_eq!(
                msg,
                "The agent is still thinking. Wait for its question before answering."
            ),
            other => panic!("expected a conflict, got {other:?}"),
        }
        assert!(ensure_can_answer(&SpecStage::Refine, false).is_ok());
    }

    #[test]
    fn ensure_can_answer_waits_for_a_generate_or_validate_run_to_finish() {
        for stage in [SpecStage::Generate, SpecStage::Validate] {
            match ensure_can_answer(&stage, true) {
                Err(AppError::Conflict(msg)) => assert_eq!(
                    msg,
                    "The agent is still running for this spec. Wait for it to finish.",
                    "{stage}"
                ),
                other => panic!("{stage}: expected a conflict, got {other:?}"),
            }
            assert!(ensure_can_answer(&stage, false).is_ok(), "{stage}");
        }
    }

    #[test]
    fn ensure_can_answer_refuses_messages_past_validate() {
        for stage in [SpecStage::Sent, SpecStage::Closed] {
            for running in [true, false] {
                match ensure_can_answer(&stage, running) {
                    Err(AppError::Validation(msg)) => assert_eq!(
                        msg,
                        format!("This spec no longer takes messages (stage: {stage}).")
                    ),
                    other => panic!("{stage}: expected a validation error, got {other:?}"),
                }
            }
        }
    }

    #[test]
    fn ready_message_depends_on_the_stage() {
        assert_eq!(ready_complete_message(&SpecStage::Refine), "Waiting for your answer");
        assert_eq!(ready_complete_message(&SpecStage::Generate), "Run finished");
        assert_eq!(ready_complete_message(&SpecStage::Validate), "Run finished");
        assert_eq!(ready_complete_message(&SpecStage::Sent), "Spec approved and task created");
    }

    #[test]
    fn terminal_error_message_takes_only_the_latest_runs_error() {
        let status = |s: &str| SSEEvent { event_type: SSEEventType::Status, data: json!({ "status": s }) };
        let error = |m: &str| SSEEvent { event_type: SSEEventType::Error, data: json!({ "message": m }) };

        // The last error after the latest start wins.
        let history = [status("generating"), error("FIRST"), error("LAST"), status("failed")];
        assert_eq!(terminal_error_message(&history, &SpecStatus::Failed), "LAST");

        // Errors before the latest start belong to an earlier run.
        let history = [error("OLD"), status("generating"), status("cancelled")];
        assert_eq!(
            terminal_error_message(&history, &SpecStatus::Cancelled),
            "Agent run canceled by user"
        );

        // No stored run start: no error can be tied to the latest run.
        let history = [error("UNTIED"), status("failed")];
        assert_eq!(terminal_error_message(&history, &SpecStatus::Failed), "Agent run failed");
        assert_eq!(terminal_error_message(&[], &SpecStatus::Failed), "Agent run failed");
    }

    fn attachment(filename: &str, path: &str) -> SpecAttachment {
        SpecAttachment {
            id: format!("id-{filename}"),
            spec_id: "spec-1".into(),
            filename: filename.into(),
            mime_type: String::new(),
            size_bytes: 0,
            created_at: String::new(),
            stored_path: path.into(),
        }
    }

    /// A reader over in-memory files; any other path fails to read.
    fn reader(files: &[(&str, Vec<u8>)]) -> impl Fn(&str) -> std::io::Result<Vec<u8>> {
        let files: HashMap<String, Vec<u8>> =
            files.iter().map(|(p, b)| (p.to_string(), b.clone())).collect();
        move |path| {
            files
                .get(path)
                .cloned()
                .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "gone"))
        }
    }

    fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn text_attachments_are_inlined_and_images_and_pdfs_go_by_path() {
        let atts = [
            attachment("notes.md", "/att/a-notes.md"),
            attachment("wire.PNG", "/att/b-wire.PNG"),
            attachment("page.HTM", "/att/c-page.HTM"),
            attachment("spec.pdf", "/att/d-spec.pdf"),
            attachment("photo.jpeg", "/att/e-photo.jpeg"),
            attachment("todo.txt", "/att/f-todo.txt"),
            attachment("site.html", "/att/g-site.html"),
        ];
        let read = reader(&[
            ("/att/a-notes.md", b"# Notes".to_vec()),
            ("/att/c-page.HTM", b"<p>hi</p>".to_vec()),
            // Invalid UTF-8 is read lossily, not rejected.
            ("/att/f-todo.txt", vec![b'o', b'k', 0xFF]),
            ("/att/g-site.html", b"<b>x</b>".to_vec()),
        ]);

        let got = split_refine_attachments(&atts, read);

        assert_eq!(
            got.text,
            pairs(&[
                ("notes.md", "# Notes"),
                ("page.HTM", "<p>hi</p>"),
                ("todo.txt", "ok\u{FFFD}"),
                ("site.html", "<b>x</b>"),
            ])
        );
        assert_eq!(
            got.files,
            pairs(&[
                ("wire.PNG", "/att/b-wire.PNG"),
                ("spec.pdf", "/att/d-spec.pdf"),
                ("photo.jpeg", "/att/e-photo.jpeg"),
            ])
        );
    }

    #[test]
    fn text_past_the_inline_budget_goes_by_path_in_creation_order() {
        let half = MAX_INLINE_TEXT_BYTES / 2;
        let atts = [
            attachment("a.md", "/att/a.md"),
            attachment("b.md", "/att/b.md"),
            attachment("c.txt", "/att/c.txt"),
            attachment("d.txt", "/att/d.txt"),
        ];
        let read = reader(&[
            ("/att/a.md", vec![b'a'; half]),
            ("/att/b.md", vec![b'b'; half]),
            // Would push the total one byte over the budget.
            ("/att/c.txt", vec![b'c'; 1]),
            // Small enough to fit, but inlining stopped at the first overflow.
            ("/att/d.txt", Vec::new()),
        ]);

        let got = split_refine_attachments(&atts, read);

        let inlined: Vec<&str> = got.text.iter().map(|(f, _)| f.as_str()).collect();
        assert_eq!(inlined, vec!["a.md", "b.md"]);
        assert_eq!(got.text.iter().map(|(_, c)| c.len()).sum::<usize>(), MAX_INLINE_TEXT_BYTES);
        assert_eq!(got.files, pairs(&[("c.txt", "/att/c.txt"), ("d.txt", "/att/d.txt")]));
    }

    #[test]
    fn an_unreadable_text_attachment_is_skipped() {
        let atts = [attachment("gone.md", "/att/gone.md"), attachment("ok.md", "/att/ok.md")];
        let got = split_refine_attachments(&atts, reader(&[("/att/ok.md", b"fine".to_vec())]));
        assert_eq!(got.text, pairs(&[("ok.md", "fine")]));
        assert!(got.files.is_empty());
    }

    #[test]
    fn refine_read_dirs_grants_the_spec_dir_only_when_the_agent_must_read_files() {
        let base = Path::new("/data/spec-attachments");
        let mut atts = RefineAttachments::default();
        atts.text.push(("notes.md".into(), "x".into()));
        assert!(refine_read_dirs(base, "spec-1", &atts).is_empty());

        atts.files.push(("wire.png".into(), "/data/spec-attachments/spec-1/a-wire.png".into()));
        assert_eq!(
            refine_read_dirs(base, "spec-1", &atts),
            vec![PathBuf::from("/data/spec-attachments").join("spec-1")]
        );
    }

    #[test]
    fn refine_stage_prompt_carries_the_conversation_state_brief_and_attachments() {
        let mut s = spec(Some("LEGACY DRAFT"), None);
        s.user_input = "Email alerts for failed runs".into();
        s.refine_messages = vec![
            RefineMessage { role: RefineRole::Agent, content: "Which provider?".into(), at: "t".into() },
            RefineMessage { role: RefineRole::User, content: "The one we use for resets".into(), at: "t".into() },
        ];
        s.brief_state = Some(BriefState {
            categories: BriefCategories {
                problem: CategoryState::Clear,
                user: CategoryState::Clear,
                done_criteria: CategoryState::Ambiguous,
                out_of_scope: CategoryState::Missing,
                constraints: CategoryState::Clear,
                ui_flow: CategoryState::Clear,
            },
            security_findings: vec![],
        });
        s.brief = Some("# Email alerts\n\n## Problem\nUsers miss failures.".into());
        let atts = RefineAttachments {
            text: pairs(&[("notes.md", "NOTE BODY")]),
            files: pairs(&[("wire.png", "C:/data/spec-attachments/spec-1/a-wire.png")]),
        };

        let repo = Workspace { path: "C:/repo", temporary: false };
        let prompt = refine_stage_prompt(&s, &atts, Some("## Repository: demo"), repo);

        for needle in [
            "Email alerts for failed runs",
            "Which provider?",
            "The one we use for resets",
            "\"done_criteria\": \"ambiguous\"",
            "Users miss failures.",
            "notes.md",
            "NOTE BODY",
            "C:/data/spec-attachments/spec-1/a-wire.png",
            "## Repository: demo",
            "`C:/repo`",
            "---REFINE_STATE_START---",
        ] {
            assert!(prompt.contains(needle), "missing {needle}");
        }
        // The refine prompt replaces the legacy spec prompt entirely.
        assert!(!prompt.contains("LEGACY DRAFT"));
    }
}
