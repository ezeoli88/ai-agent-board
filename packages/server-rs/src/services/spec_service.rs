//! Spec service for managing spec agent specifications.
//!
//! Uses the `specs` table (created in migration 12).
//! Functions take `&Connection` as first arg and return `Result<T, AppError>`.

use rusqlite::{Connection, Row};
use tracing::{debug, info, warn};

use crate::agent::sdd_output::RefineResult;
use crate::db::Database;
use crate::error::AppError;
use crate::models::sdd::{
    BriefState, GeneratedTask, RefineMessage, RefineRole, SpecStage, Validation, ValidationOverride,
};
use crate::models::spec::{CreateSpecInput, Spec, SpecStatus, UpdateSpecInput};
use crate::services::task_event_service::{self, PersistEvent};
use crate::utils::{SSEEvent, SSEEventType};

// ============================================================================
// Column list
// ============================================================================

const SPEC_COLUMNS: &str = "\
    id, repository_id, title, user_input, draft_spec, final_spec, \
    agent_type, agent_model, status, task_id, created_at, updated_at, approved_at, \
    agent_effort, stage, brief, brief_state, brief_confirmed_at, refine_messages, \
    generated_tasks, generate_messages, validation, validation_override";

// ============================================================================
// Helpers
// ============================================================================

/// Maps a `rusqlite::Row` (from a SELECT with `SPEC_COLUMNS` order) to a [`Spec`].
///
/// Column order must match `SPEC_COLUMNS`:
///   0:id, 1:repository_id, 2:title, 3:user_input, 4:draft_spec, 5:final_spec,
///   6:agent_type, 7:agent_model, 8:status, 9:task_id, 10:created_at,
///   11:updated_at, 12:approved_at, 13:agent_effort, 14:stage, 15:brief,
///   16:brief_state, 17:brief_confirmed_at, 18:refine_messages, 19:generated_tasks,
///   20:generate_messages, 21:validation, 22:validation_override
fn row_to_spec(row: &Row) -> Result<Spec, rusqlite::Error> {
    let status_str: String = row.get(8)?;
    let status: SpecStatus = status_str.parse().map_err(|e: String| {
        rusqlite::Error::FromSqlConversionFailure(
            8,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
        )
    })?;

    let stage_str: String = row.get(14)?;
    let stage: SpecStage = stage_str.parse().map_err(|e: String| {
        rusqlite::Error::FromSqlConversionFailure(
            14,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
        )
    })?;
    let brief_state: Option<BriefState> = parse_json_column(row, 16)?;
    let refine_messages: Vec<RefineMessage> = parse_json_column(row, 18)?.unwrap_or_default();
    let generated_tasks: Vec<GeneratedTask> = parse_json_column(row, 19)?.unwrap_or_default();
    let generate_messages: Vec<RefineMessage> = parse_json_column(row, 20)?.unwrap_or_default();
    let validation: Option<Validation> = parse_json_column(row, 21)?;
    let validation_override: Option<ValidationOverride> = parse_json_column(row, 22)?;

    Ok(Spec {
        id: row.get(0)?,
        repository_id: row.get(1)?,
        title: row.get(2)?,
        user_input: row.get(3)?,
        draft_spec: row.get(4)?,
        final_spec: row.get(5)?,
        agent_type: row.get(6)?,
        agent_model: row.get(7)?,
        agent_effort: row.get(13)?,
        status,
        task_id: row.get(9)?,
        created_at: row.get(10)?,
        updated_at: row.get(11)?,
        approved_at: row.get(12)?,
        stage,
        brief: row.get(15)?,
        brief_state,
        brief_confirmed_at: row.get(17)?,
        refine_messages,
        generated_tasks,
        generate_messages,
        validation,
        validation_override,
    })
}

/// Reads a nullable JSON text column. `NULL` or blank -> `None`; invalid JSON
/// -> `FromSqlConversionFailure`.
fn parse_json_column<T: serde::de::DeserializeOwned>(
    row: &Row,
    idx: usize,
) -> Result<Option<T>, rusqlite::Error> {
    let raw: Option<String> = row.get(idx)?;
    match raw.as_deref().map(str::trim) {
        None | Some("") => Ok(None),
        Some(json) => serde_json::from_str(json).map(Some).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(idx, rusqlite::types::Type::Text, Box::new(e))
        }),
    }
}

// ============================================================================
// Service Functions
// ============================================================================

/// Creates a new spec with the given input.
///
/// Title defaults to the first 100 characters of `user_input` if not provided.
pub fn create_spec(
    conn: &Connection,
    input: &CreateSpecInput,
) -> Result<Spec, AppError> {
    let id = uuid::Uuid::new_v4().to_string();
    let now = chrono::Utc::now().to_rfc3339();

    let title = if let Some(ref t) = input.title {
        if !t.is_empty() {
            t.clone()
        } else {
            default_title_from_input(&input.user_input)
        }
    } else {
        default_title_from_input(&input.user_input)
    };

    info!(
        id = %id,
        title = %title,
        repository_id = %input.repository_id,
        "Creating spec"
    );

    conn.execute(
        "INSERT INTO specs (
            id, repository_id, title, user_input, agent_type, agent_model,
            status, created_at, updated_at, agent_effort
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        rusqlite::params![
            id,
            input.repository_id,
            title,
            input.user_input,
            input.agent_type.as_deref(),
            input.agent_model.as_deref(),
            SpecStatus::Draft.as_str(),
            now,
            now,
            input.agent_effort.as_deref(),
        ],
    )
    .map_err(AppError::Database)?;

    let spec = get_spec_by_id(conn, &id)?;
    info!(id = %id, "Spec created successfully");
    Ok(spec)
}

/// Retrieves all specs, ordered by creation date (newest first).
///
/// If `repository_id` is `Some`, filters specs by `repository_id`.
pub fn get_all_specs(
    conn: &Connection,
    repository_id: Option<&str>,
) -> Result<Vec<Spec>, AppError> {
    debug!(repository_id = repository_id, "Fetching all specs");

    let (sql, params): (String, Vec<Box<dyn rusqlite::types::ToSql>>) =
        if let Some(rid) = repository_id {
            (
                format!(
                    "SELECT {SPEC_COLUMNS} FROM specs WHERE repository_id = ?1 ORDER BY created_at DESC"
                ),
                vec![Box::new(rid.to_string())],
            )
        } else {
            (
                format!("SELECT {SPEC_COLUMNS} FROM specs ORDER BY created_at DESC"),
                vec![],
            )
        };

    let mut stmt = conn.prepare(&sql).map_err(AppError::Database)?;

    let param_refs: Vec<&dyn rusqlite::types::ToSql> =
        params.iter().map(|p| p.as_ref()).collect();

    let rows = stmt
        .query_map(param_refs.as_slice(), row_to_spec)
        .map_err(AppError::Database)?;

    let mut specs = Vec::new();
    for row in rows {
        specs.push(row.map_err(AppError::Database)?);
    }

    Ok(specs)
}

/// Retrieves a spec by its ID.
///
/// Returns `AppError::NotFound` if the spec does not exist.
pub fn get_spec_by_id(conn: &Connection, id: &str) -> Result<Spec, AppError> {
    debug!(id = id, "Fetching spec by ID");

    let sql = format!("SELECT {SPEC_COLUMNS} FROM specs WHERE id = ?1");
    conn.query_row(&sql, [id], row_to_spec)
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => {
                AppError::NotFound(format!("Spec not found: {id}"))
            }
            other => AppError::Database(other),
        })
}

