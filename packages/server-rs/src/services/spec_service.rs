//! Spec service for managing spec agent specifications.
//!
//! Uses the `specs` table (created in migration 12).
//! Functions take `&Connection` as first arg and return `Result<T, AppError>`.

use rusqlite::{Connection, Row};
use tracing::{debug, info, warn};

use crate::agent::sdd_output::{GenerateResult, RefineResult, ValidateResult};
use crate::db::Database;
use crate::error::AppError;
use crate::models::sdd::{
    BriefState, GeneratedTask, RefineMessage, RefineRole, SpecStage, Validation, ValidationOverride,
};
use crate::models::spec::{CreateSpecInput, Spec, SpecStatus, UpdateSpecInput};
use crate::services::task_event_service::{self, PersistEvent};
use crate::utils::{truncate, SSEEvent, SSEEventType};

// ============================================================================
// Column list
// ============================================================================

const SPEC_COLUMNS: &str = "\
    id, repository_id, title, user_input, draft_spec, final_spec, \
    agent_type, agent_model, status, task_id, created_at, updated_at, approved_at, \
    agent_effort, stage, brief, brief_state, brief_confirmed_at, refine_messages, \
    generated_tasks, generate_messages, validation, validation_override, \
    branch_name, base_branch, base_commit, pr_task_id";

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
///   20:generate_messages, 21:validation, 22:validation_override, 23:branch_name,
///   24:base_branch, 25:base_commit, 26:pr_task_id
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
        branch_name: row.get(23)?,
        base_branch: row.get(24)?,
        base_commit: row.get(25)?,
        pr_task_id: row.get(26)?,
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

    // Implement-chain fields: Option<Option<String>>
    macro_rules! add_chain_field {
        ($field:ident, $col:literal) => {
            if let Some(ref val) = input.$field {
                sets.push(format!("{} = ?{}", $col, idx));
                values.push(Box::new(val.clone()));
                idx += 1;
            }
        };
    }
    add_chain_field!(branch_name, "branch_name");
    add_chain_field!(base_branch, "base_branch");
    add_chain_field!(base_commit, "base_commit");
    add_chain_field!(pr_task_id, "pr_task_id");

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

/// Why a spec whose implement chain runs can't be deleted.
pub const CHAIN_RUNNING_DELETE: &str =
    "The spec's tasks are running. Stop the agent first.";

/// The tasks a spec delete changed, so the caller can tell clients.
#[derive(Debug, Default, PartialEq)]
pub struct DeletedSpec {
    /// The spec's chain tasks and PR card, deleted with it.
    pub deleted_tasks: Vec<String>,
    /// Other tasks created from the spec, which only lost their link.
    pub unlinked_tasks: Vec<String>,
}

/// Deletes a spec by its ID.
///
/// Specs are disposable: once a task exists, its code is the source of truth.
/// A sent spec's chain tasks and PR card are deleted with it (see
/// `spec_chain_service::delete_chain_tasks`), but never while its chain holds
/// the checkout: while it runs (`sent` + `generating`) or its PR card creates
/// the PR (`approved`) (`Conflict`, [`CHAIN_RUNNING_DELETE`]). Any other task
/// created from the spec stays and only loses its link (`tasks.spec_id`, whose
/// foreign key would otherwise reject the delete). All of it happens in one
/// transaction, chain tasks first; only database rows change.
///
/// Returns `AppError::NotFound` if the spec didn't exist (nothing changes).
pub fn delete_spec(conn: &Connection, id: &str) -> Result<DeletedSpec, AppError> {
    info!(id = id, "Deleting spec");

    // Dropping `tx` on an early return rolls back.
    let tx = conn.unchecked_transaction().map_err(AppError::Database)?;

    get_spec_by_id(&tx, id)?;
    if chain_holds_checkout(&tx, "s.id = ?1", &[&id])? {
        return Err(AppError::Conflict(CHAIN_RUNNING_DELETE.to_string()));
    }

    let deleted_tasks = crate::services::spec_chain_service::delete_chain_tasks(&tx, id)?;

    let unlinked_tasks: Vec<String> = {
        let mut stmt = tx
            .prepare("UPDATE tasks SET spec_id = NULL WHERE spec_id = ?1 RETURNING id")
            .map_err(AppError::Database)?;
        let rows = stmt
            .query_map([id], |row| row.get(0))
            .map_err(AppError::Database)?;
        rows.collect::<Result<_, _>>().map_err(AppError::Database)?
    };

    tx.execute("DELETE FROM specs WHERE id = ?1", [id])
        .map_err(AppError::Database)?;

    tx.commit().map_err(AppError::Database)?;
    info!(
        id = id,
        deleted_tasks = ?deleted_tasks,
        unlinked_tasks = ?unlinked_tasks,
        "Spec deleted successfully"
    );
    Ok(DeletedSpec { deleted_tasks, unlinked_tasks })
}

/// Deletes every spec of a repository as [`delete_spec`] does: their chain
/// tasks and PR cards go with them, other tasks created from them only lose
/// their link. Then the repository itself can be deleted:
/// `specs.repository_id` references it. Returns the deleted specs, so the
/// caller can remove their attachment directories once the transaction
/// commits (the attachment rows go with the specs, the files do not), and the
/// deleted chain tasks, so it can tell clients.
///
/// Refused with [`CHAIN_RUNNING_DELETE`] (`Conflict`), changing nothing,
/// while a chain of the repository holds its checkout: it runs, or its PR
/// card is creating the PR. Only database rows change.
///
/// Part of a larger delete: run it in the caller's transaction.
pub fn delete_specs_for_repository(conn: &Connection, repository_id: &str) -> Result<DeletedSpecs, AppError> {
    if chain_holds_checkout(conn, "s.repository_id = ?1", &[&repository_id])? {
        return Err(AppError::Conflict(CHAIN_RUNNING_DELETE.to_string()));
    }

    let spec_ids: Vec<String> = {
        let mut stmt = conn
            .prepare("SELECT id FROM specs WHERE repository_id = ?1")
            .map_err(AppError::Database)?;
        let rows = stmt
            .query_map([repository_id], |row| row.get(0))
            .map_err(AppError::Database)?;
        rows.collect::<Result<_, _>>().map_err(AppError::Database)?
    };
    let mut deleted_tasks = Vec::new();
    for spec_id in &spec_ids {
        deleted_tasks.extend(crate::services::spec_chain_service::delete_chain_tasks(conn, spec_id)?);
    }

    conn.execute(
        "UPDATE tasks SET spec_id = NULL \
         WHERE spec_id IN (SELECT id FROM specs WHERE repository_id = ?1)",
        [repository_id],
    )
    .map_err(AppError::Database)?;
    let spec_ids = delete_specs_returning_ids(
        conn,
        "DELETE FROM specs WHERE repository_id = ?1 RETURNING id",
        &[&repository_id],
    )?;
    Ok(DeletedSpecs { spec_ids, deleted_tasks })
}

/// What [`delete_specs_for_repository`] deleted, so the caller can tell
/// clients and remove the specs' attachment directories.
#[derive(Debug, Default, PartialEq)]
pub struct DeletedSpecs {
    /// The deleted specs.
    pub spec_ids: Vec<String>,
    /// Their chain tasks and PR cards, deleted with them.
    pub deleted_tasks: Vec<String>,
}

/// Why every spec can't be deleted (data import or reset) while a chain runs.
pub const CHAIN_RUNNING_DATA: &str =
    "A spec's tasks are running. Stop the agent first.";

/// A spec row `s` whose implement chain holds the repository's checkout: it
/// runs (`sent` + `generating`), or its PR card is creating the PR
/// (`approved`), which leaves the spec's status alone.
const CHAIN_HOLDS_CHECKOUT: &str = "(s.stage = 'sent' AND s.status = 'generating') \
     OR EXISTS (SELECT 1 FROM tasks t \
                WHERE t.spec_id = s.id AND t.kind = 'spec_pr' AND t.status = 'approved')";

/// Whether a spec matching `filter` (a condition on `specs s`) has a chain
/// that holds its checkout (see [`CHAIN_HOLDS_CHECKOUT`]).
fn chain_holds_checkout(
    conn: &Connection,
    filter: &str,
    params: &[&dyn rusqlite::types::ToSql],
) -> Result<bool, AppError> {
    let sql = format!(
        "SELECT EXISTS (SELECT 1 FROM specs s WHERE ({filter}) AND ({CHAIN_HOLDS_CHECKOUT}))"
    );
    conn.query_row(&sql, params, |row| row.get(0))
        .map_err(AppError::Database)
}

/// Deletes every spec, unlinking all tasks created from one, so tasks and
/// repositories can be deleted next: `specs.task_id` and
/// `specs.repository_id` reference them. Returns the IDs of the deleted specs
/// (see [`delete_specs_for_repository`]).
///
/// Refused with [`CHAIN_RUNNING_DATA`] (`Conflict`), changing nothing, while
/// any chain holds its checkout: it runs, or its PR card is creating the PR.
///
/// Part of a larger delete: run it in the caller's transaction.
pub fn delete_all_specs(conn: &Connection) -> Result<Vec<String>, AppError> {
    if chain_holds_checkout(conn, "1 = 1", &[])? {
        return Err(AppError::Conflict(CHAIN_RUNNING_DATA.to_string()));
    }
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
    "Spec agent run was interrupted (server restarted). Retry to run it again.";

/// Resets every spec still `generating` to a status the user can retry from.
/// Called once at startup, before serving: no agent survives a restart, so a
/// `generating` spec was interrupted (crash, kill) and would otherwise show
/// "Generating" forever.
///
/// - `failed` in stage `refine`, `generate` or `validate`, so Retry re-runs
///   the interrupted run from the stored state (see
///   [`restore_after_failed_start`]);
/// - otherwise `ready` if it has a non-empty draft (from its last successful
///   run; ready without a task is refinable) or a task (it was approved: ready
///   with a task is its approved state, while `draft` would let it be approved
///   into a second task);
/// - `draft` otherwise.
///
/// A spec in stage `sent` is never touched: while its implement chain runs it
/// is `generating`, and `spec_chain_service::reset_interrupted_chains` (called
/// first at startup) settles it together with its tasks.
///
/// Also persists one `warn` log event per reset spec through the same
/// `event_logs` insert the SSE emitter uses, so the spec's log says why the
/// run stopped, and for each spec left `failed` an `error` event with the
/// same text: the run's failure reason, which the log stream replays as its
/// terminal error (see `routes::specs::terminal_error_message`). Status
/// changes and events are one transaction. Returns how many specs were reset.
pub fn reset_interrupted_specs(conn: &Connection) -> Result<usize, AppError> {
    let now = chrono::Utc::now().to_rfc3339();
    let tx = conn.unchecked_transaction().map_err(AppError::Database)?;

    // `(id, new status)` of every reset spec.
    let reset: Vec<(String, String)> = {
        let mut stmt = tx
            .prepare(
                "UPDATE specs SET status = CASE \
                     WHEN stage IN (?5, ?7, ?8) THEN ?6 \
                     WHEN task_id IS NOT NULL OR TRIM(COALESCE(draft_spec, '')) <> '' THEN ?1 \
                     ELSE ?2 END, \
                 updated_at = ?3 \
                 WHERE status = ?4 AND stage != ?9 \
                 RETURNING id, status",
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
                    SpecStage::Generate.as_str(),
                    SpecStage::Validate.as_str(),
                    SpecStage::Sent.as_str(),
                ],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(AppError::Database)?;
        rows.collect::<Result<_, _>>().map_err(AppError::Database)?
    };

    let event = |id: &str, event: SSEEvent| PersistEvent {
        entity_id: id.to_string(),
        entity_type: "spec".to_string(),
        event,
        timestamp: now.clone(),
    };
    let mut events = Vec::new();
    for (id, status) in &reset {
        // Same shape as `SSEEmitter::emit_log`, so the spec log replays it.
        events.push(event(
            id,
            SSEEvent {
                event_type: SSEEventType::Log,
                data: serde_json::json!({
                    "timestamp": now,
                    "level": "warn",
                    "message": INTERRUPTED_RUN_MESSAGE,
                }),
            },
        ));
        // Same shape as `SSEEmitter::emit_error`.
        if status == SpecStatus::Failed.as_str() {
            events.push(event(
                id,
                SSEEvent {
                    event_type: SSEEventType::Error,
                    data: serde_json::json!({ "message": INTERRUPTED_RUN_MESSAGE }),
                },
            ));
        }
    }
    task_event_service::insert_events(&tx, &events)?;

    tx.commit().map_err(AppError::Database)?;
    Ok(reset.len())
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
/// A question keeps the stored brief, which may hold the user's own edits, for
/// the next turn to work on. It can't be confirmed meanwhile (see
/// [`has_pending_question`]).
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
    }
    if let Some(brief) = &result.brief {
        update.brief = Some(Some(brief.clone()));
    }

    let updated = update_spec(&tx, spec_id, &update)?;
    tx.commit().map_err(AppError::Database)?;
    Ok(updated)
}

/// Whether the agent's last question is still unanswered, i.e. the last refine
/// message is the agent's. A proposed brief adds no message.
pub fn has_pending_question(spec: &Spec) -> bool {
    spec.refine_messages
        .last()
        .is_some_and(|m| m.role == RefineRole::Agent)
}

/// Shown when the user confirms a brief while a question is pending or a
/// category is still open.
pub const BRIEF_HAS_OPEN_QUESTIONS: &str =
    "The brief still has open questions. Answer the agent before confirming.";

/// Confirms the proposed brief, optionally with the user's edit, and moves the
/// spec to stage `generate`. Requires stage `refine`, no run in progress, a
/// non-blank brief (the edit if given, otherwise the stored one), no pending
/// question (the agent may ask with every category clear) and every category
/// of the stored `brief_state` clear; a pending question or an open category
/// is a conflict with [`BRIEF_HAS_OPEN_QUESTIONS`].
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
    if !all_clear || has_pending_question(&spec) {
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

/// Stores the user's edit of the proposed brief without confirming it, so that
/// what they ask for next in the chat works on top of it. Requires stage
/// `refine`, no run in progress, a brief already proposed and a non-blank
/// `brief`. Nothing else changes: not the category state, the conversation (a
/// pending question stays pending) or the status.
pub fn save_brief(conn: &Connection, spec_id: &str, brief: &str) -> Result<Spec, AppError> {
    let tx = conn.unchecked_transaction().map_err(AppError::Database)?;
    let spec = get_spec_by_id(&tx, spec_id)?;
    if spec.stage != SpecStage::Refine {
        return Err(AppError::Validation(format!(
            "Only a spec in the refine stage can change its brief (stage: {})",
            spec.stage
        )));
    }
    ensure_no_run_in_progress(&spec)?;
    if spec.brief.as_deref().map_or(true, |b| b.trim().is_empty()) {
        return Err(AppError::Validation(
            "There is no brief to edit yet. Answer the agent's questions first.".to_string(),
        ));
    }
    if brief.trim().is_empty() {
        return Err(AppError::Validation("The brief can't be empty.".to_string()));
    }

    let updated = update_spec(
        &tx,
        spec_id,
        &UpdateSpecInput {
            brief: Some(Some(brief.to_string())),
            ..Default::default()
        },
    )?;
    tx.commit().map_err(AppError::Database)?;
    Ok(updated)
}

/// Takes a confirmed brief back to the refine stage so the user can change
/// it. Requires stage `generate` or `validate` and no run in progress. The
/// brief and the conversation are kept. A `failed` or `cancelled` status
/// belonged to a generate or validate run, so it becomes `ready`: otherwise
/// the refine stage would offer a Retry that runs a refine turn and may
/// replace the brief the user confirmed.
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

    let status = matches!(spec.status, SpecStatus::Failed | SpecStatus::Cancelled)
        .then_some(SpecStatus::Ready);

    // The generated spec and tasks stay stored; the validation no longer
    // matches the brief, so it is stale and any "send anyway" is void.
    let updated = update_spec(
        &tx,
        spec_id,
        &UpdateSpecInput {
            status,
            stage: Some(SpecStage::Refine),
            brief_confirmed_at: Some(None),
            generate_messages: Some(Vec::new()),
            validation: Some(stale_validation(&spec)),
            validation_override: Some(None),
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
            "Can't clarify the idea with status: {other}. Valid statuses: draft, failed, cancelled, or ready before the first turn."
        ))),
    }
}