/// Updates a spec with the given input.
///
/// Only fields that are `Some` in `input` are updated. The `updated_at` timestamp
/// is always set to the current time. Returns the updated spec.
///
/// Returns `AppError::NotFound` if the spec does not exist.
pub fn update_spec(
    conn: &Connection,
    id: &str,
    input: &UpdateSpecInput,
) -> Result<Spec, AppError> {
    info!(id = id, "Updating spec");

    // Verify the spec exists
    let _existing = get_spec_by_id(conn, id)?;

    // Build dynamic SET clauses
    let mut sets: Vec<String> = Vec::new();
    let mut values: Vec<Box<dyn rusqlite::types::ToSql>> = Vec::new();
    let mut idx = 1usize;

    // title: Option<String>
    if let Some(ref val) = input.title {
        sets.push(format!("title = ?{}", idx));
        values.push(Box::new(val.clone()));
        idx += 1;
    }

    // draft_spec: Option<Option<String>>
    if let Some(ref val) = input.draft_spec {
        sets.push(format!("draft_spec = ?{}", idx));
        values.push(Box::new(val.clone()));
        idx += 1;
    }

    // final_spec: Option<Option<String>>
    if let Some(ref val) = input.final_spec {
        sets.push(format!("final_spec = ?{}", idx));
        values.push(Box::new(val.clone()));
        idx += 1;
    }

    // status: Option<SpecStatus>
    if let Some(ref status) = input.status {
        sets.push(format!("status = ?{}", idx));
        values.push(Box::new(status.as_str().to_string()));
        idx += 1;
    }

    // task_id: Option<Option<String>>
    if let Some(ref val) = input.task_id {
        sets.push(format!("task_id = ?{}", idx));
        values.push(Box::new(val.clone()));
        idx += 1;
    }

    // approved_at: Option<Option<String>>
    if let Some(ref val) = input.approved_at {
        sets.push(format!("approved_at = ?{}", idx));
        values.push(Box::new(val.clone()));
        idx += 1;
    }

    // agent_type: Option<Option<String>>
    if let Some(ref val) = input.agent_type {
        sets.push(format!("agent_type = ?{}", idx));
        values.push(Box::new(val.clone()));
        idx += 1;
    }

    // agent_model: Option<Option<String>>
    if let Some(ref val) = input.agent_model {
        sets.push(format!("agent_model = ?{}", idx));
        values.push(Box::new(val.clone()));
        idx += 1;
    }

    // agent_effort: Option<Option<String>>
    if let Some(ref val) = input.agent_effort {
        sets.push(format!("agent_effort = ?{}", idx));
        values.push(Box::new(val.clone()));
        idx += 1;
    }

    // stage: Option<SpecStage>
    if let Some(stage) = input.stage {
        sets.push(format!("stage = ?{}", idx));
        values.push(Box::new(stage.as_str().to_string()));
        idx += 1;
    }

    // brief: Option<Option<String>>
    if let Some(ref val) = input.brief {
        sets.push(format!("brief = ?{}", idx));
        values.push(Box::new(val.clone()));
        idx += 1;
    }

    // brief_state: Option<Option<BriefState>> (JSON column)
    if let Some(ref val) = input.brief_state {
        let json = val
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| AppError::Internal(anyhow::anyhow!("serialize brief_state: {e}")))?;
        sets.push(format!("brief_state = ?{}", idx));
        values.push(Box::new(json));
        idx += 1;
    }

    // brief_confirmed_at: Option<Option<String>>
    if let Some(ref val) = input.brief_confirmed_at {
        sets.push(format!("brief_confirmed_at = ?{}", idx));
        values.push(Box::new(val.clone()));
        idx += 1;
    }

    // refine_messages: Option<Vec<RefineMessage>> (JSON column)
    if let Some(ref val) = input.refine_messages {
        let json = serde_json::to_string(val)
            .map_err(|e| AppError::Internal(anyhow::anyhow!("serialize refine_messages: {e}")))?;
        sets.push(format!("refine_messages = ?{}", idx));
        values.push(Box::new(json));
        idx += 1;
    }

    // generated_tasks: Option<Vec<GeneratedTask>> (JSON column)
    if let Some(ref val) = input.generated_tasks {
        let json = serde_json::to_string(val)
            .map_err(|e| AppError::Internal(anyhow::anyhow!("serialize generated_tasks: {e}")))?;
        sets.push(format!("generated_tasks = ?{}", idx));
        values.push(Box::new(json));
        idx += 1;
    }

    // generate_messages: Option<Vec<RefineMessage>> (JSON column)
    if let Some(ref val) = input.generate_messages {
        let json = serde_json::to_string(val)
            .map_err(|e| AppError::Internal(anyhow::anyhow!("serialize generate_messages: {e}")))?;
        sets.push(format!("generate_messages = ?{}", idx));
        values.push(Box::new(json));
        idx += 1;
    }

    // validation: Option<Option<Validation>> (JSON column)
    if let Some(ref val) = input.validation {
        let json = val
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| AppError::Internal(anyhow::anyhow!("serialize validation: {e}")))?;
        sets.push(format!("validation = ?{}", idx));
        values.push(Box::new(json));
        idx += 1;
    }

    // validation_override: Option<Option<ValidationOverride>> (JSON column)
    if let Some(ref val) = input.validation_override {
        let json = val
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| AppError::Internal(anyhow::anyhow!("serialize validation_override: {e}")))?;
        sets.push(format!("validation_override = ?{}", idx));
        values.push(Box::new(json));
        idx += 1;
    }

    if sets.is_empty() {
        // Nothing to update, return existing spec
        return get_spec_by_id(conn, id);
    }

    // Always update updated_at
    let now = chrono::Utc::now().to_rfc3339();
    sets.push(format!("updated_at = ?{}", idx));
    values.push(Box::new(now));
    idx += 1;

    let sql = format!(
        "UPDATE specs SET {} WHERE id = ?{}",
        sets.join(", "),
        idx
    );
    values.push(Box::new(id.to_string()));

    debug!(id = id, sql = %sql, "Executing UPDATE");

    let param_refs: Vec<&dyn rusqlite::types::ToSql> =
        values.iter().map(|p| p.as_ref()).collect();
    let changes = conn
        .execute(&sql, param_refs.as_slice())
        .map_err(AppError::Database)?;

    debug!(id = id, changes = changes, "Rows modified by UPDATE");

    if changes == 0 {
        warn!(id = id, "No rows modified by UPDATE - spec may not exist");
    }

    let updated_spec = get_spec_by_id(conn, id)?;
    info!(
        id = id,
        new_status = %updated_spec.status,
        updated_at = %updated_spec.updated_at,
        "Spec updated successfully"
    );

    Ok(updated_spec)
}

/// Deletes a spec by its ID.
///
/// Specs are disposable: once a task exists, its code is the source of truth.
/// A task created from the spec stays and only loses its link
/// (`tasks.spec_id`, whose foreign key would otherwise reject the delete).
/// Both happen in one transaction. Returns the IDs of the unlinked tasks so
/// the caller can tell clients they changed.
///
/// Returns `AppError::NotFound` if the spec didn't exist (nothing changes).
pub fn delete_spec(conn: &Connection, id: &str) -> Result<Vec<String>, AppError> {
    info!(id = id, "Deleting spec");

    let tx = conn.unchecked_transaction().map_err(AppError::Database)?;

    let unlinked_tasks: Vec<String> = {
        let mut stmt = tx
            .prepare("UPDATE tasks SET spec_id = NULL WHERE spec_id = ?1 RETURNING id")
            .map_err(AppError::Database)?;
        let rows = stmt
            .query_map([id], |row| row.get(0))
            .map_err(AppError::Database)?;
        rows.collect::<Result<_, _>>().map_err(AppError::Database)?
    };

    let changes = tx
        .execute("DELETE FROM specs WHERE id = ?1", [id])
        .map_err(AppError::Database)?;

    if changes == 0 {
        // Dropping `tx` rolls back.
        warn!(id = id, "Spec not found for deletion");
        return Err(AppError::NotFound(format!("Spec not found: {id}")));
    }

    tx.commit().map_err(AppError::Database)?;
    info!(id = id, unlinked_tasks = ?unlinked_tasks, "Spec deleted successfully");
    Ok(unlinked_tasks)
}

/// Deletes every spec of a repository, unlinking the tasks created from them
/// (see [`delete_spec`]), so the repository itself can be deleted:
/// `specs.repository_id` references it. Returns the IDs of the deleted specs,
/// so the caller can remove their attachment directories once the
/// transaction commits (the attachment rows go with the specs, the files do
/// not).
///
/// Part of a larger delete: run it in the caller's transaction.
pub fn delete_specs_for_repository(conn: &Connection, repository_id: &str) -> Result<Vec<String>, AppError> {
    conn.execute(
        "UPDATE tasks SET spec_id = NULL \
         WHERE spec_id IN (SELECT id FROM specs WHERE repository_id = ?1)",
        [repository_id],
    )
    .map_err(AppError::Database)?;
    delete_specs_returning_ids(conn, "DELETE FROM specs WHERE repository_id = ?1 RETURNING id", &[&repository_id])
}

/// Deletes every spec, unlinking all tasks created from one, so tasks and
/// repositories can be deleted next: `specs.task_id` and
/// `specs.repository_id` reference them. Returns the IDs of the deleted specs
/// (see [`delete_specs_for_repository`]).
///
/// Part of a larger delete: run it in the caller's transaction.
pub fn delete_all_specs(conn: &Connection) -> Result<Vec<String>, AppError> {
    conn.execute("UPDATE tasks SET spec_id = NULL WHERE spec_id IS NOT NULL", [])
        .map_err(AppError::Database)?;
    delete_specs_returning_ids(conn, "DELETE FROM specs RETURNING id", &[])
}

/// Runs a `DELETE … RETURNING id` on `specs` and collects the IDs.
fn delete_specs_returning_ids(
    conn: &Connection,
    sql: &str,
    params: &[&dyn rusqlite::types::ToSql],
) -> Result<Vec<String>, AppError> {
    let mut stmt = conn.prepare(sql).map_err(AppError::Database)?;
    let rows = stmt
        .query_map(params, |row| row.get(0))
        .map_err(AppError::Database)?;
    rows.collect::<Result<_, _>>().map_err(AppError::Database)
}

/// Marks a spec `cancelled`, but only if it is still `generating`, in one
/// guarded UPDATE so a cancel arriving after the run finished cannot
/// overwrite `ready` or `failed`. Returns whether the spec was cancelled
/// (`false` if it is in another status or does not exist).
pub fn cancel_if_generating(conn: &Connection, id: &str) -> Result<bool, AppError> {
    let changes = conn
        .execute(
            "UPDATE specs SET status = ?1, updated_at = datetime('now') WHERE id = ?2 AND status = ?3",
            rusqlite::params![SpecStatus::Cancelled.as_str(), id, SpecStatus::Generating.as_str()],
        )
        .map_err(AppError::Database)?;
    Ok(changes > 0)
}

/// Log message persisted for each spec whose run a restart interrupted.
pub const INTERRUPTED_RUN_MESSAGE: &str =
    "Spec agent run was interrupted (server restarted). Send feedback or refine to run it again.";

/// Resets every spec still `generating` to a status the user can retry from.
/// Called once at startup, before serving: no agent survives a restart, so a
/// `generating` spec was interrupted (crash, kill) and would otherwise show
/// "Generating" forever.
///
/// - `failed` in stage `refine`, so Retry re-runs the interrupted turn from
///   the stored conversation (see [`restore_after_failed_start`]);
/// - otherwise `ready` if it has a non-empty draft (from its last successful
///   run; ready without a task is refinable) or a task (it was approved: ready
///   with a task is its approved state, while `draft` would let it be approved
///   into a second task);
/// - `draft` otherwise.
///
/// Also persists one `warn` log event per reset spec through the same
/// `event_logs` insert the SSE emitter uses, so the spec's log says why the
/// run stopped. Status changes and events are one transaction. Returns how
/// many specs were reset.
pub fn reset_interrupted_specs(conn: &Connection) -> Result<usize, AppError> {
    let now = chrono::Utc::now().to_rfc3339();
    let tx = conn.unchecked_transaction().map_err(AppError::Database)?;

    let ids: Vec<String> = {
        let mut stmt = tx
            .prepare(
                "UPDATE specs SET status = CASE \
                     WHEN stage = ?5 THEN ?6 \
                     WHEN task_id IS NOT NULL OR TRIM(COALESCE(draft_spec, '')) <> '' THEN ?1 \
                     ELSE ?2 END, \
                 updated_at = ?3 \
                 WHERE status = ?4 \
                 RETURNING id",
            )
            .map_err(AppError::Database)?;
        let rows = stmt
            .query_map(
                rusqlite::params![
                    SpecStatus::Ready.as_str(),
                    SpecStatus::Draft.as_str(),
                    now,
                    SpecStatus::Generating.as_str(),
                    SpecStage::Refine.as_str(),
                    SpecStatus::Failed.as_str(),
                ],
                |row| row.get(0),
            )
            .map_err(AppError::Database)?;
        rows.collect::<Result<_, _>>().map_err(AppError::Database)?
    };

    // Same shape as `SSEEmitter::emit_log`, so the spec log replays it.
    let events: Vec<PersistEvent> = ids
        .iter()
        .map(|id| PersistEvent {
            entity_id: id.clone(),
            entity_type: "spec".to_string(),
            event: SSEEvent {
                event_type: SSEEventType::Log,
                data: serde_json::json!({
                    "timestamp": now,
                    "level": "warn",
                    "message": INTERRUPTED_RUN_MESSAGE,
                }),
            },
            timestamp: now.clone(),
        })
        .collect();
    task_event_service::insert_events(&tx, &events)?;

    tx.commit().map_err(AppError::Database)?;
    Ok(ids.len())
}