/// A refine turn [`begin_refine_turn`] marked `generating`.
#[derive(Debug)]
pub struct StartedSpecRun {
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
) -> Result<StartedSpecRun, AppError> {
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
    Ok(StartedSpecRun {
        spec: updated,
        previous_status,
    })
}

/// Puts a spec back after its agent failed to start (undoes
/// [`begin_refine_turn`], [`begin_generate_run`] or [`begin_validate_run`]),
/// in one transaction.
///
/// In stage `refine`, `generate` or `validate` the spec becomes `failed`,
/// whatever it was before: Retry then re-runs the run from the stored state,
/// so an answer or adjustment already saved by `begin_*` is neither lost nor
/// sent (and stored) twice. Other stages go back to `previous_status`.
pub fn restore_after_failed_start(
    conn: &Connection,
    spec_id: &str,
    previous_status: SpecStatus,
) -> Result<Spec, AppError> {
    let tx = conn.unchecked_transaction().map_err(AppError::Database)?;
    let spec = get_spec_by_id(&tx, spec_id)?;
    let status = match spec.stage {
        SpecStage::Refine | SpecStage::Generate | SpecStage::Validate => SpecStatus::Failed,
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

// ============================================================================
// Generate / validate flow
// ============================================================================

/// A generate run starts from stage `generate` (first run) or `validate`
/// (regenerate), with no run in progress.
pub fn ensure_can_start_generate(spec: &Spec) -> Result<(), AppError> {
    if !matches!(spec.stage, SpecStage::Generate | SpecStage::Validate) {
        return Err(AppError::Conflict(format!(
            "The spec is not in the generate or validate stage (stage: {}). Reload it.",
            spec.stage
        )));
    }
    ensure_no_run_in_progress(spec)
}

/// A validate run needs stage `validate`, no run in progress and a generated
/// spec with tasks.
pub fn ensure_can_start_validate(spec: &Spec) -> Result<(), AppError> {
    if spec.stage != SpecStage::Validate {
        return Err(AppError::Conflict(format!(
            "The spec is not in the validate stage (stage: {}). Reload it.",
            spec.stage
        )));
    }
    ensure_no_run_in_progress(spec)?;
    if spec.current_spec().is_none() || spec.generated_tasks.is_empty() {
        return Err(AppError::Validation(
            "Write the spec and tasks before checking for gaps.".to_string(),
        ));
    }
    Ok(())
}

/// Claims a generate run in one transaction: re-checks
/// [`ensure_can_start_generate`], appends the user's `adjustment` to
/// `generate_messages` if given, and sets stage `generate`, status
/// `generating`.
pub fn begin_generate_run(
    conn: &Connection,
    spec_id: &str,
    adjustment: Option<&str>,
) -> Result<StartedSpecRun, AppError> {
    let tx = conn.unchecked_transaction().map_err(AppError::Database)?;
    let spec = get_spec_by_id(&tx, spec_id)?;
    ensure_can_start_generate(&spec)?;

    let previous_status = spec.status.clone();
    let mut update = UpdateSpecInput {
        stage: Some(SpecStage::Generate),
        status: Some(SpecStatus::Generating),
        ..Default::default()
    };
    if let Some(adjustment) = adjustment {
        let mut messages = spec.generate_messages;
        messages.push(RefineMessage {
            role: RefineRole::User,
            content: adjustment.to_string(),
            at: chrono::Utc::now().to_rfc3339(),
        });
        update.generate_messages = Some(messages);
    }
    let updated = update_spec(&tx, spec_id, &update)?;
    tx.commit().map_err(AppError::Database)?;
    Ok(StartedSpecRun {
        spec: updated,
        previous_status,
    })
}

/// Stores what a generate run returned: the spec as the draft (the user's
/// edit, `final_spec`, is superseded), the tasks, and the agent's notes in
/// `generate_messages`. An earlier validation becomes stale (its iteration is
/// kept) and any override is void. Moves to stage `validate`, status `ready`.
///
/// A `cancelled` spec is returned unchanged, like [`apply_refine_result`].
pub fn apply_generate_result(
    conn: &Connection,
    spec_id: &str,
    result: &GenerateResult,
) -> Result<Spec, AppError> {
    let tx = conn.unchecked_transaction().map_err(AppError::Database)?;
    let spec = get_spec_by_id(&tx, spec_id)?;
    if spec.status == SpecStatus::Cancelled {
        return Ok(spec);
    }

    let mut messages = spec.generate_messages.clone();
    messages.push(RefineMessage {
        role: RefineRole::Agent,
        content: result
            .notes
            .clone()
            .unwrap_or_else(|| format!("Generated the spec and {} tasks.", result.tasks.len())),
        at: chrono::Utc::now().to_rfc3339(),
    });
    let updated = update_spec(
        &tx,
        spec_id,
        &UpdateSpecInput {
            draft_spec: Some(Some(result.spec.clone())),
            final_spec: Some(None),
            generated_tasks: Some(result.tasks.clone()),
            generate_messages: Some(messages),
            validation: Some(stale_validation(&spec)),
            validation_override: Some(None),
            stage: Some(SpecStage::Validate),
            status: Some(SpecStatus::Ready),
            ..Default::default()
        },
    )?;
    tx.commit().map_err(AppError::Database)?;
    Ok(updated)
}

/// Claims a validate run in one transaction: re-checks
/// [`ensure_can_start_validate`] and sets the status `generating`.
pub fn begin_validate_run(conn: &Connection, spec_id: &str) -> Result<StartedSpecRun, AppError> {
    let tx = conn.unchecked_transaction().map_err(AppError::Database)?;
    let spec = get_spec_by_id(&tx, spec_id)?;
    ensure_can_start_validate(&spec)?;

    let previous_status = spec.status.clone();
    let updated = update_spec(
        &tx,
        spec_id,
        &UpdateSpecInput {
            status: Some(SpecStatus::Generating),
            ..Default::default()
        },
    )?;
    tx.commit().map_err(AppError::Database)?;
    Ok(StartedSpecRun {
        spec: updated,
        previous_status,
    })
}

/// Stores a validation pass as a fresh validation (iteration = previous + 1,
/// or 1), clears any override and sets the status `ready`. The stage stays.
///
/// A `cancelled` spec is returned unchanged.
pub fn apply_validate_result(
    conn: &Connection,
    spec_id: &str,
    result: &ValidateResult,
) -> Result<Spec, AppError> {
    let tx = conn.unchecked_transaction().map_err(AppError::Database)?;
    let spec = get_spec_by_id(&tx, spec_id)?;
    if spec.status == SpecStatus::Cancelled {
        return Ok(spec);
    }

    let iteration = spec.validation.as_ref().map_or(1, |v| v.iteration + 1);
    let updated = update_spec(
        &tx,
        spec_id,
        &UpdateSpecInput {
            validation: Some(Some(Validation {
                iteration,
                coverage: result.coverage,
                gaps: result.gaps.clone(),
                covered: result.covered.clone(),
                created_at: chrono::Utc::now().to_rfc3339(),
                stale: false,
            })),
            validation_override: Some(None),
            status: Some(SpecStatus::Ready),
            ..Default::default()
        },
    )?;
    tx.commit().map_err(AppError::Database)?;
    Ok(updated)
}

/// Whether a spec in `stage` is still being planned: refine, generate and
/// validate are the stages that run a (read-only) agent of the spec's own.
pub fn is_planned(stage: &SpecStage) -> bool {
    matches!(stage, SpecStage::Refine | SpecStage::Generate | SpecStage::Validate)
}

/// Whether the last generate turn is the user's adjustment, i.e. the next
/// generate run must apply it.
pub fn has_pending_adjustment(spec: &Spec) -> bool {
    spec.generate_messages
        .last()
        .is_some_and(|m| m.role == RefineRole::User)
}

/// Whether a validation should start on its own: a finished, idle spec in
/// stage `validate` whose generated output has no current validation.
pub fn needs_auto_validate(spec: &Spec) -> bool {
    spec.stage == SpecStage::Validate
        && spec.status == SpecStatus::Ready
        && spec.validation.as_ref().map_or(true, |v| v.stale)
        && spec.current_spec().is_some()
        && !spec.generated_tasks.is_empty()
}

/// Records that the user sends the spec on despite the open gaps of the
/// current validation.
pub fn record_validation_override(conn: &Connection, spec_id: &str) -> Result<Spec, AppError> {
    let tx = conn.unchecked_transaction().map_err(AppError::Database)?;
    let spec = get_spec_by_id(&tx, spec_id)?;
    if spec.stage != SpecStage::Validate {
        return Err(AppError::Validation(format!(
            "Gaps can only be accepted in the validate stage (stage: {})",
            spec.stage
        )));
    }
    ensure_no_run_in_progress(&spec)?;
    let validation = match &spec.validation {
        Some(v) if !v.stale => v,
        _ => {
            return Err(AppError::Validation(
                "Check the spec for gaps before accepting them.".to_string(),
            ));
        }
    };
    if validation.gaps.is_empty() {
        return Err(AppError::Validation(
            "The check found no gaps; there is nothing to accept.".to_string(),
        ));
    }

    let updated = update_spec(
        &tx,
        spec_id,
        &UpdateSpecInput {
            validation_override: Some(Some(ValidationOverride {
                iteration: validation.iteration,
                at: chrono::Utc::now().to_rfc3339(),
            })),
            ..Default::default()
        },
    )?;
    tx.commit().map_err(AppError::Database)?;
    Ok(updated)
}

/// Marks the stored validation stale (the spec or tasks it judged changed)
/// and voids any override. The caller decides when that applies.
pub fn mark_validation_stale(conn: &Connection, spec_id: &str) -> Result<Spec, AppError> {
    let tx = conn.unchecked_transaction().map_err(AppError::Database)?;
    let spec = get_spec_by_id(&tx, spec_id)?;
    let updated = update_spec(
        &tx,
        spec_id,
        &UpdateSpecInput {
            validation: Some(stale_validation(&spec)),
            validation_override: Some(None),
            ..Default::default()
        },
    )?;
    tx.commit().map_err(AppError::Database)?;
    Ok(updated)
}

/// The spec's validation marked stale (iteration kept), or `None` without one.
fn stale_validation(spec: &Spec) -> Option<Validation> {
    spec.validation.clone().map(|v| Validation { stale: true, ..v })
}

/// Shown when the user acts on a spec while a run is running or starting.
pub const AGENT_STILL_RUNNING: &str =
    "The agent is still running for this spec. Wait for it to finish.";

fn ensure_no_run_in_progress(spec: &Spec) -> Result<(), AppError> {
    if spec.status == SpecStatus::Generating {
        return Err(AppError::Conflict(AGENT_STILL_RUNNING.to_string()));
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
        format!("{}...", truncate(first_line, 97))
    } else {
        first_line.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::sdd::{GapArtifact, GapKind, ValidationGap};
    use rusqlite::Connection;

    /// Byte 97 is inside a `ñ`.
    #[test]
    fn a_long_default_title_is_cut_between_letters() {
        assert_eq!(default_title_from_input(&"ñ".repeat(60)), format!("{}...", "ñ".repeat(48)));
        assert_eq!(default_title_from_input(&"a".repeat(120)), format!("{}...", "a".repeat(97)));
    }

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
                branch_name TEXT,
                base_branch TEXT,
                base_commit TEXT,
                pr_task_id TEXT,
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
    fn test_update_spec_writes_chain_fields() {
        let conn = setup_db();
        let spec = create_spec(
            &conn,
            &CreateSpecInput {
                repository_id: "repo-1".to_string(),
                user_input: "Chain".to_string(),
                title: None,
                agent_type: None,
                agent_model: None,
                agent_effort: None,
            },
        )
        .unwrap();
        assert_eq!(spec.branch_name, None);
        assert_eq!(spec.pr_task_id, None);

        let updated = update_spec(
            &conn,
            &spec.id,
            &UpdateSpecInput {
                branch_name: Some(Some("spec/chain-12345678".into())),
                base_branch: Some(Some("main".into())),
                base_commit: Some(Some("abc".into())),
                pr_task_id: Some(Some("task-9".into())),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(updated.branch_name.as_deref(), Some("spec/chain-12345678"));
        assert_eq!(updated.base_branch.as_deref(), Some("main"));
        assert_eq!(updated.base_commit.as_deref(), Some("abc"));
        assert_eq!(updated.pr_task_id.as_deref(), Some("task-9"));

        let cleared = update_spec(
            &conn,
            &spec.id,
            &UpdateSpecInput { pr_task_id: Some(None), ..Default::default() },
        )
        .unwrap();
        assert_eq!(cleared.pr_task_id, None);
        assert_eq!(cleared.branch_name.as_deref(), Some("spec/chain-12345678"));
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
        // The production schema: the delete also reads `tasks.kind`.
        let conn = migrated_db();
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

        let deleted = delete_spec(&conn, &spec_id).unwrap();

        assert_eq!(
            deleted,
            DeletedSpec { deleted_tasks: vec![], unlinked_tasks: vec![task_id.clone()] }
        );
        assert!(get_spec_by_id(&conn, &spec_id).is_err());
        assert_eq!(task_spec_id(&conn, &task_id), None);
    }

    #[test]
    fn test_delete_spec_without_task_unlinks_nothing() {
        let conn = migrated_db();
        let spec = spec_with_status(&conn, SpecStatus::Draft);

        assert_eq!(delete_spec(&conn, &spec.id).unwrap(), DeletedSpec::default());
        assert!(get_spec_by_id(&conn, &spec.id).is_err());
    }

    /// Adds a chain row of `kind` (`spec_task` or `spec_pr`) to `spec_id`.
    fn chain_row(conn: &Connection, id: &str, kind: &str, spec_id: &str) {
        conn.execute(
            "INSERT INTO tasks (id, title, description, repo_url, repository_id, spec_id, kind) \
             VALUES (?1, 't', 'd', 'u', 'repo-1', ?2, ?3)",
            [id, spec_id, kind],
        )
        .unwrap();
    }

    #[test]
    fn test_delete_spec_deletes_its_chain_tasks_but_not_while_they_run() {
        let conn = migrated_db();
        let (spec_id, linked) = approved_spec(&conn, "linked-1");
        conn.execute("UPDATE specs SET stage = 'sent', status = 'generating' WHERE id = ?1", [&spec_id])
            .unwrap();
        chain_row(&conn, "t1", "spec_task", &spec_id);
        chain_row(&conn, "card", "spec_pr", &spec_id);
        conn.execute("UPDATE specs SET pr_task_id = 'card' WHERE id = ?1", [&spec_id]).unwrap();

        match delete_spec(&conn, &spec_id) {
            Err(AppError::Conflict(msg)) => assert_eq!(msg, CHAIN_RUNNING_DELETE),
            other => panic!("expected a conflict, got {other:?}"),
        }
        assert!(get_spec_by_id(&conn, &spec_id).is_ok());
        assert_eq!(task_spec_id(&conn, "t1").as_deref(), Some(spec_id.as_str()));
        assert_eq!(task_spec_id(&conn, &linked).as_deref(), Some(spec_id.as_str()));

        conn.execute("UPDATE specs SET status = 'failed' WHERE id = ?1", [&spec_id]).unwrap();
        let deleted = delete_spec(&conn, &spec_id).unwrap();

        assert_eq!(sorted(deleted.deleted_tasks), vec!["card".to_string(), "t1".to_string()]);
        assert_eq!(deleted.unlinked_tasks, vec![linked.clone()]);
        assert!(get_spec_by_id(&conn, &spec_id).is_err());
        let left: Vec<String> = conn
            .prepare("SELECT id FROM tasks ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(left, vec![linked.clone()]);
        assert_eq!(task_spec_id(&conn, &linked), None);
    }

    fn sorted(mut ids: Vec<String>) -> Vec<String> {
        ids.sort();
        ids
    }

    fn assert_chain_conflict<T: std::fmt::Debug>(result: Result<T, AppError>, message: &str) {
        match result {
            Err(AppError::Conflict(msg)) => assert_eq!(msg, message),
            other => panic!("expected a conflict, got {other:?}"),
        }
    }

    fn task_ids(conn: &Connection) -> Vec<String> {
        conn.prepare("SELECT id FROM tasks ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    /// A sent spec of `repo-1` whose chain stopped (`failed`), with one task
    /// (`<prefix>-t1`) and its PR card (`<prefix>-card`) in `card_status`.
    fn stopped_chain_with_card(conn: &Connection, prefix: &str, card_status: &str) -> String {
        let spec = spec_with_status(conn, SpecStatus::Failed);
        conn.execute("UPDATE specs SET stage = 'sent' WHERE id = ?1", [&spec.id]).unwrap();
        let (task, card) = (format!("{prefix}-t1"), format!("{prefix}-card"));
        chain_row(conn, &task, "spec_task", &spec.id);
        chain_row(conn, &card, "spec_pr", &spec.id);
        conn.execute("UPDATE tasks SET status = 'done' WHERE id = ?1", [&task]).unwrap();
        conn.execute("UPDATE tasks SET status = ?2 WHERE id = ?1", [&card, card_status]).unwrap();
        conn.execute("UPDATE specs SET pr_task_id = ?2 WHERE id = ?1", [&spec.id, &card]).unwrap();
        spec.id
    }

    #[test]
    fn test_delete_spec_is_refused_while_its_pr_is_being_created() {
        let conn = migrated_db();
        let spec_id = stopped_chain_with_card(&conn, "a", "approved");
        conn.execute("UPDATE specs SET status = 'ready' WHERE id = ?1", [&spec_id]).unwrap();

        // Create PR holds the card (`approved`) but not the spec's status.
        assert_chain_conflict(delete_spec(&conn, &spec_id), CHAIN_RUNNING_DELETE);
        assert!(get_spec_by_id(&conn, &spec_id).is_ok());
        assert_eq!(task_ids(&conn), vec!["a-card".to_string(), "a-t1".to_string()]);

        conn.execute("UPDATE tasks SET status = 'awaiting_review' WHERE id = 'a-card'", []).unwrap();
        let deleted = delete_spec(&conn, &spec_id).unwrap();
        assert_eq!(sorted(deleted.deleted_tasks), vec!["a-card".to_string(), "a-t1".to_string()]);
        assert!(task_ids(&conn).is_empty());
    }

    #[test]
    fn test_delete_specs_for_repository_deletes_chain_rows_but_not_while_a_chain_holds_the_checkout() {
        let conn = migrated_db();
        conn.execute(
            "INSERT INTO repositories (id, name, url) VALUES ('repo-2', 'Other', 'file:///other')",
            [],
        )
        .unwrap();
        let (linked_spec, linked) = approved_spec(&conn, "linked-1");
        let chain = stopped_chain_with_card(&conn, "a", "approved");
        // Another repository's running chain does not hold this checkout.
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
        conn.execute("UPDATE specs SET stage = 'sent', status = 'generating' WHERE id = ?1", [&other.id])
            .unwrap();
        chain_row(&conn, "other-t1", "spec_task", &other.id);
        conn.execute("UPDATE tasks SET repository_id = 'repo-2' WHERE id = 'other-t1'", []).unwrap();
        let everything = task_ids(&conn);

        // Its PR is being created.
        assert_chain_conflict(delete_specs_for_repository(&conn, "repo-1"), CHAIN_RUNNING_DELETE);
        // Its chain runs.
        conn.execute("UPDATE tasks SET status = 'awaiting_review' WHERE id = 'a-card'", []).unwrap();
        conn.execute("UPDATE specs SET status = 'generating' WHERE id = ?1", [&chain]).unwrap();
        assert_chain_conflict(delete_specs_for_repository(&conn, "repo-1"), CHAIN_RUNNING_DELETE);
        // Refused: nothing changed.
        assert_eq!(task_ids(&conn), everything);
        assert!(get_spec_by_id(&conn, &chain).is_ok());
        assert_eq!(task_spec_id(&conn, &linked).as_deref(), Some(linked_spec.as_str()));

        conn.execute("UPDATE specs SET status = 'ready' WHERE id = ?1", [&chain]).unwrap();
        let deleted = delete_specs_for_repository(&conn, "repo-1").unwrap();

        assert_eq!(sorted(deleted.spec_ids), sorted(vec![linked_spec, chain]));
        assert_eq!(sorted(deleted.deleted_tasks), vec!["a-card".to_string(), "a-t1".to_string()]);
        // No orphaned chain rows: only the unlinked task and the other
        // repository's chain are left.
        assert_eq!(task_ids(&conn), vec![linked.clone(), "other-t1".to_string()]);
        assert_eq!(task_spec_id(&conn, &linked), None);
        assert!(get_spec_by_id(&conn, &other.id).is_ok());
        conn.execute("DELETE FROM repositories WHERE id = 'repo-1'", []).unwrap();
    }

    #[test]
    fn test_delete_all_specs_is_refused_while_a_chain_holds_a_checkout() {
        let conn = migrated_db();
        let chain = stopped_chain_with_card(&conn, "a", "approved");
        let everything = task_ids(&conn);

        assert_chain_conflict(delete_all_specs(&conn), CHAIN_RUNNING_DATA);
        conn.execute("UPDATE tasks SET status = 'awaiting_review' WHERE id = 'a-card'", []).unwrap();
        conn.execute("UPDATE specs SET status = 'generating' WHERE id = ?1", [&chain]).unwrap();
        assert_chain_conflict(delete_all_specs(&conn), CHAIN_RUNNING_DATA);
        assert_eq!(task_ids(&conn), everything);
        assert!(get_spec_by_id(&conn, &chain).is_ok());

        conn.execute("UPDATE specs SET status = 'failed' WHERE id = ?1", [&chain]).unwrap();
        assert_eq!(delete_all_specs(&conn).unwrap(), vec![chain]);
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
        assert_eq!(sorted(deleted.spec_ids), sorted(vec![approved_id, draft.id]));
        assert!(deleted.deleted_tasks.is_empty());
        assert!(get_all_specs(&conn, Some("repo-1")).unwrap().is_empty());
        assert!(get_spec_by_id(&conn, &other.id).is_ok());
        assert_eq!(task_spec_id(&conn, &task_id), None);
        conn.execute("DELETE FROM repositories WHERE id = 'repo-1'", []).unwrap();
    }

    #[test]
    fn test_delete_specs_for_repository_without_specs_returns_no_ids() {
        let conn = migrated_db();
        assert_eq!(delete_specs_for_repository(&conn, "repo-1").unwrap(), DeletedSpecs::default());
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
        let spec = generating_spec(&conn, SpecStage::Closed, Some("# Spec from the last run"), None);

        assert_eq!(reset_interrupted_specs(&conn).unwrap(), 1);
        let after = get_spec_by_id(&conn, &spec.id).unwrap();
        assert_eq!(after.status, SpecStatus::Ready);
        assert_eq!(after.draft_spec.as_deref(), Some("# Spec from the last run"));
        // Not failed, so no failure reason: only the warning.
        let events = task_event_service::get_events_for_entity(&conn, &spec.id).unwrap();
        let types: Vec<SSEEventType> = events.into_iter().map(|e| e.event_type).collect();
        assert_eq!(types, vec![SSEEventType::Log]);
    }

    #[test]
    fn test_reset_interrupted_spec_without_draft_becomes_draft() {
        let conn = setup_db();
        let no_draft = generating_spec(&conn, SpecStage::Closed, None, None);
        let blank_draft = generating_spec(&conn, SpecStage::Closed, Some("   "), None);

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
        let spec = generating_spec(&conn, SpecStage::Closed, None, Some("task-1"));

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
        assert_eq!(task_event_service::get_events_for_entity(&conn, &with_draft.id).unwrap().len(), 2);
    }

    #[test]
    fn test_reset_interrupted_specs_leaves_sent_specs_to_the_chain_reset() {
        let conn = setup_db();
        // A spec whose implement chain was running, legacy-looking or not.
        let with_draft = generating_spec(&conn, SpecStage::Sent, Some("# Spec"), None);
        let without_draft = generating_spec(&conn, SpecStage::Sent, None, None);

        assert_eq!(reset_interrupted_specs(&conn).unwrap(), 0);
        for id in [&with_draft.id, &without_draft.id] {
            assert_eq!(status_of(&conn, id), SpecStatus::Generating);
            assert!(task_event_service::get_events_for_entity(&conn, id).unwrap().is_empty());
        }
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
    fn test_reset_interrupted_specs_logs_a_warning_and_an_error_per_spec() {
        let conn = setup_db();
        let spec = generating_spec(&conn, SpecStage::Generate, Some("# Spec"), None);

        reset_interrupted_specs(&conn).unwrap();
        let events = task_event_service::get_events_for_entity(&conn, &spec.id).unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].event_type, SSEEventType::Log);
        assert_eq!(events[0].data["level"], "warn");
        assert_eq!(events[0].data["message"], INTERRUPTED_RUN_MESSAGE);
        // The error is the run's failure reason (the log stream's terminal
        // error, the dashboard's failed box).
        assert_eq!(events[1].event_type, SSEEventType::Error);
        assert_eq!(events[1].data["message"], INTERRUPTED_RUN_MESSAGE);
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
    fn apply_refine_result_question_after_a_brief_keeps_the_users_text() {
        let conn = migrated_db();
        let spec = spec_with_proposed_brief(&conn, "# B");
        save_brief(&conn, &spec.id, "# MY OWN WORDS").unwrap();
        begin_refine_turn(&conn, &spec.id, Some("Use the queue")).unwrap();

        let after = apply_refine_result(&conn, &spec.id, &question_result("Q2?")).unwrap();

        assert_eq!(after.brief.as_deref(), Some("# MY OWN WORDS"));
        assert_eq!(after.brief_confirmed_at, None);
        assert_eq!(after.status, SpecStatus::Ready);
        assert_eq!(after.refine_messages.last().map(|m| m.content.as_str()), Some("Q2?"));
        assert_eq!(get_spec_by_id(&conn, &spec.id).unwrap().brief, after.brief);
    }

    /// A question asked with every category clear, over a brief already proposed.
    fn spec_with_a_question_over_its_brief(conn: &Connection) -> Spec {
        let spec = spec_with_proposed_brief(conn, "# B");
        begin_refine_turn(conn, &spec.id, Some("Use the queue")).unwrap();
        let question = RefineResult {
            categories: categories(CategoryState::Clear),
            ..question_result("Which queue?")
        };
        apply_refine_result(conn, &spec.id, &question).unwrap()
    }

    fn assert_not_confirmable(conn: &Connection, id: &str) {
        let before = get_spec_by_id(conn, id).unwrap();
        for edit in [None, Some("# B edited")] {
            match confirm_brief(conn, id, edit) {
                Err(AppError::Conflict(msg)) => assert_eq!(msg, BRIEF_HAS_OPEN_QUESTIONS),
                other => panic!("{edit:?}: expected a conflict, got {other:?}"),
            }
        }
        let after = get_spec_by_id(conn, id).unwrap();
        assert_eq!((after.stage, after.brief), (SpecStage::Refine, before.brief));
    }

    #[test]
    fn confirm_brief_is_refused_until_the_pending_question_is_answered_with_a_new_brief() {
        let conn = migrated_db();
        let spec = spec_with_a_question_over_its_brief(&conn);
        assert!(spec.brief_state.as_ref().unwrap().categories.all_clear());
        assert_not_confirmable(&conn, &spec.id);

        // Saving an edit answers nothing.
        let saved = save_brief(&conn, &spec.id, "# MY OWN WORDS").unwrap();
        assert_eq!(saved.brief.as_deref(), Some("# MY OWN WORDS"));
        assert_not_confirmable(&conn, &spec.id);

        begin_refine_turn(&conn, &spec.id, Some("The one we have")).unwrap();
        apply_refine_result(&conn, &spec.id, &brief_result("# B2")).unwrap();

        let confirmed = confirm_brief(&conn, &spec.id, None).unwrap();
        assert_eq!((confirmed.stage, confirmed.brief.as_deref()), (SpecStage::Generate, Some("# B2")));
    }

    /// Only a question leaves the agent's message last: the other ways back to a
    /// brief don't make it unconfirmable.
    #[test]
    fn a_brief_without_a_pending_question_stays_confirmable() {
        let conn = migrated_db();
        // Retry after the run that had the answer failed or was stopped.
        for ended in [SpecStatus::Failed, SpecStatus::Cancelled] {
            let spec = spec_with_a_question_over_its_brief(&conn);
            begin_refine_turn(&conn, &spec.id, Some("The one we have")).unwrap();
            set_status(&conn, &spec.id, ended);
            let retried = begin_refine_turn(&conn, &spec.id, None).unwrap().spec;
            assert!(!has_pending_question(&retried));
            let spec = apply_refine_result(&conn, &spec.id, &brief_result("# B2")).unwrap();
            assert!(!has_pending_question(&spec));

            // "Edit brief" from a later stage.
            confirm_brief(&conn, &spec.id, None).unwrap();
            let reopened = reopen_brief(&conn, &spec.id).unwrap();
            assert!(!has_pending_question(&reopened));
            assert!(confirm_brief(&conn, &spec.id, None).is_ok());
        }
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
    fn reopen_brief_after_a_failed_or_cancelled_run_is_ready() {
        let conn = migrated_db();
        for status in [SpecStatus::Failed, SpecStatus::Cancelled] {
            let spec = spec_with_proposed_brief(&conn, "# B");
            confirm_brief(&conn, &spec.id, None).unwrap();
            set_status(&conn, &spec.id, status.clone());

            let after = reopen_brief(&conn, &spec.id).unwrap();

            // The generate/validate run's failure is not the refine stage's:
            // ready, waiting for the user to confirm the brief again.
            assert_eq!(after.status, SpecStatus::Ready, "{status}");
            assert_eq!(after.stage, SpecStage::Refine, "{status}");
            assert_eq!(status_of(&conn, &spec.id), SpecStatus::Ready, "{status}");
        }

        // Other statuses are kept.
        for status in [SpecStatus::Ready, SpecStatus::Draft] {
            let spec = spec_with_proposed_brief(&conn, "# B");
            confirm_brief(&conn, &spec.id, None).unwrap();
            set_status(&conn, &spec.id, status.clone());
            assert_eq!(reopen_brief(&conn, &spec.id).unwrap().status, status);
        }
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
            let spec = generating_spec(&conn, SpecStage::Sent, None, None);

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

    // ------------------------------------------------------------------
    // Generate / validate flow
    // ------------------------------------------------------------------

    fn task(id: &str) -> GeneratedTask {
        GeneratedTask {
            id: id.to_string(),
            title: format!("Task {id}"),
            description: String::new(),
            user_story: Some("US-1".to_string()),
            touches: vec!["src/a.rs".to_string()],
        }
    }

    fn gap(id: &str) -> ValidationGap {
        ValidationGap {
            id: id.to_string(),
            kind: GapKind::Missing,
            artifact: GapArtifact::Tasks,
            description: "d".to_string(),
        }
    }

    fn generate_result(notes: Option<&str>) -> GenerateResult {
        GenerateResult {
            spec: "# Generated".to_string(),
            tasks: vec![task("T001"), task("T002")],
            notes: notes.map(String::from),
        }
    }

    fn validate_result(gaps: Vec<ValidationGap>) -> ValidateResult {
        ValidateResult {
            coverage: 80,
            gaps,
            covered: vec!["US-1".to_string()],
        }
    }

    fn stored_validation(iteration: u32, gaps: Vec<ValidationGap>, stale: bool) -> Validation {
        Validation {
            iteration,
            coverage: 70,
            gaps,
            covered: Vec::new(),
            created_at: "2026-01-01T00:00:00+00:00".to_string(),
            stale,
        }
    }

    /// A spec in `stage`/`status` with a generated spec and tasks.
    fn generated_spec(conn: &Connection, stage: SpecStage, status: SpecStatus) -> Spec {
        let spec = spec_with_status(conn, status);
        update_spec(
            conn,
            &spec.id,
            &UpdateSpecInput {
                stage: Some(stage),
                draft_spec: Some(Some("# Generated".to_string())),
                generated_tasks: Some(vec![task("T001")]),
                ..Default::default()
            },
        )
        .unwrap()
    }

    fn set_validation(conn: &Connection, id: &str, validation: Option<Validation>) -> Spec {
        update_spec(
            conn,
            id,
            &UpdateSpecInput {
                validation: Some(validation),
                ..Default::default()
            },
        )
        .unwrap()
    }

    #[test]
    fn begin_generate_run_with_an_adjustment_claims_the_run() {
        let conn = migrated_db();
        let spec = generated_spec(&conn, SpecStage::Validate, SpecStatus::Ready);

        let started = begin_generate_run(&conn, &spec.id, Some("More tasks")).unwrap();

        assert_eq!(started.previous_status, SpecStatus::Ready);
        assert_eq!(started.spec.stage, SpecStage::Generate);
        assert_eq!(started.spec.status, SpecStatus::Generating);
        assert_eq!(started.spec.generate_messages.len(), 1);
        assert_eq!(started.spec.generate_messages[0].role, RefineRole::User);
        assert_eq!(started.spec.generate_messages[0].content, "More tasks");
        assert!(has_pending_adjustment(&started.spec));
    }

    #[test]
    fn begin_generate_run_twice_is_a_conflict_and_stores_the_adjustment_once() {
        let conn = migrated_db();
        let spec = generated_spec(&conn, SpecStage::Validate, SpecStatus::Ready);
        begin_generate_run(&conn, &spec.id, Some("Once")).unwrap();

        let second = begin_generate_run(&conn, &spec.id, Some("Once"));

        assert!(matches!(second, Err(AppError::Conflict(_))));
        assert_eq!(get_spec_by_id(&conn, &spec.id).unwrap().generate_messages.len(), 1);
    }

    #[test]
    fn begin_generate_run_from_the_refine_stage_is_a_conflict() {
        let conn = migrated_db();
        let spec = spec_with_status(&conn, SpecStatus::Ready);
        assert_eq!(spec.stage, SpecStage::Refine);

        match begin_generate_run(&conn, &spec.id, None) {
            Err(AppError::Conflict(message)) => assert_eq!(
                message,
                "The spec is not in the generate or validate stage (stage: refine). Reload it."
            ),
            other => panic!("expected a conflict, got {other:?}"),
        }
    }

    #[test]
    fn begin_generate_run_without_an_adjustment_adds_no_message() {
        let conn = migrated_db();
        let spec = generated_spec(&conn, SpecStage::Generate, SpecStatus::Ready);

        let started = begin_generate_run(&conn, &spec.id, None).unwrap();

        assert!(started.spec.generate_messages.is_empty());
        assert!(!has_pending_adjustment(&started.spec));
    }

    #[test]
    fn apply_generate_result_moves_to_validate_and_stores_the_output() {
        let conn = migrated_db();
        let spec = generated_spec(&conn, SpecStage::Generate, SpecStatus::Generating);
        update_spec(
            &conn,
            &spec.id,
            &UpdateSpecInput {
                final_spec: Some(Some("# My edit".to_string())),
                validation: Some(Some(stored_validation(2, vec![gap("V001")], false))),
                validation_override: Some(Some(ValidationOverride {
                    iteration: 2,
                    at: "2026-01-01T00:00:00+00:00".to_string(),
                })),
                ..Default::default()
            },
        )
        .unwrap();

        let after = apply_generate_result(&conn, &spec.id, &generate_result(Some("Split T2"))).unwrap();

        assert_eq!(after.stage, SpecStage::Validate);
        assert_eq!(after.status, SpecStatus::Ready);
        assert_eq!(after.draft_spec.as_deref(), Some("# Generated"));
        assert_eq!(after.final_spec, None);
        assert_eq!(after.generated_tasks.len(), 2);
        assert_eq!(after.generate_messages.len(), 1);
        assert_eq!(after.generate_messages[0].role, RefineRole::Agent);
        assert_eq!(after.generate_messages[0].content, "Split T2");
        let validation = after.validation.expect("validation kept");
        assert!(validation.stale);
        assert_eq!(validation.iteration, 2);
        assert_eq!(after.validation_override, None);
        assert_eq!(get_spec_by_id(&conn, &spec.id).unwrap().stage, SpecStage::Validate);
    }

    #[test]
    fn apply_generate_result_without_notes_writes_a_default_message() {
        let conn = migrated_db();
        let spec = generated_spec(&conn, SpecStage::Generate, SpecStatus::Generating);

        let after = apply_generate_result(&conn, &spec.id, &generate_result(None)).unwrap();

        assert_eq!(after.generate_messages[0].content, "Generated the spec and 2 tasks.");
        assert_eq!(after.validation, None);
    }

    #[test]
    fn apply_generate_result_does_not_resurrect_a_cancelled_spec() {
        let conn = migrated_db();
        let spec = generated_spec(&conn, SpecStage::Generate, SpecStatus::Cancelled);

        let after = apply_generate_result(&conn, &spec.id, &generate_result(None)).unwrap();

        assert_eq!(after.status, SpecStatus::Cancelled);
        assert_eq!(after.stage, SpecStage::Generate);
        assert_eq!(after.generated_tasks.len(), 1);
        assert!(after.generate_messages.is_empty());
    }

    #[test]
    fn begin_validate_run_without_tasks_is_a_validation_error() {
        let conn = migrated_db();
        let spec = spec_with_status(&conn, SpecStatus::Ready);
        update_spec(
            &conn,
            &spec.id,
            &UpdateSpecInput {
                stage: Some(SpecStage::Validate),
                draft_spec: Some(Some("# Spec".to_string())),
                ..Default::default()
            },
        )
        .unwrap();

        match begin_validate_run(&conn, &spec.id) {
            Err(AppError::Validation(message)) => {
                assert_eq!(message, "Write the spec and tasks before checking for gaps.")
            }
            other => panic!("expected a validation error, got {other:?}"),
        }
    }

    #[test]
    fn begin_validate_run_outside_the_validate_stage_is_a_conflict() {
        let conn = migrated_db();
        let spec = generated_spec(&conn, SpecStage::Generate, SpecStatus::Ready);

        match begin_validate_run(&conn, &spec.id) {
            Err(AppError::Conflict(message)) => assert_eq!(
                message,
                "The spec is not in the validate stage (stage: generate). Reload it."
            ),
            other => panic!("expected a conflict, got {other:?}"),
        }
    }

    #[test]
    fn begin_validate_run_claims_once_and_refuses_while_generating() {
        let conn = migrated_db();
        let spec = generated_spec(&conn, SpecStage::Validate, SpecStatus::Ready);

        let started = begin_validate_run(&conn, &spec.id).unwrap();
        assert_eq!(started.previous_status, SpecStatus::Ready);
        assert_eq!(started.spec.status, SpecStatus::Generating);
        assert_eq!(started.spec.stage, SpecStage::Validate);

        assert!(matches!(begin_validate_run(&conn, &spec.id), Err(AppError::Conflict(_))));
    }

    #[test]
    fn apply_validate_result_counts_iterations_and_clears_the_override() {
        let conn = migrated_db();
        let spec = generated_spec(&conn, SpecStage::Validate, SpecStatus::Generating);

        let first = apply_validate_result(&conn, &spec.id, &validate_result(vec![gap("V001")])).unwrap();
        let validation = first.validation.as_ref().unwrap();
        assert_eq!(validation.iteration, 1);
        assert_eq!(validation.coverage, 80);
        assert_eq!(validation.gaps.len(), 1);
        assert_eq!(validation.covered, vec!["US-1".to_string()]);
        assert!(!validation.stale);
        assert_eq!(first.status, SpecStatus::Ready);
        assert_eq!(first.stage, SpecStage::Validate);

        update_spec(
            &conn,
            &spec.id,
            &UpdateSpecInput {
                status: Some(SpecStatus::Generating),
                validation_override: Some(Some(ValidationOverride {
                    iteration: 1,
                    at: "2026-01-01T00:00:00+00:00".to_string(),
                })),
                ..Default::default()
            },
        )
        .unwrap();
        let second = apply_validate_result(&conn, &spec.id, &validate_result(vec![])).unwrap();
        assert_eq!(second.validation.as_ref().unwrap().iteration, 2);
        assert!(!second.validation.as_ref().unwrap().stale);
        assert_eq!(second.validation_override, None);
    }

    #[test]
    fn apply_validate_result_does_not_resurrect_a_cancelled_spec() {
        let conn = migrated_db();
        let spec = generated_spec(&conn, SpecStage::Validate, SpecStatus::Cancelled);

        let after = apply_validate_result(&conn, &spec.id, &validate_result(vec![])).unwrap();

        assert_eq!(after.status, SpecStatus::Cancelled);
        assert_eq!(after.validation, None);
    }

    #[test]
    fn needs_auto_validate_follows_the_table() {
        let conn = migrated_db();
        let ready = generated_spec(&conn, SpecStage::Validate, SpecStatus::Ready);
        assert!(needs_auto_validate(&ready), "ready + no validation");

        let stale = Spec {
            validation: Some(stored_validation(1, vec![], true)),
            ..ready.clone()
        };
        assert!(needs_auto_validate(&stale), "ready + stale");

        let fresh = Spec {
            validation: Some(stored_validation(1, vec![], false)),
            ..ready.clone()
        };
        assert!(!needs_auto_validate(&fresh), "ready + fresh");

        for status in [SpecStatus::Generating, SpecStatus::Failed] {
            let other = Spec {
                status,
                ..ready.clone()
            };
            assert!(!needs_auto_validate(&other), "status {}", other.status);
        }

        let no_tasks = Spec {
            generated_tasks: Vec::new(),
            ..ready.clone()
        };
        assert!(!needs_auto_validate(&no_tasks), "no tasks");

        let no_spec = Spec {
            draft_spec: None,
            final_spec: None,
            ..ready.clone()
        };
        assert!(!needs_auto_validate(&no_spec), "no spec");

        let generate_stage = Spec {
            stage: SpecStage::Generate,
            ..ready
        };
        assert!(!needs_auto_validate(&generate_stage), "stage generate");
    }

    #[test]
    fn has_pending_adjustment_looks_at_the_last_message() {
        let conn = migrated_db();
        let mut spec = spec_with_status(&conn, SpecStatus::Ready);
        assert!(!has_pending_adjustment(&spec), "empty");

        let message = |role| RefineMessage {
            role,
            content: "m".to_string(),
            at: "2026-01-01T00:00:00+00:00".to_string(),
        };
        spec.generate_messages = vec![message(RefineRole::Agent), message(RefineRole::User)];
        assert!(has_pending_adjustment(&spec), "last is user");
        spec.generate_messages.push(message(RefineRole::Agent));
        assert!(!has_pending_adjustment(&spec), "last is agent");
    }

    fn validation_message(result: Result<Spec, AppError>) -> String {
        match result {
            Err(AppError::Validation(message)) => message,
            other => panic!("expected a validation error, got {other:?}"),
        }
    }

    #[test]
    fn record_validation_override_refuses_with_the_exact_messages() {
        let conn = migrated_db();

        let refine = spec_with_status(&conn, SpecStatus::Ready);
        assert_eq!(
            validation_message(record_validation_override(&conn, &refine.id)),
            "Gaps can only be accepted in the validate stage (stage: refine)"
        );

        let running = generated_spec(&conn, SpecStage::Validate, SpecStatus::Generating);
        assert!(matches!(
            record_validation_override(&conn, &running.id),
            Err(AppError::Conflict(_))
        ));

        let none = generated_spec(&conn, SpecStage::Validate, SpecStatus::Ready);
        assert_eq!(
            validation_message(record_validation_override(&conn, &none.id)),
            "Check the spec for gaps before accepting them."
        );

        let stale = generated_spec(&conn, SpecStage::Validate, SpecStatus::Ready);
        set_validation(&conn, &stale.id, Some(stored_validation(1, vec![gap("V001")], true)));
        assert_eq!(
            validation_message(record_validation_override(&conn, &stale.id)),
            "Check the spec for gaps before accepting them."
        );

        let clean = generated_spec(&conn, SpecStage::Validate, SpecStatus::Ready);
        set_validation(&conn, &clean.id, Some(stored_validation(1, vec![], false)));
        assert_eq!(
            validation_message(record_validation_override(&conn, &clean.id)),
            "The check found no gaps; there is nothing to accept."
        );
    }

    #[test]
    fn record_validation_override_stores_the_current_iteration() {
        let conn = migrated_db();
        let spec = generated_spec(&conn, SpecStage::Validate, SpecStatus::Ready);
        set_validation(&conn, &spec.id, Some(stored_validation(3, vec![gap("V001")], false)));

        let after = record_validation_override(&conn, &spec.id).unwrap();

        let recorded = after.validation_override.expect("override stored");
        assert_eq!(recorded.iteration, 3);
        assert!(!recorded.at.is_empty());
        assert_eq!(
            get_spec_by_id(&conn, &spec.id).unwrap().validation_override,
            Some(recorded)
        );
    }

    #[test]
    fn mark_validation_stale_flags_the_validation_and_clears_the_override() {
        let conn = migrated_db();
        let spec = generated_spec(&conn, SpecStage::Validate, SpecStatus::Ready);
        set_validation(&conn, &spec.id, Some(stored_validation(2, vec![gap("V001")], false)));
        record_validation_override(&conn, &spec.id).unwrap();

        let after = mark_validation_stale(&conn, &spec.id).unwrap();

        let validation = after.validation.expect("validation kept");
        assert!(validation.stale);
        assert_eq!(validation.iteration, 2);
        assert_eq!(after.validation_override, None);
        assert_eq!(after.stage, SpecStage::Validate);
    }

    #[test]
    fn mark_validation_stale_without_a_validation_changes_nothing() {
        let conn = migrated_db();
        let spec = generated_spec(&conn, SpecStage::Validate, SpecStatus::Ready);

        let after = mark_validation_stale(&conn, &spec.id).unwrap();

        assert_eq!(after.validation, None);
    }

    #[test]
    fn reopen_brief_clears_the_generate_conversation_and_stales_the_validation() {
        let conn = migrated_db();
        let spec = generated_spec(&conn, SpecStage::Validate, SpecStatus::Ready);
        update_spec(
            &conn,
            &spec.id,
            &UpdateSpecInput {
                generate_messages: Some(vec![RefineMessage {
                    role: RefineRole::User,
                    content: "adjust".to_string(),
                    at: "2026-01-01T00:00:00+00:00".to_string(),
                }]),
                validation: Some(Some(stored_validation(1, vec![gap("V001")], false))),
                validation_override: Some(Some(ValidationOverride {
                    iteration: 1,
                    at: "2026-01-01T00:00:00+00:00".to_string(),
                })),
                ..Default::default()
            },
        )
        .unwrap();

        let after = reopen_brief(&conn, &spec.id).unwrap();

        assert_eq!(after.stage, SpecStage::Refine);
        assert!(after.generate_messages.is_empty());
        assert!(after.validation.as_ref().unwrap().stale);
        assert_eq!(after.validation_override, None);
        assert_eq!(after.generated_tasks.len(), 1);
    }

    #[test]
    fn reset_interrupted_specs_fails_generate_and_validate_runs() {
        let conn = migrated_db();
        let generate = generating_spec(&conn, SpecStage::Generate, Some("# Draft"), None);
        let validate = generating_spec(&conn, SpecStage::Validate, Some("# Draft"), None);

        assert_eq!(reset_interrupted_specs(&conn).unwrap(), 2);

        assert_eq!(status_of(&conn, &generate.id), SpecStatus::Failed);
        assert_eq!(status_of(&conn, &validate.id), SpecStatus::Failed);
    }

    #[test]
    fn restore_after_failed_start_fails_generate_and_validate_specs() {
        let conn = migrated_db();
        for stage in [SpecStage::Generate, SpecStage::Validate] {
            let spec = generating_spec(&conn, stage, None, None);

            let after = restore_after_failed_start(&conn, &spec.id, SpecStatus::Ready).unwrap();

            assert_eq!(after.status, SpecStatus::Failed);
        }
    }
}