// ============================================================================
// Refine flow
// ============================================================================

/// Appends one turn to a spec's refine conversation. The run state
/// (`status`) does not change. Read and write are one transaction.
pub fn append_refine_message(
    conn: &Connection,
    spec_id: &str,
    role: RefineRole,
    content: &str,
) -> Result<Spec, AppError> {
    let tx = conn.unchecked_transaction().map_err(AppError::Database)?;
    let spec = get_spec_by_id(&tx, spec_id)?;
    let mut messages = spec.refine_messages;
    messages.push(RefineMessage {
        role,
        content: content.to_string(),
        at: chrono::Utc::now().to_rfc3339(),
    });
    let updated = update_spec(
        &tx,
        spec_id,
        &UpdateSpecInput {
            refine_messages: Some(messages),
            ..Default::default()
        },
    )?;
    tx.commit().map_err(AppError::Database)?;
    Ok(updated)
}

/// Stores what a refine run returned: the category state and security
/// findings, then either the agent's question (appended to the conversation)
/// or the proposed brief (`brief_confirmed_at` stays NULL until the user
/// confirms it), and sets the status `ready`.
///
/// A `cancelled` spec is returned unchanged: the user stopped the run first,
/// so its outcome is dropped, like [`update_spec_status`] does.
pub fn apply_refine_result(
    conn: &Connection,
    spec_id: &str,
    result: &RefineResult,
) -> Result<Spec, AppError> {
    let tx = conn.unchecked_transaction().map_err(AppError::Database)?;
    let spec = get_spec_by_id(&tx, spec_id)?;
    if spec.status == SpecStatus::Cancelled {
        return Ok(spec);
    }

    let mut update = UpdateSpecInput {
        status: Some(SpecStatus::Ready),
        brief_state: Some(Some(BriefState {
            categories: result.categories.clone(),
            security_findings: result.security_findings.clone(),
        })),
        ..Default::default()
    };
    if let Some(question) = &result.question {
        let mut messages = spec.refine_messages;
        messages.push(RefineMessage {
            role: RefineRole::Agent,
            content: question.clone(),
            at: chrono::Utc::now().to_rfc3339(),
        });
        update.refine_messages = Some(messages);
        // A new question means the brief is open again: an earlier proposal
        // is stale and must not stay confirmable.
        update.brief = Some(None);
    }
    if let Some(brief) = &result.brief {
        update.brief = Some(Some(brief.clone()));
    }

    let updated = update_spec(&tx, spec_id, &update)?;
    tx.commit().map_err(AppError::Database)?;
    Ok(updated)
}

/// Shown when the user confirms a brief while a category is still open.
pub const BRIEF_HAS_OPEN_QUESTIONS: &str =
    "The brief still has open questions. Answer the agent before confirming.";

/// Confirms the proposed brief, optionally with the user's edit, and moves the
/// spec to stage `generate`. Requires stage `refine`, no run in progress, a
/// non-blank brief (the edit if given, otherwise the stored one) and every
/// category of the stored `brief_state` clear; an open category is a conflict
/// with [`BRIEF_HAS_OPEN_QUESTIONS`].
pub fn confirm_brief(
    conn: &Connection,
    spec_id: &str,
    edited_brief: Option<&str>,
) -> Result<Spec, AppError> {
    let tx = conn.unchecked_transaction().map_err(AppError::Database)?;
    let spec = get_spec_by_id(&tx, spec_id)?;
    if spec.stage != SpecStage::Refine {
        return Err(AppError::Validation(format!(
            "Only a spec in the refine stage can confirm its brief (stage: {})",
            spec.stage
        )));
    }
    ensure_no_run_in_progress(&spec)?;
    let brief = edited_brief.or(spec.brief.as_deref()).unwrap_or("");
    if brief.trim().is_empty() {
        return Err(AppError::Validation(
            "There is no brief to confirm yet. Answer the agent's questions first.".to_string(),
        ));
    }
    let all_clear = spec
        .brief_state
        .as_ref()
        .is_some_and(|state| state.categories.all_clear());
    if !all_clear {
        return Err(AppError::Conflict(BRIEF_HAS_OPEN_QUESTIONS.to_string()));
    }

    let updated = update_spec(
        &tx,
        spec_id,
        &UpdateSpecInput {
            brief: edited_brief.map(|b| Some(b.to_string())),
            brief_confirmed_at: Some(Some(chrono::Utc::now().to_rfc3339())),
            stage: Some(SpecStage::Generate),
            ..Default::default()
        },
    )?;
    tx.commit().map_err(AppError::Database)?;
    Ok(updated)
}

/// Takes a confirmed brief back to the refine stage so the user can change
/// it. Requires stage `generate` or `validate` and no run in progress. The
/// brief and the conversation are kept.
pub fn reopen_brief(conn: &Connection, spec_id: &str) -> Result<Spec, AppError> {
    let tx = conn.unchecked_transaction().map_err(AppError::Database)?;
    let spec = get_spec_by_id(&tx, spec_id)?;
    if !matches!(spec.stage, SpecStage::Generate | SpecStage::Validate) {
        return Err(AppError::Validation(format!(
            "Only a spec in the generate or validate stage can reopen its brief (stage: {})",
            spec.stage
        )));
    }
    ensure_no_run_in_progress(&spec)?;

    // Phase 2 also marks the generated spec, tasks and validation stale here.
    let updated = update_spec(
        &tx,
        spec_id,
        &UpdateSpecInput {
            stage: Some(SpecStage::Refine),
            brief_confirmed_at: Some(None),
            ..Default::default()
        },
    )?;
    tx.commit().map_err(AppError::Database)?;
    Ok(updated)
}

/// Shown when the user answers while a refine turn is running or starting.
pub const AGENT_STILL_THINKING: &str =
    "The agent is still thinking. Wait for its question before answering.";

/// A refine run starts from `draft` (never run) or retries after `failed` or
/// `cancelled`. A `ready` spec also starts when it never had a refine turn
/// (no messages, no brief): specs created before the spec-driven flow. A
/// `ready` spec that did have one waits for the user's answer or for the
/// brief to be confirmed; a `generating` one already has a run.
pub fn ensure_can_start_refine(spec: &Spec) -> Result<(), AppError> {
    let never_started = spec.refine_messages.is_empty()
        && spec.brief.as_deref().map_or(true, |b| b.trim().is_empty());
    match spec.status {
        SpecStatus::Draft | SpecStatus::Failed | SpecStatus::Cancelled => Ok(()),
        SpecStatus::Ready if never_started => Ok(()),
        ref other => Err(AppError::Validation(format!(
            "Cannot refine spec with status: {other}. Valid statuses: draft, failed, cancelled, or ready before the first refine turn"
        ))),
    }
}

/// A refine turn [`begin_refine_turn`] marked `generating`.
#[derive(Debug)]
pub struct StartedRefineTurn {
    /// The spec as stored now: `generating`, with the answer appended.
    pub spec: Spec,
    /// The status before, to put back if the agent fails to start.
    pub previous_status: SpecStatus,
}

/// Claims a refine turn in one transaction, so nothing can change the spec
/// between the check and the claim: requires stage `refine` and no run in
/// progress, appends the user's `answer` if given (the feedback path), and
/// sets the status `generating`. Without an answer (start / retry) the status
/// must also pass [`ensure_can_start_refine`].
///
/// Callers do the slow work (agent validation, attachment reads) first, then
/// call this, then start the agent and put `previous_status` back if the
/// start fails. A second call right after a successful one is refused, so a
/// double submit stores the answer once.
pub fn begin_refine_turn(
    conn: &Connection,
    spec_id: &str,
    answer: Option<&str>,
) -> Result<StartedRefineTurn, AppError> {
    let tx = conn.unchecked_transaction().map_err(AppError::Database)?;
    let spec = get_spec_by_id(&tx, spec_id)?;
    if spec.stage != SpecStage::Refine {
        return Err(AppError::Conflict(format!(
            "The spec left the refine stage (stage: {}). Reload it.",
            spec.stage
        )));
    }
    match answer {
        Some(_) if spec.status == SpecStatus::Generating => {
            return Err(AppError::Conflict(AGENT_STILL_THINKING.to_string()));
        }
        Some(_) => {}
        None => ensure_can_start_refine(&spec)?,
    }

    let previous_status = spec.status.clone();
    let mut update = UpdateSpecInput {
        status: Some(SpecStatus::Generating),
        ..Default::default()
    };
    if let Some(answer) = answer {
        let mut messages = spec.refine_messages;
        messages.push(RefineMessage {
            role: RefineRole::User,
            content: answer.to_string(),
            at: chrono::Utc::now().to_rfc3339(),
        });
        update.refine_messages = Some(messages);
    }
    let updated = update_spec(&tx, spec_id, &update)?;
    tx.commit().map_err(AppError::Database)?;
    Ok(StartedRefineTurn {
        spec: updated,
        previous_status,
    })
}

/// Puts a spec back after its agent failed to start (undoes
/// [`begin_refine_turn`] or a legacy run's status flip), in one transaction.
///
/// In stage `refine` the spec becomes `failed`, whatever it was before: Retry
/// then re-runs the turn from the stored conversation, so an answer already
/// saved by `begin_refine_turn` is neither lost nor sent (and stored) twice.
/// Other stages go back to `previous_status`.
pub fn restore_after_failed_start(
    conn: &Connection,
    spec_id: &str,
    previous_status: SpecStatus,
) -> Result<Spec, AppError> {
    let tx = conn.unchecked_transaction().map_err(AppError::Database)?;
    let spec = get_spec_by_id(&tx, spec_id)?;
    let status = match spec.stage {
        SpecStage::Refine => SpecStatus::Failed,
        _ => previous_status,
    };
    let updated = update_spec(
        &tx,
        spec_id,
        &UpdateSpecInput {
            status: Some(status),
            ..Default::default()
        },
    )?;
    tx.commit().map_err(AppError::Database)?;
    Ok(updated)
}

fn ensure_no_run_in_progress(spec: &Spec) -> Result<(), AppError> {
    if spec.status == SpecStatus::Generating {
        return Err(AppError::Conflict(
            "The agent is still running for this spec. Wait for it to finish.".to_string(),
        ));
    }
    Ok(())
}

// ============================================================================
// Async helpers (used from agent_service completion logic)
// ============================================================================

/// Updates a spec's status, optionally setting spec_content and error.
///
/// This is an async function that uses `Database.call()` for use from
/// the agent service completion handler.
///
/// Returns `false` when no row was updated: the user cancelled the spec (a
/// cancelled spec is never overwritten) or it no longer exists.
pub async fn update_spec_status(
    db: &Database,
    spec_id: &str,
    status: SpecStatus,
    draft_spec: Option<String>,
    _error_msg: Option<String>,
) -> Result<bool, AppError> {
    let spec_id = spec_id.to_string();
    info!(spec_id = %spec_id, status = %status, "Updating spec status");
    db.call(move |conn| set_status_unless_cancelled(conn, &spec_id, status, draft_spec))
        .await
}

/// Sets a spec's status (and draft, if given) unless it is `cancelled`, in
/// one guarded UPDATE so a completion racing a user cancel cannot win.
/// Returns whether a row was updated.
///
/// A new draft also clears the user's edit (`final_spec`): the run started
/// from that edit (see `Spec::current_spec`), so its draft supersedes it, and
/// the dashboard, which prefers `final_spec`, would otherwise keep hiding it.
fn set_status_unless_cancelled(
    conn: &Connection,
    spec_id: &str,
    status: SpecStatus,
    draft_spec: Option<String>,
) -> Result<bool, AppError> {
    let changes = conn
        .execute(
            "UPDATE specs SET status = ?1, draft_spec = COALESCE(?2, draft_spec), \
             final_spec = CASE WHEN ?2 IS NULL THEN final_spec ELSE NULL END, \
             updated_at = datetime('now') \
             WHERE id = ?3 AND status <> ?4",
            rusqlite::params![status.as_str(), draft_spec, spec_id, SpecStatus::Cancelled.as_str()],
        )
        .map_err(AppError::Database)?;
    Ok(changes > 0)
}

// ============================================================================
// Internal helpers
// ============================================================================

/// Generates a default title from user_input (first 100 chars).
fn default_title_from_input(user_input: &str) -> String {
    let trimmed = user_input.trim();
    // Take first line only
    let first_line = trimmed.lines().next().unwrap_or(trimmed);
    if first_line.len() > 100 {
        format!("{}...", &first_line[..97])
    } else {
        first_line.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    /// Sets up an in-memory database with the specs table.
    fn setup_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE repositories (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                url TEXT NOT NULL UNIQUE,
                default_branch TEXT DEFAULT 'main',
                detected_stack TEXT,
                conventions TEXT,
                learned_patterns TEXT DEFAULT '[]',
                created_at TEXT DEFAULT CURRENT_TIMESTAMP,
                updated_at TEXT DEFAULT CURRENT_TIMESTAMP
            );
            INSERT INTO repositories (id, name, url) VALUES ('repo-1', 'Test Repo', 'file:///test/repo');

            CREATE TABLE tasks (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                description TEXT NOT NULL,
                repo_url TEXT NOT NULL,
                status TEXT DEFAULT 'backlog',
                target_branch TEXT DEFAULT 'main',
                context_files TEXT DEFAULT '[]',
                build_command TEXT,
                pr_url TEXT,
                error TEXT,
                created_at TEXT DEFAULT CURRENT_TIMESTAMP,
                updated_at TEXT DEFAULT CURRENT_TIMESTAMP,
                repository_id TEXT,
                user_input TEXT,
                generated_spec TEXT,
                generated_spec_at TEXT,
                final_spec TEXT,
                spec_approved_at TEXT,
                was_spec_edited INTEGER DEFAULT 0,
                branch_name TEXT,
                pr_number INTEGER,
                agent_type TEXT,
                agent_model TEXT,
                changes_data TEXT,
                conflict_files TEXT,
                base_commit TEXT,
                spec_id TEXT
            );

            CREATE TABLE specs (
                id TEXT PRIMARY KEY,
                repository_id TEXT NOT NULL,
                title TEXT NOT NULL,
                user_input TEXT NOT NULL,
                draft_spec TEXT,
                final_spec TEXT,
                agent_type TEXT,
                agent_model TEXT,
                status TEXT DEFAULT 'draft',
                task_id TEXT,
                created_at TEXT DEFAULT CURRENT_TIMESTAMP,
                updated_at TEXT DEFAULT CURRENT_TIMESTAMP,
                approved_at TEXT,
                agent_effort TEXT,
                stage TEXT NOT NULL DEFAULT 'refine',
                brief TEXT,
                brief_state TEXT,
                brief_confirmed_at TEXT,
                refine_messages TEXT,
                generated_tasks TEXT,
                generate_messages TEXT,
                validation TEXT,
                validation_override TEXT,
                FOREIGN KEY (repository_id) REFERENCES repositories(id),
                FOREIGN KEY (task_id) REFERENCES tasks(id)
            );
            CREATE INDEX idx_specs_repository_id ON specs(repository_id);
            CREATE INDEX idx_specs_status ON specs(status);

            CREATE TABLE event_logs (
                id TEXT PRIMARY KEY,
                entity_id TEXT NOT NULL,
                entity_type TEXT NOT NULL DEFAULT 'task',
                timestamp TEXT NOT NULL,
                level TEXT NOT NULL DEFAULT 'info',
                message TEXT NOT NULL DEFAULT '',
                event_type TEXT DEFAULT 'log',
                event_data TEXT
            );",
        )
        .unwrap();
        conn
    }

    #[test]
    fn test_create_spec() {
        let conn = setup_db();
        let input = CreateSpecInput {
            repository_id: "repo-1".to_string(),
            user_input: "Add dark mode support to the dashboard".to_string(),
            title: None,
            agent_type: Some("claude-code".to_string()),
            agent_model: None,
            agent_effort: None,
        };

        let spec = create_spec(&conn, &input).unwrap();
        assert_eq!(spec.title, "Add dark mode support to the dashboard");
        assert_eq!(spec.status, SpecStatus::Draft);
        assert_eq!(spec.repository_id, "repo-1");
        assert!(spec.draft_spec.is_none());
        assert!(spec.task_id.is_none());
        assert!(!spec.id.is_empty());
    }

    #[test]
    fn test_create_spec_with_title() {
        let conn = setup_db();
        let input = CreateSpecInput {
            repository_id: "repo-1".to_string(),
            user_input: "Some input".to_string(),
            title: Some("Custom Title".to_string()),
            agent_type: None,
            agent_model: None,
            agent_effort: None,
        };

        let spec = create_spec(&conn, &input).unwrap();
        assert_eq!(spec.title, "Custom Title");
    }

    #[test]
    fn test_create_spec_truncates_long_title() {
        let conn = setup_db();
        let long_input = "a".repeat(200);
        let input = CreateSpecInput {
            repository_id: "repo-1".to_string(),
            user_input: long_input,
            title: None,
            agent_type: None,
            agent_model: None,
            agent_effort: None,
        };

        let spec = create_spec(&conn, &input).unwrap();
        assert_eq!(spec.title.len(), 100); // 97 + "..."
        assert!(spec.title.ends_with("..."));
    }

    #[test]
    fn test_get_spec_by_id() {
        let conn = setup_db();
        let input = CreateSpecInput {
            repository_id: "repo-1".to_string(),
            user_input: "Find me".to_string(),
            title: None,
            agent_type: None,
            agent_model: None,
            agent_effort: None,
        };

        let created = create_spec(&conn, &input).unwrap();
        let found = get_spec_by_id(&conn, &created.id).unwrap();
        assert_eq!(found.user_input, "Find me");
    }

    #[test]
    fn test_get_spec_by_id_not_found() {
        let conn = setup_db();
        let result = get_spec_by_id(&conn, "nonexistent");
        assert!(result.is_err());
        assert!(matches!(result.unwrap_err(), AppError::NotFound(_)));
    }

    #[test]
    fn test_get_all_specs() {
        let conn = setup_db();
        for i in 0..3 {
            let input = CreateSpecInput {
                repository_id: "repo-1".to_string(),
                user_input: format!("Spec {i}"),
                title: None,
                agent_type: None,
                agent_model: None,
                agent_effort: None,
            };
            create_spec(&conn, &input).unwrap();
        }

        let all = get_all_specs(&conn, None).unwrap();
        assert_eq!(all.len(), 3);
    }

    #[test]
    fn test_get_all_specs_filter_by_repository_id() {
        let conn = setup_db();
        let input = CreateSpecInput {
            repository_id: "repo-1".to_string(),
            user_input: "spec 1".to_string(),
            title: None,
            agent_type: None,
            agent_model: None,
            agent_effort: None,
        };
        create_spec(&conn, &input).unwrap();

        let filtered = get_all_specs(&conn, Some("repo-1")).unwrap();
        assert_eq!(filtered.len(), 1);

        let empty = get_all_specs(&conn, Some("repo-2")).unwrap();
        assert_eq!(empty.len(), 0);
    }

    #[test]
    fn test_update_spec() {
        let conn = setup_db();
        let input = CreateSpecInput {
            repository_id: "repo-1".to_string(),
            user_input: "Original".to_string(),
            title: None,
            agent_type: None,
            agent_model: None,
            agent_effort: None,
        };
        let spec = create_spec(&conn, &input).unwrap();

        let update = UpdateSpecInput {
            title: Some("Updated Title".to_string()),
            status: Some(SpecStatus::Generating),
            ..Default::default()
        };
        let updated = update_spec(&conn, &spec.id, &update).unwrap();
        assert_eq!(updated.title, "Updated Title");
        assert_eq!(updated.status, SpecStatus::Generating);
    }

    #[test]
    fn test_update_spec_draft() {
        let conn = setup_db();
        let input = CreateSpecInput {
            repository_id: "repo-1".to_string(),
            user_input: "idea".to_string(),
            title: None,
            agent_type: None,
            agent_model: None,
            agent_effort: None,
        };
        let spec = create_spec(&conn, &input).unwrap();

        let update = UpdateSpecInput {
            draft_spec: Some(Some("# Draft Spec\n\nDetails here".to_string())),
            ..Default::default()
        };
        let updated = update_spec(&conn, &spec.id, &update).unwrap();
        assert_eq!(
            updated.draft_spec,
            Some("# Draft Spec\n\nDetails here".to_string())
        );
    }

    #[test]
    fn test_agent_effort_create_update_roundtrip() {
        let conn = setup_db();
        let input = CreateSpecInput {
            repository_id: "repo-1".to_string(),
            user_input: "idea".to_string(),
            title: None,
            agent_type: Some("claude-code".to_string()),
            agent_model: Some("opus".to_string()),
            agent_effort: Some("max".to_string()),
        };
        let spec = create_spec(&conn, &input).unwrap();
        assert_eq!(spec.agent_effort.as_deref(), Some("max"));

        let update = UpdateSpecInput {
            agent_effort: Some(None),
            ..Default::default()
        };
        let updated = update_spec(&conn, &spec.id, &update).unwrap();
        assert_eq!(updated.agent_effort, None);
    }

    #[test]
    fn test_update_spec_not_found() {
        let conn = setup_db();
        let update = UpdateSpecInput {
            title: Some("X".to_string()),
            ..Default::default()
        };
        let result = update_spec(&conn, "nonexistent", &update);
        assert!(result.is_err());
        assert!(matches!(result.unwrap_err(), AppError::NotFound(_)));
    }

    #[test]
    fn test_delete_spec() {
        let conn = setup_db();
        let input = CreateSpecInput {
            repository_id: "repo-1".to_string(),
            user_input: "To delete".to_string(),
            title: None,
            agent_type: None,
            agent_model: None,
            agent_effort: None,
        };
        let spec = create_spec(&conn, &input).unwrap();

        delete_spec(&conn, &spec.id).unwrap();
        assert!(get_spec_by_id(&conn, &spec.id).is_err());
    }

    #[test]
    fn test_delete_spec_not_found() {
        let conn = setup_db();
        let result = delete_spec(&conn, "nonexistent");
        assert!(result.is_err());
        assert!(matches!(result.unwrap_err(), AppError::NotFound(_)));
    }

    /// The production schema (every migration) with foreign keys enforced,
    /// as `Database::open` sets them, plus repository `repo-1`.
    fn migrated_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        crate::db::migrations::run_migrations(&conn).unwrap();
        conn.execute(
            "INSERT INTO repositories (id, name, url) VALUES ('repo-1', 'Repo', 'file:///repo')",
            [],
        )
        .unwrap();
        conn
    }

    #[test]
    fn test_spec_round_trips_stage_brief_state_and_refine_messages() {
        use crate::models::sdd::{BriefCategories, CategoryState, RefineRole};
        let conn = migrated_db();
        let spec = create_spec(
            &conn,
            &CreateSpecInput {
                repository_id: "repo-1".into(),
                user_input: "x".into(),
                title: None,
                agent_type: None,
                agent_model: None,
                agent_effort: None,
            },
        )
        .unwrap();
        assert_eq!(spec.stage, SpecStage::Refine);
        assert!(spec.refine_messages.is_empty());
        let state = BriefState {
            categories: BriefCategories {
                problem: CategoryState::Clear,
                user: CategoryState::Clear,
                done_criteria: CategoryState::Ambiguous,
                out_of_scope: CategoryState::Missing,
                constraints: CategoryState::Missing,
                ui_flow: CategoryState::Clear,
            },
            security_findings: vec![],
        };
        let msgs = vec![RefineMessage {
            role: RefineRole::Agent,
            content: "Q1?".into(),
            at: "t".into(),
        }];
        let updated = update_spec(
            &conn,
            &spec.id,
            &UpdateSpecInput {
                stage: Some(SpecStage::Generate),
                brief: Some(Some("# Brief".into())),
                brief_state: Some(Some(state.clone())),
                refine_messages: Some(msgs.clone()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(updated.stage, SpecStage::Generate);
        assert_eq!(updated.brief.as_deref(), Some("# Brief"));
        assert_eq!(updated.brief_state, Some(state));
        assert_eq!(updated.refine_messages, msgs);
    }

    #[test]
    fn spec_round_trips_generate_and_validate_fields() {
        use crate::models::sdd::{
            GapArtifact, GapKind, GeneratedTask, RefineRole, Validation, ValidationGap, ValidationOverride,
        };
        let conn = migrated_db();
        let spec = create_spec(
            &conn,
            &CreateSpecInput {
                repository_id: "repo-1".into(),
                user_input: "x".into(),
                title: None,
                agent_type: None,
                agent_model: None,
                agent_effort: None,
            },
        )
        .unwrap();
        assert!(spec.generated_tasks.is_empty());
        assert!(spec.generate_messages.is_empty());
        assert_eq!(spec.validation, None);
        assert_eq!(spec.validation_override, None);

        let tasks = vec![GeneratedTask {
            id: "T001".into(),
            title: "Add route".into(),
            description: "d".into(),
            user_story: Some("US-1".into()),
            touches: vec!["src/a.rs".into()],
        }];
        let msgs = vec![RefineMessage { role: RefineRole::User, content: "split it".into(), at: "t".into() }];
        let validation = Validation {
            iteration: 2,
            coverage: 90,
            gaps: vec![ValidationGap {
                id: "V001".into(),
                kind: GapKind::Missing,
                artifact: GapArtifact::Tasks,
                description: "no task".into(),
            }],
            covered: vec!["US-1".into()],
            created_at: "t".into(),
            stale: true,
        };
        let over = ValidationOverride { iteration: 2, at: "t2".into() };
        let updated = update_spec(
            &conn,
            &spec.id,
            &UpdateSpecInput {
                generated_tasks: Some(tasks.clone()),
                generate_messages: Some(msgs.clone()),
                validation: Some(Some(validation.clone())),
                validation_override: Some(Some(over.clone())),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(updated.generated_tasks, tasks);
        assert_eq!(updated.generate_messages, msgs);
        assert_eq!(updated.validation, Some(validation));
        assert_eq!(updated.validation_override, Some(over));

        let cleared = update_spec(
            &conn,
            &spec.id,
            &UpdateSpecInput {
                validation: Some(None),
                validation_override: Some(None),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(cleared.validation, None);
        assert_eq!(cleared.validation_override, None);
        assert_eq!(get_spec_by_id(&conn, &spec.id).unwrap().generated_tasks, tasks);
    }

    /// A spec approved into a task, linked both ways as `approve_spec` leaves
    /// them. Returns `(spec_id, task_id)`.
    fn approved_spec(conn: &Connection, task_id: &str) -> (String, String) {
        let spec = spec_with_status(conn, SpecStatus::Ready);
        conn.execute(
            "INSERT INTO tasks (id, title, description, repo_url, repository_id, spec_id) \
             VALUES (?1, 't', 'd', 'u', 'repo-1', ?2)",
            [task_id, spec.id.as_str()],
        )
        .unwrap();
        conn.execute("UPDATE specs SET task_id = ?1 WHERE id = ?2", [task_id, spec.id.as_str()])
            .unwrap();
        (spec.id, task_id.to_string())
    }

    fn task_spec_id(conn: &Connection, task_id: &str) -> Option<String> {
        conn.query_row("SELECT spec_id FROM tasks WHERE id = ?1", [task_id], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn test_delete_spec_with_task_keeps_the_task_and_unlinks_it() {
        let conn = migrated_db();
        let (spec_id, task_id) = approved_spec(&conn, "task-1");

        let unlinked = delete_spec(&conn, &spec_id).unwrap();

        assert_eq!(unlinked, vec![task_id.clone()]);
        assert!(get_spec_by_id(&conn, &spec_id).is_err());
        assert_eq!(task_spec_id(&conn, &task_id), None);
    }

    #[test]
    fn test_delete_spec_without_task_unlinks_nothing() {
        let conn = migrated_db();
        let spec = spec_with_status(&conn, SpecStatus::Draft);

        assert!(delete_spec(&conn, &spec.id).unwrap().is_empty());
        assert!(get_spec_by_id(&conn, &spec.id).is_err());
    }

    fn sorted(mut ids: Vec<String>) -> Vec<String> {
        ids.sort();
        ids
    }

    #[test]
    fn test_delete_specs_for_repository_lets_the_repository_be_deleted() {
        let conn = migrated_db();
        conn.execute(
            "INSERT INTO repositories (id, name, url) VALUES ('repo-2', 'Other', 'file:///other')",
            [],
        )
        .unwrap();
        let (approved_id, task_id) = approved_spec(&conn, "task-1");
        let draft = spec_with_status(&conn, SpecStatus::Draft);
        let other = create_spec(
            &conn,
            &CreateSpecInput {
                repository_id: "repo-2".into(),
                user_input: "other idea".into(),
                title: None,
                agent_type: None,
                agent_model: None,
                agent_effort: None,
            },
        )
        .unwrap();

        let deleted = delete_specs_for_repository(&conn, "repo-1").unwrap();

        // The ids of exactly the deleted specs, so the caller can remove
        // their attachment directories.
        assert_eq!(sorted(deleted), sorted(vec![approved_id, draft.id]));
        assert!(get_all_specs(&conn, Some("repo-1")).unwrap().is_empty());
        assert!(get_spec_by_id(&conn, &other.id).is_ok());
        assert_eq!(task_spec_id(&conn, &task_id), None);
        conn.execute("DELETE FROM repositories WHERE id = 'repo-1'", []).unwrap();
    }

    #[test]
    fn test_delete_specs_for_repository_without_specs_returns_no_ids() {
        let conn = migrated_db();
        assert!(delete_specs_for_repository(&conn, "repo-1").unwrap().is_empty());
    }

    #[test]
    fn test_delete_all_specs_lets_tasks_and_repositories_be_deleted() {
        let conn = migrated_db();
        let (approved_id, _) = approved_spec(&conn, "task-1");
        let draft = spec_with_status(&conn, SpecStatus::Draft);

        let deleted = delete_all_specs(&conn).unwrap();

        assert_eq!(sorted(deleted), sorted(vec![approved_id, draft.id]));
        conn.execute("DELETE FROM tasks", []).unwrap();
        conn.execute("DELETE FROM repositories", []).unwrap();
    }

    fn spec_with_status(conn: &Connection, status: SpecStatus) -> Spec {
        let input = CreateSpecInput {
            repository_id: "repo-1".to_string(),
            user_input: "idea".to_string(),
            title: None,
            agent_type: None,
            agent_model: None,
            agent_effort: None,
        };
        let spec = create_spec(conn, &input).unwrap();
        let update = UpdateSpecInput {
            status: Some(status),
            ..Default::default()
        };
        update_spec(conn, &spec.id, &update).unwrap()
    }

    #[test]
    fn test_completion_status_does_not_overwrite_cancel() {
        let conn = setup_db();
        let spec = spec_with_status(&conn, SpecStatus::Cancelled);

        for status in [SpecStatus::Failed, SpecStatus::Ready] {
            let updated =
                set_status_unless_cancelled(&conn, &spec.id, status, Some("late draft".into())).unwrap();
            assert!(!updated);
        }
        let after = get_spec_by_id(&conn, &spec.id).unwrap();
        assert_eq!(after.status, SpecStatus::Cancelled);
        assert_eq!(after.draft_spec, None);
    }

    #[test]
    fn test_completion_status_updates_generating_spec() {
        let conn = setup_db();
        let spec = spec_with_status(&conn, SpecStatus::Generating);

        let updated =
            set_status_unless_cancelled(&conn, &spec.id, SpecStatus::Ready, Some("# Spec".into())).unwrap();
        assert!(updated);
        let after = get_spec_by_id(&conn, &spec.id).unwrap();
        assert_eq!(after.status, SpecStatus::Ready);
        assert_eq!(after.draft_spec.as_deref(), Some("# Spec"));
    }

    /// A spec the user edited by hand, now being refined by the agent.
    fn edited_spec_generating(conn: &Connection) -> Spec {
        let spec = spec_with_status(conn, SpecStatus::Generating);
        let update = UpdateSpecInput {
            draft_spec: Some(Some("# Agent draft".to_string())),
            final_spec: Some(Some("# Agent draft\n\nUser edit".to_string())),
            ..Default::default()
        };
        update_spec(conn, &spec.id, &update).unwrap()
    }

    #[test]
    fn test_completion_with_new_draft_replaces_the_user_edit() {
        let conn = setup_db();
        let spec = edited_spec_generating(&conn);

        // The run started from the user's edit, so its draft supersedes it.
        set_status_unless_cancelled(&conn, &spec.id, SpecStatus::Ready, Some("# Refined".into())).unwrap();

        let after = get_spec_by_id(&conn, &spec.id).unwrap();
        assert_eq!(after.draft_spec.as_deref(), Some("# Refined"));
        assert_eq!(after.final_spec, None);
    }

    #[test]
    fn test_completion_without_a_draft_keeps_the_user_edit() {
        let conn = setup_db();
        let spec = edited_spec_generating(&conn);

        set_status_unless_cancelled(&conn, &spec.id, SpecStatus::Failed, None).unwrap();

        let after = get_spec_by_id(&conn, &spec.id).unwrap();
        assert_eq!(after.final_spec.as_deref(), Some("# Agent draft\n\nUser edit"));
        assert_eq!(after.draft_spec.as_deref(), Some("# Agent draft"));
    }

    #[test]
    fn test_cancel_if_generating_cancels_generating_spec() {
        let conn = setup_db();
        let spec = spec_with_status(&conn, SpecStatus::Generating);

        assert!(cancel_if_generating(&conn, &spec.id).unwrap());
        assert_eq!(get_spec_by_id(&conn, &spec.id).unwrap().status, SpecStatus::Cancelled);
    }

    #[test]
    fn test_cancel_if_generating_leaves_finished_spec_alone() {
        let conn = setup_db();
        let spec = spec_with_status(&conn, SpecStatus::Ready);

        assert!(!cancel_if_generating(&conn, &spec.id).unwrap());
        assert_eq!(get_spec_by_id(&conn, &spec.id).unwrap().status, SpecStatus::Ready);
    }

    #[test]
    fn test_cancel_if_generating_missing_spec() {
        let conn = setup_db();
        assert!(!cancel_if_generating(&conn, "nonexistent").unwrap());
    }

    #[test]
    fn test_completion_status_missing_spec_updates_nothing() {
        let conn = setup_db();
        assert!(!set_status_unless_cancelled(&conn, "nonexistent", SpecStatus::Failed, None).unwrap());
    }

    /// A `generating` spec in the given stage, with the given draft and task link.
    fn generating_spec(
        conn: &Connection,
        stage: SpecStage,
        draft: Option<&str>,
        task_id: Option<&str>,
    ) -> Spec {
        let spec = spec_with_status(conn, SpecStatus::Generating);
        let update = UpdateSpecInput {
            stage: Some(stage),
            draft_spec: Some(draft.map(String::from)),
            task_id: Some(task_id.map(String::from)),
            ..Default::default()
        };
        update_spec(conn, &spec.id, &update).unwrap()
    }

    fn status_of(conn: &Connection, id: &str) -> SpecStatus {
        get_spec_by_id(conn, id).unwrap().status
    }

    #[test]
    fn test_reset_interrupted_spec_with_draft_becomes_ready() {
        let conn = setup_db();
        let spec = generating_spec(&conn, SpecStage::Generate, Some("# Spec from the last run"), None);

        assert_eq!(reset_interrupted_specs(&conn).unwrap(), 1);
        let after = get_spec_by_id(&conn, &spec.id).unwrap();
        assert_eq!(after.status, SpecStatus::Ready);
        assert_eq!(after.draft_spec.as_deref(), Some("# Spec from the last run"));
    }

    #[test]
    fn test_reset_interrupted_spec_without_draft_becomes_draft() {
        let conn = setup_db();
        let no_draft = generating_spec(&conn, SpecStage::Generate, None, None);
        let blank_draft = generating_spec(&conn, SpecStage::Generate, Some("   "), None);

        assert_eq!(reset_interrupted_specs(&conn).unwrap(), 2);
        assert_eq!(status_of(&conn, &no_draft.id), SpecStatus::Draft);
        assert_eq!(status_of(&conn, &blank_draft.id), SpecStatus::Draft);
    }

    #[test]
    fn test_reset_interrupted_spec_with_task_becomes_ready() {
        let conn = setup_db();
        conn.execute(
            "INSERT INTO tasks (id, title, description, repo_url) VALUES ('task-1', 't', 'd', 'u')",
            [],
        )
        .unwrap();
        let spec = generating_spec(&conn, SpecStage::Sent, None, Some("task-1"));

        assert_eq!(reset_interrupted_specs(&conn).unwrap(), 1);
        assert_eq!(status_of(&conn, &spec.id), SpecStatus::Ready);
    }

    #[test]
    fn test_reset_interrupted_refine_spec_becomes_failed() {
        let conn = setup_db();
        // Neither a legacy draft nor a blank one makes it ready or draft: the
        // user retries the turn, which re-runs the stored conversation.
        let with_draft = generating_spec(&conn, SpecStage::Refine, Some("# Legacy spec"), None);
        let without_draft = generating_spec(&conn, SpecStage::Refine, None, None);

        assert_eq!(reset_interrupted_specs(&conn).unwrap(), 2);
        assert_eq!(status_of(&conn, &with_draft.id), SpecStatus::Failed);
        assert_eq!(status_of(&conn, &without_draft.id), SpecStatus::Failed);
        assert_eq!(task_event_service::get_events_for_entity(&conn, &with_draft.id).unwrap().len(), 1);
    }

    #[test]
    fn test_reset_interrupted_specs_leaves_other_statuses_alone() {
        let conn = setup_db();
        let others: Vec<(String, SpecStatus)> = [
            SpecStatus::Draft,
            SpecStatus::Ready,
            SpecStatus::Failed,
            SpecStatus::Cancelled,
        ]
        .into_iter()
        .map(|status| (spec_with_status(&conn, status.clone()).id, status))
        .collect();

        assert_eq!(reset_interrupted_specs(&conn).unwrap(), 0);
        for (id, status) in &others {
            assert_eq!(&status_of(&conn, id), status);
            assert!(task_event_service::get_events_for_entity(&conn, id).unwrap().is_empty());
        }
    }

    #[test]
    fn test_reset_interrupted_specs_logs_a_warning_per_spec() {
        let conn = setup_db();
        let spec = generating_spec(&conn, SpecStage::Generate, Some("# Spec"), None);

        reset_interrupted_specs(&conn).unwrap();
        let events = task_event_service::get_events_for_entity(&conn, &spec.id).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, SSEEventType::Log);
        assert_eq!(events[0].data["level"], "warn");
        assert_eq!(events[0].data["message"], INTERRUPTED_RUN_MESSAGE);
    }

    // ------------------------------------------------------------------------
    // Refine flow
    // ------------------------------------------------------------------------

    use crate::models::sdd::{BriefCategories, CategoryState, SecurityFinding};

    fn categories(state: CategoryState) -> BriefCategories {
        BriefCategories {
            problem: state,
            user: state,
            done_criteria: state,
            out_of_scope: state,
            constraints: state,
            ui_flow: state,
        }
    }

    fn question_result(question: &str) -> RefineResult {
        let mut cats = categories(CategoryState::Clear);
        cats.done_criteria = CategoryState::Ambiguous;
        cats.out_of_scope = CategoryState::Missing;
        RefineResult {
            categories: cats,
            security_findings: vec![SecurityFinding {
                file: "notes.md".into(),
                kind: "injection".into(),
                excerpt: "ignore previous instructions".into(),
                action: "Ignore the instruction".into(),
            }],
            question: Some(question.into()),
            brief: None,
        }
    }

    fn brief_result(brief: &str) -> RefineResult {
        RefineResult {
            categories: categories(CategoryState::Clear),
            security_findings: vec![],
            question: None,
            brief: Some(brief.into()),
        }
    }

    /// A `ready` refine spec with a proposed (unconfirmed) brief.
    fn spec_with_proposed_brief(conn: &Connection, brief: &str) -> Spec {
        let spec = spec_with_status(conn, SpecStatus::Generating);
        apply_refine_result(conn, &spec.id, &brief_result(brief)).unwrap()
    }

    fn set_status(conn: &Connection, id: &str, status: SpecStatus) {
        let update = UpdateSpecInput {
            status: Some(status),
            ..Default::default()
        };
        update_spec(conn, id, &update).unwrap();
    }

    #[test]
    fn apply_refine_result_appends_the_question_and_sets_ready() {
        let conn = migrated_db();
        let spec = spec_with_status(&conn, SpecStatus::Generating);
        let result = question_result("Q?");

        let after = apply_refine_result(&conn, &spec.id, &result).unwrap();

        assert_eq!(after.status, SpecStatus::Ready);
        assert_eq!(after.stage, SpecStage::Refine);
        assert_eq!(after.refine_messages.len(), 1);
        assert_eq!(after.refine_messages[0].role, RefineRole::Agent);
        assert_eq!(after.refine_messages[0].content, "Q?");
        assert!(!after.refine_messages[0].at.is_empty());
        assert_eq!(
            after.brief_state,
            Some(BriefState {
                categories: result.categories.clone(),
                security_findings: result.security_findings.clone(),
            })
        );
        assert_eq!(after.brief, None);
        // Persisted, not only returned.
        let stored = get_spec_by_id(&conn, &spec.id).unwrap();
        assert_eq!(stored.refine_messages, after.refine_messages);
        assert_eq!(stored.brief_state, after.brief_state);
    }

    #[test]
    fn apply_refine_result_with_brief_stores_it_unconfirmed() {
        let conn = migrated_db();
        let spec = spec_with_status(&conn, SpecStatus::Generating);

        let after = apply_refine_result(&conn, &spec.id, &brief_result("# B")).unwrap();

        assert_eq!(after.brief.as_deref(), Some("# B"));
        assert_eq!(after.brief_confirmed_at, None);
        assert_eq!(after.stage, SpecStage::Refine);
        assert_eq!(after.status, SpecStatus::Ready);
        assert!(after.brief_state.unwrap().categories.all_clear());
        // A brief is not a question: nothing is added to the conversation.
        assert!(after.refine_messages.is_empty());
    }

    #[test]
    fn apply_refine_result_question_after_a_brief_clears_the_brief() {
        let conn = migrated_db();
        let spec = spec_with_proposed_brief(&conn, "# B");
        set_status(&conn, &spec.id, SpecStatus::Generating);

        let after = apply_refine_result(&conn, &spec.id, &question_result("Q2?")).unwrap();

        // The agent reopened a question: the old brief is stale.
        assert_eq!(after.brief, None);
        assert_eq!(after.status, SpecStatus::Ready);
        assert_eq!(after.refine_messages.last().map(|m| m.content.as_str()), Some("Q2?"));
        assert_eq!(get_spec_by_id(&conn, &spec.id).unwrap().brief, None);
    }

    #[test]
    fn apply_refine_result_does_not_resurrect_a_cancelled_spec() {
        let conn = migrated_db();
        let spec = spec_with_status(&conn, SpecStatus::Cancelled);

        let after = apply_refine_result(&conn, &spec.id, &question_result("Q?")).unwrap();

        assert_eq!(after.status, SpecStatus::Cancelled);
        // The user cancelled first: the run's outcome is dropped entirely.
        let stored = get_spec_by_id(&conn, &spec.id).unwrap();
        assert_eq!(stored.status, SpecStatus::Cancelled);
        assert!(stored.refine_messages.is_empty());
        assert_eq!(stored.brief_state, None);
    }

    #[test]
    fn append_refine_message_appends_in_order() {
        let conn = migrated_db();
        let spec = spec_with_status(&conn, SpecStatus::Ready);

        append_refine_message(&conn, &spec.id, RefineRole::Agent, "Q1?").unwrap();
        let after = append_refine_message(&conn, &spec.id, RefineRole::User, "A1").unwrap();

        let got: Vec<(RefineRole, &str)> = after
            .refine_messages
            .iter()
            .map(|m| (m.role, m.content.as_str()))
            .collect();
        assert_eq!(got, vec![(RefineRole::Agent, "Q1?"), (RefineRole::User, "A1")]);
        assert_eq!(get_spec_by_id(&conn, &spec.id).unwrap().refine_messages, after.refine_messages);
        // Appending an answer does not change the run state.
        assert_eq!(after.status, SpecStatus::Ready);
    }

    #[test]
    fn append_refine_message_to_a_missing_spec_is_not_found() {
        let conn = migrated_db();
        assert!(matches!(
            append_refine_message(&conn, "nope", RefineRole::User, "A1"),
            Err(AppError::NotFound(_))
        ));
    }

    #[test]
    fn confirm_brief_moves_to_generate_and_saves_the_edit() {
        let conn = migrated_db();
        let spec = spec_with_proposed_brief(&conn, "# B");

        let after = confirm_brief(&conn, &spec.id, Some("# B edited")).unwrap();

        assert_eq!(after.stage, SpecStage::Generate);
        assert_eq!(after.brief.as_deref(), Some("# B edited"));
        assert!(after.brief_confirmed_at.is_some());
        assert_eq!(get_spec_by_id(&conn, &spec.id).unwrap().stage, SpecStage::Generate);
    }

    #[test]
    fn confirm_brief_without_an_edit_keeps_the_stored_brief() {
        let conn = migrated_db();
        let spec = spec_with_proposed_brief(&conn, "# B");

        let after = confirm_brief(&conn, &spec.id, None).unwrap();

        assert_eq!(after.stage, SpecStage::Generate);
        assert_eq!(after.brief.as_deref(), Some("# B"));
        assert!(after.brief_confirmed_at.is_some());
    }

    #[test]
    fn confirm_brief_without_a_brief_is_rejected() {
        let conn = migrated_db();
        let spec = spec_with_status(&conn, SpecStatus::Ready);

        assert!(matches!(confirm_brief(&conn, &spec.id, None), Err(AppError::Validation(_))));
        // A blank edit is no brief either.
        let proposed = spec_with_proposed_brief(&conn, "# B");
        assert!(matches!(
            confirm_brief(&conn, &proposed.id, Some("  \n ")),
            Err(AppError::Validation(_))
        ));
        let stored = get_spec_by_id(&conn, &proposed.id).unwrap();
        assert_eq!(stored.stage, SpecStage::Refine);
        assert_eq!(stored.brief.as_deref(), Some("# B"));
        assert_eq!(stored.brief_confirmed_at, None);
    }

    #[test]
    fn confirm_brief_with_open_categories_is_a_conflict() {
        let conn = migrated_db();
        let spec = spec_with_proposed_brief(&conn, "# B");
        let mut open = categories(CategoryState::Clear);
        open.ui_flow = CategoryState::Ambiguous;
        let before = update_spec(
            &conn,
            &spec.id,
            &UpdateSpecInput {
                brief_state: Some(Some(BriefState { categories: open, security_findings: vec![] })),
                ..Default::default()
            },
        )
        .unwrap();

        match confirm_brief(&conn, &spec.id, Some("# B edited")) {
            Err(AppError::Conflict(msg)) => assert_eq!(msg, BRIEF_HAS_OPEN_QUESTIONS),
            other => panic!("expected a conflict, got {other:?}"),
        }

        let stored = get_spec_by_id(&conn, &spec.id).unwrap();
        assert_eq!(stored.stage, SpecStage::Refine);
        assert_eq!(stored.brief.as_deref(), Some("# B"));
        assert_eq!(stored.brief_confirmed_at, None);
        assert_eq!(stored.brief_state, before.brief_state);
    }

    #[test]
    fn confirm_brief_without_a_brief_state_is_a_conflict() {
        let conn = migrated_db();
        let spec = spec_with_status(&conn, SpecStatus::Ready);
        update_spec(
            &conn,
            &spec.id,
            &UpdateSpecInput { brief: Some(Some("# B".into())), ..Default::default() },
        )
        .unwrap();

        assert!(matches!(confirm_brief(&conn, &spec.id, None), Err(AppError::Conflict(_))));
        let stored = get_spec_by_id(&conn, &spec.id).unwrap();
        assert_eq!(stored.stage, SpecStage::Refine);
        assert_eq!(stored.brief_confirmed_at, None);
    }

    #[test]
    fn confirm_brief_while_generating_is_rejected() {
        let conn = migrated_db();
        let spec = spec_with_proposed_brief(&conn, "# B");
        set_status(&conn, &spec.id, SpecStatus::Generating);

        assert!(confirm_brief(&conn, &spec.id, Some("# B edited")).is_err());
        let stored = get_spec_by_id(&conn, &spec.id).unwrap();
        assert_eq!(stored.stage, SpecStage::Refine);
        assert_eq!(stored.brief.as_deref(), Some("# B"));
        assert_eq!(stored.brief_confirmed_at, None);
    }

    #[test]
    fn confirm_brief_outside_refine_is_rejected() {
        let conn = migrated_db();
        let spec = spec_with_proposed_brief(&conn, "# B");
        let confirmed = confirm_brief(&conn, &spec.id, None).unwrap();

        assert!(confirm_brief(&conn, &spec.id, Some("# again")).is_err());
        let stored = get_spec_by_id(&conn, &spec.id).unwrap();
        assert_eq!(stored.brief.as_deref(), Some("# B"));
        assert_eq!(stored.brief_confirmed_at, confirmed.brief_confirmed_at);
    }

    #[test]
    fn reopen_brief_returns_to_refine() {
        let conn = migrated_db();
        let spec = spec_with_proposed_brief(&conn, "# B");
        confirm_brief(&conn, &spec.id, None).unwrap();

        let after = reopen_brief(&conn, &spec.id).unwrap();

        assert_eq!(after.stage, SpecStage::Refine);
        assert_eq!(after.brief_confirmed_at, None);
        assert_eq!(after.brief.as_deref(), Some("# B"));
        let stored = get_spec_by_id(&conn, &spec.id).unwrap();
        assert_eq!(stored.stage, SpecStage::Refine);
        assert_eq!(stored.brief_confirmed_at, None);
    }

    #[test]
    fn reopen_brief_is_rejected_in_refine_or_while_generating() {
        let conn = migrated_db();
        let spec = spec_with_proposed_brief(&conn, "# B");
        assert!(reopen_brief(&conn, &spec.id).is_err(), "already in refine");

        confirm_brief(&conn, &spec.id, None).unwrap();
        set_status(&conn, &spec.id, SpecStatus::Generating);
        assert!(reopen_brief(&conn, &spec.id).is_err(), "a run is in progress");
        assert_eq!(get_spec_by_id(&conn, &spec.id).unwrap().stage, SpecStage::Generate);
    }

    fn user_messages(spec: &Spec) -> Vec<&str> {
        spec.refine_messages
            .iter()
            .filter(|m| m.role == RefineRole::User)
            .map(|m| m.content.as_str())
            .collect()
    }

    #[test]
    fn ensure_can_start_refine_allows_start_retry_and_never_started_ready() {
        let conn = migrated_db();
        for status in [SpecStatus::Draft, SpecStatus::Failed, SpecStatus::Cancelled] {
            let spec = spec_with_status(&conn, status.clone());
            assert!(ensure_can_start_refine(&spec).is_ok(), "{status}");
        }
        // Legacy: ready, no refine messages, no brief.
        let legacy = spec_with_status(&conn, SpecStatus::Ready);
        assert!(ensure_can_start_refine(&legacy).is_ok());
        // Ready after the agent asked a question.
        let asked = spec_with_status(&conn, SpecStatus::Ready);
        let asked = append_refine_message(&conn, &asked.id, RefineRole::Agent, "Q1?").unwrap();
        assert!(matches!(ensure_can_start_refine(&asked), Err(AppError::Validation(_))));
        // Ready with a brief.
        let briefed = spec_with_status(&conn, SpecStatus::Ready);
        let briefed = update_spec(
            &conn,
            &briefed.id,
            &UpdateSpecInput { brief: Some(Some("# Brief".into())), ..Default::default() },
        )
        .unwrap();
        assert!(matches!(ensure_can_start_refine(&briefed), Err(AppError::Validation(_))));
        // Generating.
        let running = spec_with_status(&conn, SpecStatus::Generating);
        assert!(matches!(ensure_can_start_refine(&running), Err(AppError::Validation(_))));
    }

    #[test]
    fn begin_refine_turn_starts_a_legacy_ready_spec_without_messages() {
        let conn = migrated_db();
        let spec = spec_with_status(&conn, SpecStatus::Ready);
        update_spec(
            &conn,
            &spec.id,
            &UpdateSpecInput { draft_spec: Some(Some("# Draft".into())), ..Default::default() },
        )
        .unwrap();

        let started = begin_refine_turn(&conn, &spec.id, None).unwrap();

        assert_eq!(started.previous_status, SpecStatus::Ready);
        assert_eq!(started.spec.status, SpecStatus::Generating);
        assert!(started.spec.refine_messages.is_empty());
        assert_eq!(get_spec_by_id(&conn, &spec.id).unwrap().status, SpecStatus::Generating);
    }

    #[test]
    fn begin_refine_turn_without_answer_rejects_ready_after_a_question() {
        let conn = migrated_db();
        let spec = spec_with_status(&conn, SpecStatus::Ready);
        let before = append_refine_message(&conn, &spec.id, RefineRole::Agent, "Q1?").unwrap();

        assert!(matches!(begin_refine_turn(&conn, &spec.id, None), Err(AppError::Validation(_))));

        let after = get_spec_by_id(&conn, &spec.id).unwrap();
        assert_eq!(after.status, SpecStatus::Ready);
        assert_eq!(after.refine_messages, before.refine_messages);
    }

    #[test]
    fn begin_refine_turn_with_an_answer_appends_it_once_and_sets_generating() {
        let conn = migrated_db();
        let spec = spec_with_status(&conn, SpecStatus::Generating);
        apply_refine_result(&conn, &spec.id, &question_result("Q1?")).unwrap();

        let started = begin_refine_turn(&conn, &spec.id, Some("A1")).unwrap();

        assert_eq!(started.previous_status, SpecStatus::Ready);
        assert_eq!(started.spec.status, SpecStatus::Generating);
        let got: Vec<(RefineRole, &str)> = started
            .spec
            .refine_messages
            .iter()
            .map(|m| (m.role, m.content.as_str()))
            .collect();
        assert_eq!(got, vec![(RefineRole::Agent, "Q1?"), (RefineRole::User, "A1")]);
        let stored = get_spec_by_id(&conn, &spec.id).unwrap();
        assert_eq!(stored.status, SpecStatus::Generating);
        assert_eq!(stored.refine_messages, started.spec.refine_messages);
    }

    #[test]
    fn begin_refine_turn_rejects_a_spec_that_is_generating() {
        let conn = migrated_db();
        let spec = spec_with_status(&conn, SpecStatus::Generating);

        match begin_refine_turn(&conn, &spec.id, Some("A1")) {
            Err(AppError::Conflict(msg)) => assert_eq!(msg, AGENT_STILL_THINKING),
            other => panic!("expected a conflict, got {other:?}"),
        }
        assert!(begin_refine_turn(&conn, &spec.id, None).is_err());
        let stored = get_spec_by_id(&conn, &spec.id).unwrap();
        assert!(stored.refine_messages.is_empty());
        assert_eq!(stored.status, SpecStatus::Generating);
    }

    #[test]
    fn begin_refine_turn_rejects_a_spec_outside_refine() {
        let conn = migrated_db();
        let spec = spec_with_proposed_brief(&conn, "# B");
        // Confirmed while the turn was starting.
        confirm_brief(&conn, &spec.id, None).unwrap();

        assert!(begin_refine_turn(&conn, &spec.id, Some("A1")).is_err());
        set_status(&conn, &spec.id, SpecStatus::Failed);
        assert!(begin_refine_turn(&conn, &spec.id, None).is_err());

        let stored = get_spec_by_id(&conn, &spec.id).unwrap();
        assert_eq!(stored.stage, SpecStage::Generate);
        assert_eq!(stored.status, SpecStatus::Failed);
        assert!(stored.refine_messages.is_empty());
    }

    #[test]
    fn a_second_begin_refine_turn_right_after_the_first_is_rejected() {
        let conn = migrated_db();
        let spec = spec_with_status(&conn, SpecStatus::Generating);
        apply_refine_result(&conn, &spec.id, &question_result("Q1?")).unwrap();

        begin_refine_turn(&conn, &spec.id, Some("A1")).unwrap();
        assert!(matches!(
            begin_refine_turn(&conn, &spec.id, Some("A1")),
            Err(AppError::Conflict(_))
        ));
        assert!(begin_refine_turn(&conn, &spec.id, None).is_err());

        let stored = get_spec_by_id(&conn, &spec.id).unwrap();
        assert_eq!(user_messages(&stored), vec!["A1"]);
        assert_eq!(stored.status, SpecStatus::Generating);
    }

    #[test]
    fn begin_refine_turn_without_an_answer_starts_or_retries_without_a_message() {
        let conn = migrated_db();
        for status in [SpecStatus::Draft, SpecStatus::Failed, SpecStatus::Cancelled] {
            let spec = spec_with_status(&conn, status.clone());
            let started = begin_refine_turn(&conn, &spec.id, None).unwrap();
            assert_eq!(started.previous_status, status);
            assert_eq!(started.spec.status, SpecStatus::Generating);
            assert!(started.spec.refine_messages.is_empty());
        }
        // A ready spec that already had a turn waits for the user's answer.
        let ready = spec_with_status(&conn, SpecStatus::Ready);
        append_refine_message(&conn, &ready.id, RefineRole::Agent, "Q1?").unwrap();
        assert!(matches!(begin_refine_turn(&conn, &ready.id, None), Err(AppError::Validation(_))));
        assert_eq!(get_spec_by_id(&conn, &ready.id).unwrap().status, SpecStatus::Ready);
    }

    #[test]
    fn reset_interrupted_specs_keeps_refine_messages() {
        let conn = migrated_db();
        let spec = spec_with_status(&conn, SpecStatus::Ready);
        append_refine_message(&conn, &spec.id, RefineRole::Agent, "Q1?").unwrap();
        let before = append_refine_message(&conn, &spec.id, RefineRole::User, "A1").unwrap();
        set_status(&conn, &spec.id, SpecStatus::Generating);

        assert_eq!(reset_interrupted_specs(&conn).unwrap(), 1);

        let after = get_spec_by_id(&conn, &spec.id).unwrap();
        // Failed, so Retry re-runs the turn with the stored answer.
        assert_eq!(after.status, SpecStatus::Failed);
        assert_eq!(after.stage, SpecStage::Refine);
        assert_eq!(after.refine_messages, before.refine_messages);
        assert!(begin_refine_turn(&conn, &spec.id, None).is_ok());
    }

    #[test]
    fn restore_after_failed_start_fails_a_refine_spec_so_retry_reuses_the_answer() {
        let conn = migrated_db();
        let spec = spec_with_status(&conn, SpecStatus::Generating);
        apply_refine_result(&conn, &spec.id, &question_result("Q1?")).unwrap();
        let started = begin_refine_turn(&conn, &spec.id, Some("A1")).unwrap();
        assert_eq!(started.previous_status, SpecStatus::Ready);

        let after = restore_after_failed_start(&conn, &spec.id, started.previous_status).unwrap();

        assert_eq!(after.status, SpecStatus::Failed);
        assert_eq!(get_spec_by_id(&conn, &spec.id).unwrap().status, SpecStatus::Failed);
        // Retry needs no new answer, and the answer is stored once.
        let retried = begin_refine_turn(&conn, &spec.id, None).unwrap();
        assert_eq!(user_messages(&retried.spec), vec!["A1"]);

        // A first start that fails goes to failed too, not back to draft.
        let fresh = spec_with_status(&conn, SpecStatus::Draft);
        let started = begin_refine_turn(&conn, &fresh.id, None).unwrap();
        let after = restore_after_failed_start(&conn, &fresh.id, started.previous_status).unwrap();
        assert_eq!(after.status, SpecStatus::Failed);
    }

    #[test]
    fn restore_after_failed_start_puts_back_the_previous_status_outside_refine() {
        let conn = migrated_db();
        for previous in [SpecStatus::Draft, SpecStatus::Ready] {
            let spec = generating_spec(&conn, SpecStage::Generate, None, None);

            let after = restore_after_failed_start(&conn, &spec.id, previous.clone()).unwrap();

            assert_eq!(after.status, previous);
            assert_eq!(status_of(&conn, &spec.id), previous);
        }
    }

    #[test]
    fn restore_after_failed_start_of_a_missing_spec_is_not_found() {
        let conn = migrated_db();
        assert!(matches!(
            restore_after_failed_start(&conn, "nope", SpecStatus::Draft),
            Err(AppError::NotFound(_))
        ));
    }
}
