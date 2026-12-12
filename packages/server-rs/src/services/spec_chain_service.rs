//! DB state machine of a spec's implement chain.
//!
//! Pure SQL transitions: no git, no agents, no HTTP. Every function is sync on
//! a `&Connection`; multi-row changes run in one `unchecked_transaction`, and
//! status changes a concurrent cancel could race with are single guarded
//! UPDATE statements. Because the database connection is serialized behind one
//! mutex (`Database::call`), a transaction on it is atomic for the
//! `CHAIN_RUNNING` check plus the claim.

use rusqlite::Connection;

use crate::error::AppError;
use crate::models::sdd::SpecStage;
use crate::models::spec::{Spec, SpecStatus, UpdateSpecInput};
use crate::models::task::{SpecPrVerification, Task, TaskKind, TaskStatus};
use crate::services::task_event_service::{self, PersistEvent};
use crate::services::task_service::{self, ChainTaskInput};
use crate::services::spec_service;
use crate::utils::{SSEEvent, SSEEventType};

/// Why a restart left a chain task failed (or a PR card's run unfinished).
pub(crate) const RESTART_NOTE: &str = "Interrupted by a server restart. Retry to run it again.";

/// Why a PR card is back in review after a restart cut its Create PR.
pub(crate) const PR_RESTART_NOTE: &str =
    "Creating the PR was interrupted by a server restart. Check the repository for the PR, then create it again.";

/// Why a chain run stopped when the user canceled it.
pub(crate) const RUN_CANCELED: &str = "Agent run canceled by user";

/// What the chain is allowed to start from, decided by the caller (git).
#[derive(Debug, Clone)]
pub struct SendPlan {
    pub branch_name: String,
    pub base_branch: String,
    pub base_commit: String,
}

/// What the chain does next.
#[derive(Debug, Clone)]
pub enum ChainStep {
    /// Run this task; the checkout HEAD must be `expected_head`.
    RunTask { task: Task, expected_head: String },
    /// All tasks are done and there is no PR card yet.
    Verify,
    /// The PR card exists.
    Idle,
}

// ---------------------------------------------------------------- helpers

/// Same rule as the dashboard's `canSendToTasks` (`features/specs/lib/stage.ts`).
pub fn ensure_can_send(spec: &Spec) -> Result<(), AppError> {
    if spec.stage != SpecStage::Validate || spec.status != SpecStatus::Ready {
        return Err(AppError::Conflict(format!(
            "Coding can only start from a ready spec that was checked for gaps (stage: {}, status: {}).",
            spec.stage, spec.status
        )));
    }
    let validation = match &spec.validation {
        Some(v) if !v.stale => v,
        _ => {
            return Err(AppError::Validation(
                "Check the spec for gaps before you start coding.".to_string(),
            ));
        }
    };
    let overridden = spec
        .validation_override
        .as_ref()
        .is_some_and(|o| o.iteration == validation.iteration);
    if !validation.gaps.is_empty() && !overridden {
        return Err(AppError::Validation(
            "The check found gaps. Resolve them or accept them first.".to_string(),
        ));
    }
    if spec.generated_tasks.is_empty() {
        return Err(AppError::Validation("The spec has no tasks to code.".to_string()));
    }
    Ok(())
}

/// `spec/<slug>-<id8>`: slug is the title lowercased, each run of
/// non-[a-z0-9] as `-`, trimmed of `-`, cut to 40 chars; empty is `spec`.
pub fn spec_branch_name(spec: &Spec) -> String {
    let mut slug = String::new();
    for c in spec.title.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            slug.push(c);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug: String = slug.trim_matches('-').chars().take(40).collect();
    let slug = if slug.is_empty() { "spec".to_string() } else { slug };
    let id8: String = spec.id.chars().take(8).collect();
    format!("spec/{slug}-{id8}")
}

fn normalize_path(path: &str) -> String {
    let mut p = path.replace('\\', "/");
    while let Some(rest) = p.strip_prefix("./") {
        p = rest.to_string();
    }
    p.trim_end_matches('/').to_string()
}

/// Changed files that no touch covers, normalized, in input order. A touch
/// covers the same path, or any path under it when it names a directory.
pub fn extra_files(changed: &[String], touches: &[String]) -> Vec<String> {
    let touches: Vec<String> = touches
        .iter()
        .map(|t| normalize_path(t))
        .filter(|t| !t.is_empty() && t != ".")
        .collect();
    changed
        .iter()
        .map(|c| normalize_path(c))
        .filter(|c| {
            !touches
                .iter()
                .any(|t| c == t || c.strip_prefix(t.as_str()).is_some_and(|r| r.starts_with('/')))
        })
        .collect()
}

fn db(e: rusqlite::Error) -> AppError {
    AppError::Database(e)
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

fn json<T: serde::Serialize>(value: &T) -> Result<String, AppError> {
    serde_json::to_string(value)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("serialize chain value: {e}")))
}

/// Refuses while another spec of the same repository runs its chain.
pub(crate) fn ensure_no_other_chain_running(
    conn: &Connection,
    repository_id: &str,
    spec_id: &str,
) -> Result<(), AppError> {
    let running: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM specs
             WHERE repository_id = ?1 AND id != ?2 AND stage = 'sent' AND status = 'generating'",
            rusqlite::params![repository_id, spec_id],
            |row| row.get(0),
        )
        .map_err(db)?;
    if running > 0 {
        return Err(AppError::Precondition {
            code: "CHAIN_RUNNING",
            message: "Another spec is running in this repository's checkout.".to_string(),
            files: vec![],
        });
    }
    Ok(())
}

fn require_kind(task: &Task, kind: TaskKind) -> Result<(), AppError> {
    if task.kind != kind {
        return Err(AppError::Validation(format!(
            "Task {} is not a {} task.",
            task.id, kind
        )));
    }
    Ok(())
}

fn task_spec_id(task: &Task) -> Result<&str, AppError> {
    task.spec_id
        .as_deref()
        .ok_or_else(|| AppError::Internal(anyhow::anyhow!("chain task {} has no spec", task.id)))
}

// ------------------------------------------------------------------- send

/// Creates the chain's draft tasks and moves the spec to `sent` + `generating`.
pub fn begin_send(
    conn: &Connection,
    spec_id: &str,
    plan: &SendPlan,
) -> Result<Vec<Task>, AppError> {
    let tx = conn.unchecked_transaction().map_err(db)?;
    let spec = spec_service::get_spec_by_id(&tx, spec_id)?;
    ensure_can_send(&spec)?;
    ensure_no_other_chain_running(&tx, &spec.repository_id, spec_id)?;

    let mut tasks = Vec::with_capacity(spec.generated_tasks.len());
    for (i, generated) in spec.generated_tasks.iter().enumerate() {
        tasks.push(task_service::create_chain_task(
            &tx,
            &ChainTaskInput {
                kind: TaskKind::SpecTask,
                spec_id: spec.id.clone(),
                repository_id: spec.repository_id.clone(),
                title: generated.title.clone(),
                description: generated.description.clone(),
                spec_order: Some(i as i64 + 1),
                touches: generated.touches.clone(),
                status: TaskStatus::Draft,
                branch_name: Some(plan.branch_name.clone()),
                target_branch: plan.base_branch.clone(),
                base_commit: None,
                agent_type: spec.agent_type.clone(),
                agent_model: spec.agent_model.clone(),
                agent_effort: spec.agent_effort.clone(),
            },
        )?);
    }

    spec_service::update_spec(
        &tx,
        spec_id,
        &UpdateSpecInput {
            stage: Some(SpecStage::Sent),
            status: Some(SpecStatus::Generating),
            branch_name: Some(Some(plan.branch_name.clone())),
            base_branch: Some(Some(plan.base_branch.clone())),
            base_commit: Some(Some(plan.base_commit.clone())),
            ..Default::default()
        },
    )?;
    tx.commit().map_err(db)?;
    Ok(tasks)
}

/// Reverts `begin_send` when the checkout switch failed: no task has run yet.
pub fn undo_send(conn: &Connection, spec_id: &str) -> Result<(), AppError> {
    let tx = conn.unchecked_transaction().map_err(db)?;
    let spec = spec_service::get_spec_by_id(&tx, spec_id)?;
    if spec.stage != SpecStage::Sent {
        return Err(AppError::Conflict("The spec was not sent.".to_string()));
    }
    let started: i64 = tx
        .query_row(
            "SELECT COUNT(*) FROM tasks
             WHERE spec_id = ?1 AND kind IN ('spec_task', 'spec_pr')
               AND (kind = 'spec_pr' OR status != 'draft')",
            [spec_id],
            |row| row.get(0),
        )
        .map_err(db)?;
    if started > 0 {
        return Err(AppError::Conflict(
            "The chain already started; it can't be undone.".to_string(),
        ));
    }
    tx.execute(
        "DELETE FROM tasks WHERE spec_id = ?1 AND kind IN ('spec_task', 'spec_pr')",
        [spec_id],
    )
    .map_err(db)?;
    spec_service::update_spec(
        &tx,
        spec_id,
        &UpdateSpecInput {
            stage: Some(SpecStage::Validate),
            status: Some(SpecStatus::Ready),
            branch_name: Some(None),
            base_branch: Some(None),
            base_commit: Some(None),
            pr_task_id: Some(None),
            ..Default::default()
        },
    )?;
    tx.commit().map_err(db)?;
    Ok(())
}

// ------------------------------------------------------------------ steps

/// The next thing the chain does.
pub fn next_step(conn: &Connection, spec_id: &str) -> Result<ChainStep, AppError> {
    let spec = spec_service::get_spec_by_id(conn, spec_id)?;
    let rows = task_service::list_spec_tasks(conn, spec_id)?;
    if rows.iter().any(|t| t.kind == TaskKind::SpecPr) {
        return Ok(ChainStep::Idle);
    }
    let mut previous_sha: Option<String> = None;
    for task in rows.into_iter().filter(|t| t.kind == TaskKind::SpecTask) {
        if task.status == TaskStatus::Done {
            previous_sha = task.commit_sha.clone();
            if previous_sha.is_none() {
                return Err(AppError::Internal(anyhow::anyhow!(
                    "done chain task {} has no commit",
                    task.id
                )));
            }
            continue;
        }
        let expected_head = previous_sha.or_else(|| spec.base_commit.clone()).ok_or_else(|| {
            AppError::Internal(anyhow::anyhow!("spec {spec_id} has no base commit"))
        })?;
        return Ok(ChainStep::RunTask { task, expected_head });
    }
    Ok(ChainStep::Verify)
}

/// The commit the spec branch is at once its tasks are done: the last chain
/// task's commit, else the spec's base commit (`None` only before send). The
/// verification run must start there, and its completion checks the checkout
/// is still there, so both read it from here.
pub fn chain_tip(conn: &Connection, spec_id: &str) -> Result<Option<String>, AppError> {
    let spec = spec_service::get_spec_by_id(conn, spec_id)?;
    let tasks = task_service::list_spec_tasks(conn, spec_id)?;
    Ok(tasks
        .into_iter()
        .filter(|t| t.kind == TaskKind::SpecTask)
        .filter_map(|t| t.commit_sha)
        .last()
        .or(spec.base_commit))
}

/// The commit the spec branch must be at for an action on its PR card (a
/// change request, Create PR, the end of a changes run): the card's last
/// review-changes commit, else [`chain_tip`].
pub fn pr_tip(conn: &Connection, spec_id: &str) -> Result<Option<String>, AppError> {
    let card_commit = task_service::list_spec_tasks(conn, spec_id)?
        .into_iter()
        .filter(|t| t.kind == TaskKind::SpecPr)
        .find_map(|t| t.commit_sha);
    match card_commit {
        Some(sha) => Ok(Some(sha)),
        None => chain_tip(conn, spec_id),
    }
}

/// Why a chain that is not stopped can't be retried.
const NOT_STOPPED: &str = "Only a stopped chain can be retried.";

/// Only a sent spec whose chain stopped (`failed|cancelled`) can be retried.
/// [`claim_chain`] checks it again, atomically.
pub fn ensure_stopped(spec: &Spec) -> Result<(), AppError> {
    let stopped = matches!(spec.status, SpecStatus::Failed | SpecStatus::Cancelled);
    if spec.stage != SpecStage::Sent || !stopped {
        return Err(AppError::Conflict(NOT_STOPPED.to_string()));
    }
    Ok(())
}

/// Retry: a stopped chain (`failed|cancelled`) runs again.
pub fn claim_chain(conn: &Connection, spec_id: &str) -> Result<(), AppError> {
    let tx = conn.unchecked_transaction().map_err(db)?;
    let spec = spec_service::get_spec_by_id(&tx, spec_id)?;
    ensure_no_other_chain_running(&tx, &spec.repository_id, spec_id)?;
    let changed = tx
        .execute(
            "UPDATE specs SET status = 'generating', updated_at = ?2
             WHERE id = ?1 AND stage = 'sent' AND status IN ('failed', 'cancelled')",
            rusqlite::params![spec_id, now()],
        )
        .map_err(db)?;
    if changed == 0 {
        return Err(AppError::Conflict(NOT_STOPPED.to_string()));
    }
    tx.commit().map_err(db)?;
    Ok(())
}

/// Marks a task as running from `expected_head`.
pub fn begin_task_run(
    conn: &Connection,
    task_id: &str,
    expected_head: &str,
    note: Option<&str>,
) -> Result<Task, AppError> {
    let tx = conn.unchecked_transaction().map_err(db)?;
    let task = task_service::get_task_by_id(&tx, task_id)?;
    require_kind(&task, TaskKind::SpecTask)?;
    let spec = spec_service::get_spec_by_id(&tx, task_spec_id(&task)?)?;
    if spec.stage != SpecStage::Sent || spec.status != SpecStatus::Generating {
        return Err(AppError::Conflict("The spec's chain is not running.".to_string()));
    }
    let changed = tx
        .execute(
            "UPDATE tasks SET status = 'coding', base_commit = ?2, run_note = ?3,
                              error = NULL, updated_at = ?4
             WHERE id = ?1 AND status IN ('draft', 'failed', 'canceled')",
            rusqlite::params![task_id, expected_head, note, now()],
        )
        .map_err(db)?;
    if changed == 0 {
        return Err(AppError::Conflict(format!(
            "Task {} can't run (status: {}).",
            task.id, task.status
        )));
    }
    tx.commit().map_err(db)?;
    task_service::get_task_by_id(conn, task_id)
}

/// After [`begin_task_run`] refused `task_id`: when the chain still runs and
/// the task is in a status the chain never runs a task from, stops the chain
/// `failed` and records why on the task, in one transaction. Returns that
/// reason.
///
/// `None`, changing nothing, when the chain no longer runs, or when the task
/// is `draft|failed|canceled` (runnable), `coding` or `done` (another step
/// marked it running meanwhile, and that step owns the chain).
pub fn stop_on_unrunnable_task(conn: &Connection, task_id: &str) -> Result<Option<String>, AppError> {
    let tx = conn.unchecked_transaction().map_err(db)?;
    let task = task_service::get_task_by_id(&tx, task_id)?;
    require_kind(&task, TaskKind::SpecTask)?;
    let spec = spec_service::get_spec_by_id(&tx, task_spec_id(&task)?)?;
    let owned = matches!(
        task.status,
        TaskStatus::Draft | TaskStatus::Failed | TaskStatus::Canceled | TaskStatus::Coding | TaskStatus::Done
    );
    if spec.stage != SpecStage::Sent || spec.status != SpecStatus::Generating || owned {
        return Ok(None);
    }
    let order = task.spec_order.unwrap_or_default();
    let reason = format!(
        "Task T{order:03} is not in a state the chain can run (status: {}).",
        task.status
    );
    tx.execute(
        "UPDATE tasks SET error = ?3, updated_at = ?4 WHERE id = ?1 AND status = ?2",
        rusqlite::params![task_id, task.status.as_str(), reason, now()],
    )
    .map_err(db)?;
    stop_chain(&tx, &spec.id, SpecStatus::Failed)?;
    tx.commit().map_err(db)?;
    Ok(Some(reason))
}

/// `coding` → `done`. `false` when the task was no longer `coding`.
pub fn record_task_committed(
    conn: &Connection,
    task_id: &str,
    commit_sha: &str,
    changes_data: &str,
    extra_files: &[String],
) -> Result<bool, AppError> {
    let changed = conn
        .execute(
            "UPDATE tasks SET status = 'done', commit_sha = ?2, changes_data = ?3,
                              extra_files = ?4, error = NULL, updated_at = ?5
             WHERE id = ?1 AND status = 'coding'",
            rusqlite::params![task_id, commit_sha, changes_data, json(&extra_files)?, now()],
        )
        .map_err(db)?;
    Ok(changed > 0)
}

/// `failed` → `done` for a task whose run was committed but not recorded (the
/// server stopped in between), while its spec is sent and its chain stopped.
/// `false`, changing nothing, otherwise.
pub fn record_recovered_task(
    conn: &Connection,
    task_id: &str,
    commit_sha: &str,
    changes_data: &str,
    extra_files: &[String],
) -> Result<bool, AppError> {
    let changed = conn
        .execute(
            "UPDATE tasks SET status = 'done', commit_sha = ?2, changes_data = ?3,
                              extra_files = ?4, error = NULL, updated_at = ?5
             WHERE id = ?1 AND kind = 'spec_task' AND status = 'failed'
               AND EXISTS (SELECT 1 FROM specs s WHERE s.id = tasks.spec_id
                           AND s.stage = 'sent' AND s.status IN ('failed', 'cancelled'))",
            rusqlite::params![task_id, commit_sha, changes_data, json(&extra_files)?, now()],
        )
        .map_err(db)?;
    Ok(changed > 0)
}

/// `coding` → `failed`. `false` when the task was no longer `coding`.
pub fn record_task_failed(conn: &Connection, task_id: &str, error: &str) -> Result<bool, AppError> {
    let changed = conn
        .execute(
            "UPDATE tasks SET status = 'failed', error = ?2, updated_at = ?3
             WHERE id = ?1 AND status = 'coding'",
            rusqlite::params![task_id, error, now()],
        )
        .map_err(db)?;
    Ok(changed > 0)
}

/// `coding` → `canceled` after the user canceled the run ([`RUN_CANCELED`]).
/// `false` when the task was no longer `coding`.
pub fn record_task_canceled(conn: &Connection, task_id: &str) -> Result<bool, AppError> {
    let changed = conn
        .execute(
            "UPDATE tasks SET status = 'canceled', error = ?2, updated_at = ?3
             WHERE id = ?1 AND status = 'coding'",
            rusqlite::params![task_id, RUN_CANCELED, now()],
        )
        .map_err(db)?;
    Ok(changed > 0)
}

// -------------------------------------------------------------- chain end

/// `generating` → `failed` or `cancelled`. A spec no longer generating stays.
pub fn stop_chain(conn: &Connection, spec_id: &str, status: SpecStatus) -> Result<(), AppError> {
    if !matches!(status, SpecStatus::Failed | SpecStatus::Cancelled) {
        return Err(AppError::Validation(format!(
            "A chain stops as failed or cancelled, not {status}."
        )));
    }
    spec_service::get_spec_by_id(conn, spec_id)?;
    conn.execute(
        "UPDATE specs SET status = ?2, updated_at = ?3
         WHERE id = ?1 AND stage = 'sent' AND status = 'generating'",
        rusqlite::params![spec_id, status.as_str(), now()],
    )
    .map_err(db)?;
    Ok(())
}

/// Creates the PR card (already `coding`: verification is about to run).
pub fn create_pr_task(conn: &Connection, spec_id: &str) -> Result<Task, AppError> {
    let tx = conn.unchecked_transaction().map_err(db)?;
    let spec = spec_service::get_spec_by_id(&tx, spec_id)?;
    if spec.stage != SpecStage::Sent {
        return Err(AppError::Conflict("The spec was not sent.".to_string()));
    }
    if spec.pr_task_id.is_some() {
        return Err(AppError::Conflict("The spec already has a PR card.".to_string()));
    }
    let missing = |what: &str| AppError::Internal(anyhow::anyhow!("spec {spec_id} has no {what}"));
    let task = task_service::create_chain_task(
        &tx,
        &ChainTaskInput {
            kind: TaskKind::SpecPr,
            spec_id: spec.id.clone(),
            repository_id: spec.repository_id.clone(),
            title: spec.title.clone(),
            description: String::new(),
            spec_order: None,
            touches: vec![],
            status: TaskStatus::Coding,
            branch_name: Some(spec.branch_name.clone().ok_or_else(|| missing("branch"))?),
            target_branch: spec.base_branch.clone().ok_or_else(|| missing("base branch"))?,
            base_commit: spec.base_commit.clone(),
            agent_type: spec.agent_type.clone(),
            agent_model: spec.agent_model.clone(),
            agent_effort: spec.agent_effort.clone(),
        },
    )?;
    spec_service::update_spec(
        &tx,
        spec_id,
        &UpdateSpecInput {
            pr_task_id: Some(Some(task.id.clone())),
            ..Default::default()
        },
    )?;
    tx.commit().map_err(db)?;
    Ok(task)
}

// ---------------------------------------------------------------- PR card

/// Releases the spec of a PR card from `generating` to `ready`.
fn release_spec(conn: &Connection, spec_id: &str) -> Result<(), AppError> {
    conn.execute(
        "UPDATE specs SET status = 'ready', updated_at = ?2
         WHERE id = ?1 AND stage = 'sent' AND status = 'generating'",
        rusqlite::params![spec_id, now()],
    )
    .map_err(db)?;
    Ok(())
}

/// Verification finished: the card awaits review and the spec is `ready`.
pub fn record_verification(
    conn: &Connection,
    task_id: &str,
    verification: &SpecPrVerification,
    changes_data: &str,
) -> Result<(), AppError> {
    let tx = conn.unchecked_transaction().map_err(db)?;
    let task = task_service::get_task_by_id(&tx, task_id)?;
    require_kind(&task, TaskKind::SpecPr)?;
    let changed = tx
        .execute(
            "UPDATE tasks SET status = 'awaiting_review', verification = ?2,
                              changes_data = ?3, error = NULL, updated_at = ?4
             WHERE id = ?1 AND status = 'coding'",
            rusqlite::params![task_id, json(verification)?, changes_data, now()],
        )
        .map_err(db)?;
    if changed == 0 {
        return Err(AppError::Conflict(format!(
            "The PR card is not being verified (status: {}).",
            task.status
        )));
    }
    release_spec(&tx, task_spec_id(&task)?)?;
    tx.commit().map_err(db)?;
    Ok(())
}

/// The user asks for changes on the PR card: card and spec run again. With
/// `recovered`, the commit of the previous request and the branch's changes,
/// which were never recorded (the server stopped in between), the card gets
/// them in the same step, so a refused request records nothing.
pub fn begin_pr_changes(
    conn: &Connection,
    task_id: &str,
    request: &str,
    recovered: Option<(&str, &str)>,
) -> Result<Task, AppError> {
    let tx = conn.unchecked_transaction().map_err(db)?;
    let task = task_service::get_task_by_id(&tx, task_id)?;
    require_kind(&task, TaskKind::SpecPr)?;
    let spec_id = task_spec_id(&task)?.to_string();
    let spec = spec_service::get_spec_by_id(&tx, &spec_id)?;
    ensure_no_other_chain_running(&tx, &spec.repository_id, &spec_id)?;
    let spec_changed = tx
        .execute(
            "UPDATE specs SET status = 'generating', updated_at = ?2
             WHERE id = ?1 AND stage = 'sent' AND status = 'ready'",
            rusqlite::params![spec_id, now()],
        )
        .map_err(db)?;
    if spec_changed == 0 {
        return Err(AppError::Conflict("The spec is not ready for changes.".to_string()));
    }
    let changed = tx
        .execute(
            "UPDATE tasks SET status = 'coding', run_note = ?2, error = NULL, updated_at = ?3,
                              commit_sha = COALESCE(?4, commit_sha),
                              changes_data = COALESCE(?5, changes_data)
             WHERE id = ?1 AND status = 'awaiting_review'",
            rusqlite::params![
                task_id,
                request,
                now(),
                recovered.map(|(commit_sha, _)| commit_sha),
                recovered.map(|(_, changes_data)| changes_data)
            ],
        )
        .map_err(db)?;
    if changed == 0 {
        return Err(AppError::Conflict(format!(
            "The PR card is not awaiting review (status: {}).",
            task.status
        )));
    }
    tx.commit().map_err(db)?;
    task_service::get_task_by_id(conn, task_id)
}

/// The changes run finished: `Ok((commit_sha, changes_data))` or `Err(reason)`.
/// Either way the card awaits review again and the spec is `ready`.
pub fn record_pr_changes(
    conn: &Connection,
    task_id: &str,
    outcome: Result<(String, String), String>,
) -> Result<(), AppError> {
    let tx = conn.unchecked_transaction().map_err(db)?;
    let task = task_service::get_task_by_id(&tx, task_id)?;
    require_kind(&task, TaskKind::SpecPr)?;
    let changed = match &outcome {
        Ok((commit_sha, changes_data)) => tx.execute(
            "UPDATE tasks SET status = 'awaiting_review', commit_sha = ?2, changes_data = ?3,
                              error = NULL, updated_at = ?4
             WHERE id = ?1 AND status = 'coding'",
            rusqlite::params![task_id, commit_sha, changes_data, now()],
        ),
        Err(reason) => tx.execute(
            "UPDATE tasks SET status = 'awaiting_review', error = ?2, updated_at = ?3
             WHERE id = ?1 AND status = 'coding'",
            rusqlite::params![task_id, reason, now()],
        ),
    }
    .map_err(db)?;
    if changed == 0 {
        return Err(AppError::Conflict(format!(
            "The PR card is not running changes (status: {}).",
            task.status
        )));
    }
    release_spec(&tx, task_spec_id(&task)?)?;
    tx.commit().map_err(db)?;
    Ok(())
}

/// Stores on a PR card awaiting review the commit of its last change request,
/// which was made but not recorded (the server stopped in between), and clears
/// the error the restart left. `false`, changing nothing, for any other card.
pub fn record_recovered_pr_changes(
    conn: &Connection,
    task_id: &str,
    commit_sha: &str,
    changes_data: &str,
) -> Result<bool, AppError> {
    let changed = conn
        .execute(
            "UPDATE tasks SET commit_sha = ?2, changes_data = ?3, error = NULL, updated_at = ?4
             WHERE id = ?1 AND kind = 'spec_pr' AND status = 'awaiting_review'",
            rusqlite::params![task_id, commit_sha, changes_data, now()],
        )
        .map_err(db)?;
    Ok(changed > 0)
}

/// Create PR on the PR card: `awaiting_review` → `approved` (error cleared),
/// while no other spec's chain runs in the checkout. The request that claims
/// the card then owns it until the PR is created or the card returns to review.
pub fn begin_pr_creation(conn: &Connection, task_id: &str) -> Result<(), AppError> {
    let tx = conn.unchecked_transaction().map_err(db)?;
    let task = task_service::get_task_by_id(&tx, task_id)?;
    require_kind(&task, TaskKind::SpecPr)?;
    let spec_id = task_spec_id(&task)?;
    let spec = spec_service::get_spec_by_id(&tx, spec_id)?;
    ensure_no_other_chain_running(&tx, &spec.repository_id, spec_id)?;
    let changed = tx
        .execute(
            "UPDATE tasks SET status = 'approved', error = NULL, updated_at = ?2
             WHERE id = ?1 AND status = 'awaiting_review'",
            rusqlite::params![task_id, now()],
        )
        .map_err(db)?;
    if changed == 0 {
        return Err(AppError::Conflict(format!(
            "The PR card is not awaiting review (status: {}).",
            task.status
        )));
    }
    tx.commit().map_err(db)?;
    Ok(())
}

/// The PR card's PR was merged (card `done`, spec closed `ready`) or closed
/// (card `canceled`, spec closed `cancelled`), in one transaction. A merge
/// needs the PR (`pr_created`); a close also gives up a card still awaiting
/// review. Never while a run holds the card.
pub fn record_pr_outcome(conn: &Connection, task_id: &str, merged: bool) -> Result<(), AppError> {
    let tx = conn.unchecked_transaction().map_err(db)?;
    let task = task_service::get_task_by_id(&tx, task_id)?;
    require_kind(&task, TaskKind::SpecPr)?;
    let (status, sql) = if merged {
        (
            TaskStatus::Done,
            "UPDATE tasks SET status = ?2, updated_at = ?3
             WHERE id = ?1 AND status = 'pr_created'",
        )
    } else {
        (
            TaskStatus::Canceled,
            "UPDATE tasks SET status = ?2, updated_at = ?3
             WHERE id = ?1 AND status IN ('awaiting_review', 'pr_created')",
        )
    };
    let changed = tx
        .execute(sql, rusqlite::params![task_id, status.as_str(), now()])
        .map_err(db)?;
    if changed == 0 {
        let action = if merged { "marked merged" } else { "closed" };
        return Err(AppError::Conflict(format!(
            "The PR card can't be {action} now (status: {}).",
            task.status
        )));
    }
    close_spec_for_pr(&tx, task_id, merged)?;
    tx.commit().map_err(db)?;
    Ok(())
}

// ---------------------------------------------------------- cancel and PR

/// Gives up a stopped chain that has no PR card: leftover tasks are canceled
/// and the spec is closed. Returns the ids of the tasks it canceled.
pub fn cancel_chain(conn: &Connection, spec_id: &str) -> Result<Vec<String>, AppError> {
    let tx = conn.unchecked_transaction().map_err(db)?;
    let spec = spec_service::get_spec_by_id(&tx, spec_id)?;
    let has_card: i64 = tx
        .query_row(
            "SELECT COUNT(*) FROM tasks WHERE spec_id = ?1 AND kind = 'spec_pr'",
            [spec_id],
            |row| row.get(0),
        )
        .map_err(db)?;
    if has_card > 0 || spec.pr_task_id.is_some() {
        return Err(AppError::Conflict(
            "The spec already has a PR card; close it from the card.".to_string(),
        ));
    }
    let closed = tx
        .execute(
            "UPDATE specs SET stage = 'closed', status = 'cancelled', updated_at = ?2
             WHERE id = ?1 AND stage = 'sent' AND status IN ('failed', 'cancelled')",
            rusqlite::params![spec_id, now()],
        )
        .map_err(db)?;
    if closed == 0 {
        return Err(AppError::Conflict(
            "Only a stopped chain can be canceled.".to_string(),
        ));
    }
    let canceled: Vec<String> = {
        let mut stmt = tx
            .prepare(
                "UPDATE tasks SET status = 'canceled', updated_at = ?2
                 WHERE spec_id = ?1 AND kind = 'spec_task' AND status NOT IN ('done', 'canceled')
                 RETURNING id",
            )
            .map_err(db)?;
        let rows = stmt
            .query_map(rusqlite::params![spec_id, now()], |row| row.get(0))
            .map_err(db)?;
        rows.collect::<Result<_, _>>().map_err(db)?
    };
    tx.commit().map_err(db)?;
    Ok(canceled)
}

/// The PR card ended: the spec closes `ready` when merged, else `cancelled`.
pub fn close_spec_for_pr(conn: &Connection, task_id: &str, merged: bool) -> Result<(), AppError> {
    let task = task_service::get_task_by_id(conn, task_id)?;
    require_kind(&task, TaskKind::SpecPr)?;
    let status = if merged { SpecStatus::Ready } else { SpecStatus::Cancelled };
    conn.execute(
        "UPDATE specs SET stage = 'closed', status = ?2, updated_at = ?3 WHERE id = ?1",
        rusqlite::params![task_spec_id(&task)?, status.as_str(), now()],
    )
    .map_err(db)?;
    Ok(())
}

// ---------------------------------------------------------------- restart

/// After a restart nothing is running: settle every chain row left `coding`,
/// every PR card left `approved` (its Create PR was cut: back to review with
/// [`PR_RESTART_NOTE`]) and every spec left `generating`. Each changed task's
/// log gets an `error` event saying why it stopped (persisted with the
/// changes, as the SSE emitter would store it). Returns the task ids changed.
pub fn reset_interrupted_chains(conn: &Connection) -> Result<Vec<String>, AppError> {
    let tx = conn.unchecked_transaction().map_err(db)?;
    let mut changed = Vec::new();
    let mut pr_creations = Vec::new();

    let ids = |sql: &str| -> Result<Vec<String>, AppError> {
        let mut stmt = tx.prepare(sql).map_err(db)?;
        let rows = stmt.query_map([], |row| row.get(0)).map_err(db)?;
        rows.collect::<Result<_, _>>().map_err(db)
    };

    for id in ids("SELECT id FROM tasks WHERE kind = 'spec_task' AND status = 'coding'")? {
        tx.execute(
            "UPDATE tasks SET status = 'failed', error = ?2, updated_at = ?3 WHERE id = ?1",
            rusqlite::params![id, RESTART_NOTE, now()],
        )
        .map_err(db)?;
        changed.push(id);
    }

    for id in ids("SELECT id FROM tasks WHERE kind = 'spec_pr' AND status = 'coding'")? {
        let has_verification: bool = tx
            .query_row(
                "SELECT verification IS NOT NULL FROM tasks WHERE id = ?1",
                [&id],
                |row| row.get(0),
            )
            .map_err(db)?;
        if has_verification {
            tx.execute(
                "UPDATE tasks SET status = 'awaiting_review', error = ?2, updated_at = ?3
                 WHERE id = ?1",
                rusqlite::params![id, RESTART_NOTE, now()],
            )
            .map_err(db)?;
        } else {
            let blocked = SpecPrVerification {
                result: "blocked".to_string(),
                tests: "n/a".to_string(),
                notes: RESTART_NOTE.to_string(),
                dirty_files: vec![],
            };
            tx.execute(
                "UPDATE tasks SET status = 'awaiting_review', verification = ?2, updated_at = ?3
                 WHERE id = ?1",
                rusqlite::params![id, json(&blocked)?, now()],
            )
            .map_err(db)?;
        }
        changed.push(id);
    }

    for id in ids("SELECT id FROM tasks WHERE kind = 'spec_pr' AND status = 'approved'")? {
        tx.execute(
            "UPDATE tasks SET status = 'awaiting_review', error = ?2, updated_at = ?3 WHERE id = ?1",
            rusqlite::params![id, PR_RESTART_NOTE, now()],
        )
        .map_err(db)?;
        pr_creations.push(id);
    }

    tx.execute(
        "UPDATE specs SET status = CASE WHEN EXISTS
                (SELECT 1 FROM tasks t WHERE t.spec_id = specs.id AND t.kind = 'spec_pr')
             THEN 'ready' ELSE 'failed' END,
             updated_at = ?1
         WHERE stage = 'sent' AND status = 'generating'",
        [now()],
    )
    .map_err(db)?;

    let at = now();
    let notes = changed
        .iter()
        .map(|id| (id, RESTART_NOTE))
        .chain(pr_creations.iter().map(|id| (id, PR_RESTART_NOTE)));
    let events: Vec<PersistEvent> = notes
        .map(|(id, note)| PersistEvent {
            entity_id: id.clone(),
            entity_type: "task".to_string(),
            // Same shape as `SSEEmitter::emit_error`.
            event: SSEEvent {
                event_type: SSEEventType::Error,
                data: serde_json::json!({ "message": note }),
            },
            timestamp: at.clone(),
        })
        .collect();
    task_event_service::insert_events(&tx, &events)?;

    tx.commit().map_err(db)?;
    changed.extend(pr_creations);
    Ok(changed)
}

// ----------------------------------------------------------------- delete

/// Deletes the spec's chain rows (tasks and PR card) and clears its PR card
/// link; returns their ids. Only database rows change.
///
/// Part of a larger delete (`spec_service::delete_spec`): run it in the
/// caller's transaction.
pub fn delete_chain_tasks(conn: &Connection, spec_id: &str) -> Result<Vec<String>, AppError> {
    let ids: Vec<String> = {
        let mut stmt = conn
            .prepare(
                "DELETE FROM tasks WHERE spec_id = ?1 AND kind IN ('spec_task', 'spec_pr')
                 RETURNING id",
            )
            .map_err(db)?;
        let rows = stmt.query_map([spec_id], |row| row.get(0)).map_err(db)?;
        rows.collect::<Result<_, _>>().map_err(db)?
    };
    conn.execute(
        "UPDATE specs SET pr_task_id = NULL WHERE id = ?1 AND pr_task_id IS NOT NULL",
        [spec_id],
    )
    .map_err(db)?;
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::sdd::{
        GapArtifact, GapKind, GeneratedTask, Validation, ValidationGap, ValidationOverride,
    };
    use crate::models::spec::CreateSpecInput;

    fn migrated_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        crate::db::migrations::run_migrations(&conn).unwrap();
        for id in ["repo-1", "repo-2"] {
            conn.execute(
                "INSERT INTO repositories (id, name, url) VALUES (?1, ?1, ?2)",
                rusqlite::params![id, format!("file:///{id}")],
            )
            .unwrap();
        }
        conn
    }

    fn gen_task(n: usize) -> GeneratedTask {
        GeneratedTask {
            id: format!("T{n:03}"),
            title: format!("Task {n}"),
            description: format!("Do {n}"),
            user_story: None,
            touches: vec![format!("src/t{n}.rs")],
        }
    }

    /// A spec in stage validate, ready, with a clean current validation.
    fn ready_spec(conn: &Connection, repo: &str, tasks: usize) -> Spec {
        let spec = spec_service::create_spec(
            conn,
            &CreateSpecInput {
                repository_id: repo.into(),
                user_input: "x".into(),
                title: Some("My Spec: Do It!".into()),
                agent_type: Some("codex".into()),
                agent_model: Some("m1".into()),
                agent_effort: Some("high".into()),
            },
        )
        .unwrap();
        spec_service::update_spec(
            conn,
            &spec.id,
            &UpdateSpecInput {
                stage: Some(SpecStage::Validate),
                status: Some(SpecStatus::Ready),
                generated_tasks: Some((1..=tasks).map(gen_task).collect()),
                validation: Some(Some(Validation {
                    iteration: 1,
                    coverage: 100,
                    gaps: vec![],
                    covered: vec![],
                    created_at: "t".into(),
                    stale: false,
                })),
                ..Default::default()
            },
        )
        .unwrap()
    }

    fn plan() -> SendPlan {
        SendPlan {
            branch_name: "spec/x-12345678".into(),
            base_branch: "main".into(),
            base_commit: "base000".into(),
        }
    }

    fn sent_spec(conn: &Connection, repo: &str, tasks: usize) -> (Spec, Vec<Task>) {
        let spec = ready_spec(conn, repo, tasks);
        let created = begin_send(conn, &spec.id, &plan()).unwrap();
        (spec_service::get_spec_by_id(conn, &spec.id).unwrap(), created)
    }

    fn run_and_commit(conn: &Connection, task: &Task, head: &str, sha: &str) {
        begin_task_run(conn, &task.id, head, None).unwrap();
        assert!(record_task_committed(conn, &task.id, sha, "diff", &[]).unwrap());
    }

    fn spec_of(conn: &Connection, id: &str) -> Spec {
        spec_service::get_spec_by_id(conn, id).unwrap()
    }

    fn task_of(conn: &Connection, id: &str) -> Task {
        task_service::get_task_by_id(conn, id).unwrap()
    }

    fn is_chain_running(err: AppError) -> bool {
        matches!(err, AppError::Precondition { code: "CHAIN_RUNNING", ref message, ref files }
            if message == "Another spec is running in this repository's checkout." && files.is_empty())
    }

    fn gap() -> ValidationGap {
        ValidationGap {
            id: "g1".into(),
            kind: GapKind::Missing,
            artifact: GapArtifact::Tasks,
            description: "m".into(),
        }
    }

    #[test]
    fn ensure_can_send_follows_the_dashboard_rule() {
        let conn = migrated_db();
        let mut spec = ready_spec(&conn, "repo-1", 1);
        assert!(ensure_can_send(&spec).is_ok());

        let mut wrong_stage = spec.clone();
        wrong_stage.stage = SpecStage::Generate;
        assert!(ensure_can_send(&wrong_stage).is_err());
        let mut generating = spec.clone();
        generating.status = SpecStatus::Generating;
        assert!(ensure_can_send(&generating).is_err());
        let mut none = spec.clone();
        none.validation = None;
        assert!(ensure_can_send(&none).is_err());

        let validation = spec.validation.as_mut().unwrap();
        validation.gaps = vec![gap()];
        assert!(ensure_can_send(&spec).is_err(), "gaps without override");
        spec.validation_override = Some(ValidationOverride { iteration: 2, at: "t".into() });
        assert!(ensure_can_send(&spec).is_err(), "override of another iteration");
        spec.validation_override = Some(ValidationOverride { iteration: 1, at: "t".into() });
        assert!(ensure_can_send(&spec).is_ok(), "override of this iteration");
        spec.validation.as_mut().unwrap().stale = true;
        assert!(ensure_can_send(&spec).is_err(), "stale validation");
    }

    #[test]
    fn spec_branch_name_slugs_the_title() {
        let conn = migrated_db();
        let mut spec = ready_spec(&conn, "repo-1", 1);
        let id8: String = spec.id.chars().take(8).collect();
        assert_eq!(spec_branch_name(&spec), format!("spec/my-spec-do-it-{id8}"));
        spec.title = "***".into();
        assert_eq!(spec_branch_name(&spec), format!("spec/spec-{id8}"));
        spec.title = "a".repeat(60);
        assert_eq!(spec_branch_name(&spec), format!("spec/{}-{id8}", "a".repeat(40)));
    }

    #[test]
    fn extra_files_normalizes_and_keeps_order() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(
            extra_files(
                &s(&["z.txt", "./src/a.rs", "src\\b.rs", "lib/x/y.rs", "libx/y.rs", "docs/a.md"]),
                &s(&["src/a.rs", "./src/b.rs", "lib/x/", "docs\\"]),
            ),
            s(&["z.txt", "libx/y.rs"])
        );
        // A file touch is not a prefix match.
        assert_eq!(extra_files(&s(&["src/a.rs2"]), &s(&["src/a.rs"])), s(&["src/a.rs2"]));
        assert_eq!(extra_files(&s(&["./a", "b"]), &[]), s(&["a", "b"]));
    }

    #[test]
    fn begin_send_creates_ordered_draft_tasks_and_sets_the_spec() {
        let conn = migrated_db();
        let spec = ready_spec(&conn, "repo-1", 3);
        let tasks = begin_send(&conn, &spec.id, &plan()).unwrap();
        assert_eq!(tasks.len(), 3);
        for (i, t) in tasks.iter().enumerate() {
            let n = i + 1;
            assert_eq!(t.kind, TaskKind::SpecTask);
            assert_eq!(t.status, TaskStatus::Draft);
            assert_eq!(t.spec_order, Some(n as i64));
            assert_eq!(t.title, format!("Task {n}"));
            assert_eq!(t.description, format!("Do {n}"));
            assert_eq!(t.touches, vec![format!("src/t{n}.rs")]);
            assert_eq!(t.branch_name.as_deref(), Some("spec/x-12345678"));
            assert_eq!(t.target_branch, "main");
            assert_eq!(t.spec_id.as_deref(), Some(spec.id.as_str()));
            assert_eq!(t.agent_type.as_deref(), Some("codex"));
            assert_eq!(t.agent_model.as_deref(), Some("m1"));
            assert_eq!(t.agent_effort.as_deref(), Some("high"));
        }
        let after = spec_of(&conn, &spec.id);
        assert_eq!(after.stage, SpecStage::Sent);
        assert_eq!(after.status, SpecStatus::Generating);
        assert_eq!(after.branch_name.as_deref(), Some("spec/x-12345678"));
        assert_eq!(after.base_branch.as_deref(), Some("main"));
        assert_eq!(after.base_commit.as_deref(), Some("base000"));
        // The send already happened: a second send is refused.
        assert!(begin_send(&conn, &spec.id, &plan()).is_err());
    }

    #[test]
    fn begin_send_refuses_a_spec_that_cannot_be_sent_and_creates_nothing() {
        let conn = migrated_db();
        let spec = ready_spec(&conn, "repo-1", 2);
        spec_service::update_spec(
            &conn,
            &spec.id,
            &UpdateSpecInput { validation: Some(None), ..Default::default() },
        )
        .unwrap();
        assert!(begin_send(&conn, &spec.id, &plan()).is_err());
        assert!(task_service::list_spec_tasks(&conn, &spec.id).unwrap().is_empty());
    }

    #[test]
    fn a_second_spec_of_the_same_repo_is_refused_while_one_runs() {
        let conn = migrated_db();
        let (first, _) = sent_spec(&conn, "repo-1", 1);
        let second = ready_spec(&conn, "repo-1", 1);
        assert!(is_chain_running(begin_send(&conn, &second.id, &plan()).unwrap_err()));
        assert!(task_service::list_spec_tasks(&conn, &second.id).unwrap().is_empty());
        assert_eq!(spec_of(&conn, &second.id).stage, SpecStage::Validate);

        // Another repository is free.
        let other = ready_spec(&conn, "repo-2", 1);
        assert!(begin_send(&conn, &other.id, &plan()).is_ok());

        // Once the first stops, the second may send.
        stop_chain(&conn, &first.id, SpecStatus::Failed).unwrap();
        assert!(begin_send(&conn, &second.id, &plan()).is_ok());
    }

    #[test]
    fn undo_send_restores_the_spec() {
        let conn = migrated_db();
        let (spec, _) = sent_spec(&conn, "repo-1", 2);
        undo_send(&conn, &spec.id).unwrap();
        assert!(task_service::list_spec_tasks(&conn, &spec.id).unwrap().is_empty());
        let after = spec_of(&conn, &spec.id);
        assert_eq!(after.stage, SpecStage::Validate);
        assert_eq!(after.status, SpecStatus::Ready);
        assert_eq!(after.branch_name, None);
        assert_eq!(after.base_branch, None);
        assert_eq!(after.base_commit, None);
        assert_eq!(after.pr_task_id, None);
        assert!(ensure_can_send(&after).is_ok());
    }

    #[test]
    fn undo_send_refuses_once_a_task_ran() {
        let conn = migrated_db();
        let (spec, tasks) = sent_spec(&conn, "repo-1", 2);
        begin_task_run(&conn, &tasks[0].id, "base000", None).unwrap();
        assert!(matches!(undo_send(&conn, &spec.id), Err(AppError::Conflict(_))));
        assert_eq!(task_service::list_spec_tasks(&conn, &spec.id).unwrap().len(), 2);
    }

    #[test]
    fn next_step_walks_the_chain() {
        let conn = migrated_db();
        let (spec, tasks) = sent_spec(&conn, "repo-1", 3);
        match next_step(&conn, &spec.id).unwrap() {
            ChainStep::RunTask { task, expected_head } => {
                assert_eq!(task.id, tasks[0].id);
                assert_eq!(expected_head, "base000");
            }
            other => panic!("expected RunTask, got {other:?}"),
        }
        run_and_commit(&conn, &tasks[0], "base000", "sha1");
        run_and_commit(&conn, &tasks[1], "sha1", "sha2");
        match next_step(&conn, &spec.id).unwrap() {
            ChainStep::RunTask { task, expected_head } => {
                assert_eq!(task.id, tasks[2].id);
                assert_eq!(expected_head, "sha2");
            }
            other => panic!("expected RunTask, got {other:?}"),
        }
        run_and_commit(&conn, &tasks[2], "sha2", "sha3");
        assert!(matches!(next_step(&conn, &spec.id).unwrap(), ChainStep::Verify));
        create_pr_task(&conn, &spec.id).unwrap();
        assert!(matches!(next_step(&conn, &spec.id).unwrap(), ChainStep::Idle));
    }

    #[test]
    fn chain_tip_is_the_last_task_commit_else_the_base() {
        let conn = migrated_db();
        let (spec, tasks) = sent_spec(&conn, "repo-1", 2);
        assert_eq!(chain_tip(&conn, &spec.id).unwrap().as_deref(), Some("base000"));
        run_and_commit(&conn, &tasks[0], "base000", "sha1");
        assert_eq!(chain_tip(&conn, &spec.id).unwrap().as_deref(), Some("sha1"));
        run_and_commit(&conn, &tasks[1], "sha1", "sha2");
        // The PR card's commits (change requests) are not chain tasks.
        let card = create_pr_task(&conn, &spec.id).unwrap();
        conn.execute("UPDATE tasks SET commit_sha = 'card1' WHERE id = ?1", [&card.id]).unwrap();
        assert_eq!(chain_tip(&conn, &spec.id).unwrap().as_deref(), Some("sha2"));
        assert!(matches!(chain_tip(&conn, "nope"), Err(AppError::NotFound(_))));
    }

    #[test]
    fn next_step_returns_a_failed_task_again() {
        let conn = migrated_db();
        let (spec, tasks) = sent_spec(&conn, "repo-1", 2);
        run_and_commit(&conn, &tasks[0], "base000", "sha1");
        begin_task_run(&conn, &tasks[1].id, "sha1", None).unwrap();
        assert!(record_task_failed(&conn, &tasks[1].id, "boom").unwrap());
        match next_step(&conn, &spec.id).unwrap() {
            ChainStep::RunTask { task, expected_head } => {
                assert_eq!(task.id, tasks[1].id);
                assert_eq!(expected_head, "sha1");
            }
            other => panic!("expected RunTask, got {other:?}"),
        }
    }

    #[test]
    fn begin_task_run_marks_the_task_coding() {
        let conn = migrated_db();
        let (spec, tasks) = sent_spec(&conn, "repo-1", 1);
        let task = begin_task_run(&conn, &tasks[0].id, "base000", Some("note")).unwrap();
        assert_eq!(task.status, TaskStatus::Coding);
        assert_eq!(task.base_commit.as_deref(), Some("base000"));
        assert_eq!(task.run_note.as_deref(), Some("note"));
        assert_eq!(task.error, None);
        // Already coding: refused.
        assert!(matches!(
            begin_task_run(&conn, &tasks[0].id, "base000", None),
            Err(AppError::Conflict(_))
        ));
        // A failed task runs again and its error is cleared.
        record_task_failed(&conn, &tasks[0].id, "boom").unwrap();
        assert_eq!(task_of(&conn, &tasks[0].id).error.as_deref(), Some("boom"));
        let again = begin_task_run(&conn, &tasks[0].id, "base000", None).unwrap();
        assert_eq!((again.status, again.error, again.run_note), (TaskStatus::Coding, None, None));
        // Not while the spec is not running.
        record_task_failed(&conn, &tasks[0].id, "boom").unwrap();
        stop_chain(&conn, &spec.id, SpecStatus::Failed).unwrap();
        assert!(begin_task_run(&conn, &tasks[0].id, "base000", None).is_err());
    }

    #[test]
    fn begin_task_run_refuses_a_done_task() {
        let conn = migrated_db();
        let (_, tasks) = sent_spec(&conn, "repo-1", 1);
        run_and_commit(&conn, &tasks[0], "base000", "sha1");
        assert!(matches!(
            begin_task_run(&conn, &tasks[0].id, "sha1", None),
            Err(AppError::Conflict(_))
        ));
        assert_eq!(task_of(&conn, &tasks[0].id).status, TaskStatus::Done);
    }

    #[test]
    fn stop_on_unrunnable_task_stops_only_a_running_chain_stuck_on_its_task() {
        let set_status = |conn: &Connection, id: &str, status: &str| {
            conn.execute("UPDATE tasks SET status = ?2 WHERE id = ?1", [id, status]).unwrap();
        };

        // Runnable, or owned by another step: nothing changes.
        for status in ["draft", "failed", "canceled", "coding", "done"] {
            let conn = migrated_db();
            let (spec, tasks) = sent_spec(&conn, "repo-1", 2);
            set_status(&conn, &tasks[1].id, status);
            assert_eq!(stop_on_unrunnable_task(&conn, &tasks[1].id).unwrap(), None, "{status}");
            assert_eq!(spec_of(&conn, &spec.id).status, SpecStatus::Generating, "{status}");
            assert_eq!(task_of(&conn, &tasks[1].id).error, None, "{status}");
        }

        // A chain that already stopped stays as it is.
        let conn = migrated_db();
        let (spec, tasks) = sent_spec(&conn, "repo-1", 2);
        set_status(&conn, &tasks[1].id, "awaiting_review");
        stop_chain(&conn, &spec.id, SpecStatus::Cancelled).unwrap();
        assert_eq!(stop_on_unrunnable_task(&conn, &tasks[1].id).unwrap(), None);
        assert_eq!(spec_of(&conn, &spec.id).status, SpecStatus::Cancelled);
        assert_eq!(task_of(&conn, &tasks[1].id).error, None);

        // A running chain stuck on a task it can't run stops `failed`.
        let conn = migrated_db();
        let (spec, tasks) = sent_spec(&conn, "repo-1", 2);
        set_status(&conn, &tasks[1].id, "awaiting_review");
        let reason = "Task T002 is not in a state the chain can run (status: awaiting_review).";
        assert_eq!(stop_on_unrunnable_task(&conn, &tasks[1].id).unwrap().as_deref(), Some(reason));
        assert_eq!(spec_of(&conn, &spec.id).status, SpecStatus::Failed);
        let task = task_of(&conn, &tasks[1].id);
        assert_eq!((task.status, task.error.as_deref()), (TaskStatus::AwaitingReview, Some(reason)));
    }

    #[test]
    fn record_outcomes_store_their_fields() {
        let conn = migrated_db();
        let (_, tasks) = sent_spec(&conn, "repo-1", 1);
        begin_task_run(&conn, &tasks[0].id, "base000", None).unwrap();
        let extras = vec!["extra.rs".to_string()];
        assert!(record_task_committed(&conn, &tasks[0].id, "sha1", "the diff", &extras).unwrap());
        let done = task_of(&conn, &tasks[0].id);
        assert_eq!(done.status, TaskStatus::Done);
        assert_eq!(done.commit_sha.as_deref(), Some("sha1"));
        assert_eq!(done.changes_data.as_deref(), Some("the diff"));
        assert_eq!(done.extra_files, extras);
        // Done is final: a late failure does not overwrite it.
        assert!(!record_task_failed(&conn, &tasks[0].id, "late").unwrap());
        assert_eq!(task_of(&conn, &tasks[0].id).status, TaskStatus::Done);
    }

    #[test]
    fn record_recovered_task_needs_a_failed_task_of_a_stopped_chain() {
        let conn = migrated_db();
        let (spec, tasks) = sent_spec(&conn, "repo-1", 2);
        let id = tasks[0].id.as_str();
        let extra = ["b.txt".to_string()];
        let recover = || record_recovered_task(&conn, id, "sha1", "{\"files\":[]}", &extra).unwrap();

        // Running, or failed while the chain still runs: nothing.
        begin_task_run(&conn, id, "base000", Some("note")).unwrap();
        assert!(!recover());
        assert!(record_task_failed(&conn, id, RESTART_NOTE).unwrap());
        assert!(!recover());
        assert_eq!(task_of(&conn, id).commit_sha, None);

        stop_chain(&conn, &spec.id, SpecStatus::Failed).unwrap();
        assert!(recover());
        let task = task_of(&conn, id);
        assert_eq!((task.status, task.error), (TaskStatus::Done, None));
        assert_eq!(task.commit_sha.as_deref(), Some("sha1"));
        assert_eq!(task.changes_data.as_deref(), Some("{\"files\":[]}"));
        assert_eq!(task.extra_files, vec!["b.txt"]);
        assert_eq!(spec_of(&conn, &spec.id).status, SpecStatus::Failed, "the chain stays stopped");
        assert!(!recover(), "recorded once");

        // A canceled run was never committed; a draft never ran.
        let other = tasks[1].id.as_str();
        assert!(!record_recovered_task(&conn, other, "sha2", "{}", &[]).unwrap());
        conn.execute("UPDATE tasks SET status = 'canceled' WHERE id = ?1", [other]).unwrap();
        assert!(!record_recovered_task(&conn, other, "sha2", "{}", &[]).unwrap());
        // Nor once the spec is closed.
        conn.execute("UPDATE tasks SET status = 'failed' WHERE id = ?1", [other]).unwrap();
        cancel_chain(&conn, &spec.id).unwrap();
        conn.execute("UPDATE tasks SET status = 'failed' WHERE id = ?1", [other]).unwrap();
        assert!(!record_recovered_task(&conn, other, "sha2", "{}", &[]).unwrap());
        assert_eq!(task_of(&conn, other).commit_sha, None);
    }

    #[test]
    fn begin_pr_changes_records_a_recovered_commit_only_when_it_claims_the_card() {
        let recovered = Some(("sha9", "{\"files\":[1]}"));
        // Refused: the spec is not ready.
        let conn = migrated_db();
        let (spec, card) = verified_card(&conn);
        let before = task_of(&conn, &card.id);
        conn.execute("UPDATE specs SET status = 'failed' WHERE id = ?1", [&spec.id]).unwrap();
        assert!(begin_pr_changes(&conn, &card.id, "rename it", recovered).is_err());
        let after = task_of(&conn, &card.id);
        assert_eq!((after.status, &after.commit_sha), (TaskStatus::AwaitingReview, &before.commit_sha));
        assert_eq!(after.changes_data, before.changes_data);

        // Claimed: the card has the commit it goes on from.
        conn.execute("UPDATE specs SET status = 'ready' WHERE id = ?1", [&spec.id]).unwrap();
        let running = begin_pr_changes(&conn, &card.id, "rename it", recovered).unwrap();
        assert_eq!((running.status, running.commit_sha.as_deref()), (TaskStatus::Coding, Some("sha9")));
        assert_eq!(running.changes_data.as_deref(), Some("{\"files\":[1]}"));
        assert_eq!(pr_tip(&conn, &spec.id).unwrap().as_deref(), Some("sha9"));
    }

    #[test]
    fn record_recovered_pr_changes_needs_a_card_awaiting_review() {
        let conn = migrated_db();
        let (spec, card) = verified_card(&conn);
        begin_pr_changes(&conn, &card.id, "Rename it", None).unwrap();
        assert!(!record_recovered_pr_changes(&conn, &card.id, "sha9", "{\"files\":[]}").unwrap());

        reset_interrupted_chains(&conn).unwrap();
        assert_eq!(task_of(&conn, &card.id).error.as_deref(), Some(RESTART_NOTE));
        assert!(record_recovered_pr_changes(&conn, &card.id, "sha9", "{\"files\":[]}").unwrap());

        let after = task_of(&conn, &card.id);
        assert_eq!((after.status, after.error), (TaskStatus::AwaitingReview, None));
        assert_eq!(after.commit_sha.as_deref(), Some("sha9"));
        assert_eq!(after.changes_data.as_deref(), Some("{\"files\":[]}"));
        assert_eq!(pr_tip(&conn, &spec.id).unwrap().as_deref(), Some("sha9"));

        begin_pr_creation(&conn, &card.id).unwrap();
        assert!(!record_recovered_pr_changes(&conn, &card.id, "sha10", "{}").unwrap());
        // Never another kind of task.
        let task = task_service::list_spec_tasks(&conn, &spec.id).unwrap().remove(0);
        conn.execute("UPDATE tasks SET status = 'awaiting_review' WHERE id = ?1", [&task.id]).unwrap();
        assert!(!record_recovered_pr_changes(&conn, &task.id, "sha10", "{}").unwrap());
    }

    #[test]
    fn guarded_outcomes_return_false_for_a_canceled_task() {
        let conn = migrated_db();
        let (_, tasks) = sent_spec(&conn, "repo-1", 1);
        begin_task_run(&conn, &tasks[0].id, "base000", None).unwrap();
        conn.execute("UPDATE tasks SET status = 'canceled' WHERE id = ?1", [&tasks[0].id]).unwrap();
        assert!(!record_task_committed(&conn, &tasks[0].id, "sha1", "d", &[]).unwrap());
        assert!(!record_task_failed(&conn, &tasks[0].id, "boom").unwrap());
        let t = task_of(&conn, &tasks[0].id);
        assert_eq!(t.status, TaskStatus::Canceled);
        assert_eq!(t.commit_sha, None);
        assert_eq!(t.error, None);
    }

    #[test]
    fn stop_chain_and_claim_chain() {
        let conn = migrated_db();
        let (spec, _) = sent_spec(&conn, "repo-1", 1);
        assert!(stop_chain(&conn, &spec.id, SpecStatus::Ready).is_err());
        stop_chain(&conn, &spec.id, SpecStatus::Cancelled).unwrap();
        assert_eq!(spec_of(&conn, &spec.id).status, SpecStatus::Cancelled);
        // A stopped spec does not block another one, and a running one blocks the claim.
        let other = ready_spec(&conn, "repo-1", 1);
        begin_send(&conn, &other.id, &plan()).unwrap();
        assert!(is_chain_running(claim_chain(&conn, &spec.id).unwrap_err()));
        stop_chain(&conn, &other.id, SpecStatus::Failed).unwrap();
        assert!(ensure_stopped(&spec_of(&conn, &spec.id)).is_ok());
        claim_chain(&conn, &spec.id).unwrap();
        assert_eq!(spec_of(&conn, &spec.id).status, SpecStatus::Generating);
        // Only a stopped chain is claimed.
        assert!(matches!(ensure_stopped(&spec_of(&conn, &spec.id)), Err(AppError::Conflict(_))));
        assert!(matches!(claim_chain(&conn, &spec.id), Err(AppError::Conflict(_))));
        // A spec that was never sent is not a stopped chain.
        let mut unsent = ready_spec(&conn, "repo-2", 1);
        unsent.status = SpecStatus::Failed;
        assert!(matches!(ensure_stopped(&unsent), Err(AppError::Conflict(_))));
    }

    #[test]
    fn create_pr_task_makes_the_card() {
        let conn = migrated_db();
        let (spec, tasks) = sent_spec(&conn, "repo-1", 1);
        run_and_commit(&conn, &tasks[0], "base000", "sha1");
        let card = create_pr_task(&conn, &spec.id).unwrap();
        assert_eq!(card.kind, TaskKind::SpecPr);
        assert_eq!(card.status, TaskStatus::Coding);
        assert_eq!(card.title, "My Spec: Do It!");
        assert_eq!(card.base_commit.as_deref(), Some("base000"));
        assert_eq!(card.branch_name.as_deref(), Some("spec/x-12345678"));
        assert_eq!(card.target_branch, "main");
        assert_eq!(spec_of(&conn, &spec.id).pr_task_id.as_deref(), Some(card.id.as_str()));
        assert!(matches!(create_pr_task(&conn, &spec.id), Err(AppError::Conflict(_))));
    }

    fn verified_card(conn: &Connection) -> (Spec, Task) {
        let (spec, tasks) = sent_spec(conn, "repo-1", 1);
        run_and_commit(conn, &tasks[0], "base000", "sha1");
        let card = create_pr_task(conn, &spec.id).unwrap();
        let verification = SpecPrVerification {
            result: "done".into(),
            tests: "pass".into(),
            notes: "ok".into(),
            dirty_files: vec![],
        };
        record_verification(conn, &card.id, &verification, "full diff").unwrap();
        (spec, card)
    }

    #[test]
    fn record_verification_releases_the_spec() {
        let conn = migrated_db();
        let (spec, card) = verified_card(&conn);
        let card = task_of(&conn, &card.id);
        assert_eq!(card.status, TaskStatus::AwaitingReview);
        assert_eq!(card.verification.as_ref().unwrap().tests, "pass");
        assert_eq!(card.changes_data.as_deref(), Some("full diff"));
        assert_eq!(spec_of(&conn, &spec.id).status, SpecStatus::Ready);
        assert_eq!(spec_of(&conn, &spec.id).stage, SpecStage::Sent);
        // Not while it is not being verified.
        let v = card.verification.clone().unwrap();
        assert!(record_verification(&conn, &card.id, &v, "d").is_err());
    }

    #[test]
    fn pr_changes_round_trip_releases_the_spec() {
        let conn = migrated_db();
        let (spec, card) = verified_card(&conn);

        let running = begin_pr_changes(&conn, &card.id, "rename it", None).unwrap();
        assert_eq!(running.status, TaskStatus::Coding);
        assert_eq!(running.run_note.as_deref(), Some("rename it"));
        assert_eq!(spec_of(&conn, &spec.id).status, SpecStatus::Generating);
        assert!(begin_pr_changes(&conn, &card.id, "again", None).is_err());

        record_pr_changes(&conn, &card.id, Err("agent failed".into())).unwrap();
        let failed = task_of(&conn, &card.id);
        assert_eq!(failed.status, TaskStatus::AwaitingReview);
        assert_eq!(failed.error.as_deref(), Some("agent failed"));
        assert_eq!(spec_of(&conn, &spec.id).status, SpecStatus::Ready);

        begin_pr_changes(&conn, &card.id, "retry", None).unwrap();
        record_pr_changes(&conn, &card.id, Ok(("sha9".into(), "new diff".into()))).unwrap();
        let ok = task_of(&conn, &card.id);
        assert_eq!(ok.status, TaskStatus::AwaitingReview);
        assert_eq!(ok.error, None);
        assert_eq!(ok.commit_sha.as_deref(), Some("sha9"));
        assert_eq!(ok.changes_data.as_deref(), Some("new diff"));
        assert_eq!(spec_of(&conn, &spec.id).status, SpecStatus::Ready);
    }

    #[test]
    fn begin_pr_changes_is_refused_while_another_spec_runs() {
        let conn = migrated_db();
        let (_, card) = verified_card(&conn);
        let other = ready_spec(&conn, "repo-1", 1);
        begin_send(&conn, &other.id, &plan()).unwrap();
        assert!(is_chain_running(begin_pr_changes(&conn, &card.id, "x", None).unwrap_err()));
        assert_eq!(task_of(&conn, &card.id).status, TaskStatus::AwaitingReview);
    }

    #[test]
    fn cancel_chain_refuses_while_generating_and_with_a_pr_card() {
        let conn = migrated_db();
        let (spec, tasks) = sent_spec(&conn, "repo-1", 3);
        assert!(matches!(cancel_chain(&conn, &spec.id), Err(AppError::Conflict(_))));
        run_and_commit(&conn, &tasks[0], "base000", "sha1");
        begin_task_run(&conn, &tasks[1].id, "sha1", None).unwrap();
        record_task_failed(&conn, &tasks[1].id, "boom").unwrap();
        stop_chain(&conn, &spec.id, SpecStatus::Failed).unwrap();

        let mut canceled = cancel_chain(&conn, &spec.id).unwrap();
        canceled.sort();
        let mut expected = vec![tasks[1].id.clone(), tasks[2].id.clone()];
        expected.sort();
        assert_eq!(canceled, expected);
        let listed = task_service::list_spec_tasks(&conn, &spec.id).unwrap();
        let statuses: Vec<_> = listed.iter().map(|t| t.status.clone()).collect();
        assert_eq!(statuses, vec![TaskStatus::Done, TaskStatus::Canceled, TaskStatus::Canceled]);
        let after = spec_of(&conn, &spec.id);
        assert_eq!((after.stage, after.status), (SpecStage::Closed, SpecStatus::Cancelled));

        // With a PR card: refused.
        let (spec2, card) = {
            let (s, c) = verified_card(&conn);
            (s, c)
        };
        let _ = card;
        conn.execute("UPDATE specs SET status = 'failed' WHERE id = ?1", [&spec2.id]).unwrap();
        assert!(matches!(cancel_chain(&conn, &spec2.id), Err(AppError::Conflict(_))));
    }

    #[test]
    fn close_spec_for_pr_closes_the_spec() {
        let conn = migrated_db();
        let (spec, card) = verified_card(&conn);
        close_spec_for_pr(&conn, &card.id, true).unwrap();
        let merged = spec_of(&conn, &spec.id);
        assert_eq!((merged.stage, merged.status), (SpecStage::Closed, SpecStatus::Ready));
        close_spec_for_pr(&conn, &card.id, false).unwrap();
        let closed = spec_of(&conn, &spec.id);
        assert_eq!((closed.stage, closed.status), (SpecStage::Closed, SpecStatus::Cancelled));
        // A task that is not a PR card is refused.
        let (_, tasks) = sent_spec(&conn, "repo-2", 1);
        assert!(close_spec_for_pr(&conn, &tasks[0].id, true).is_err());
    }

    #[test]
    fn pr_tip_is_the_cards_last_commit_else_the_chain_tip() {
        let conn = migrated_db();
        let (spec, card) = verified_card(&conn);
        assert_eq!(pr_tip(&conn, &spec.id).unwrap().as_deref(), Some("sha1"));

        begin_pr_changes(&conn, &card.id, "rename it", None).unwrap();
        record_pr_changes(&conn, &card.id, Ok(("sha9".into(), "d".into()))).unwrap();
        assert_eq!(pr_tip(&conn, &spec.id).unwrap().as_deref(), Some("sha9"));
        // A failed change request keeps the last commit.
        begin_pr_changes(&conn, &card.id, "again", None).unwrap();
        record_pr_changes(&conn, &card.id, Err("boom".into())).unwrap();
        assert_eq!(pr_tip(&conn, &spec.id).unwrap().as_deref(), Some("sha9"));

        // No card and no task commit yet: the base.
        let (other, _) = sent_spec(&conn, "repo-2", 1);
        assert_eq!(pr_tip(&conn, &other.id).unwrap().as_deref(), Some("base000"));
    }

    #[test]
    fn record_task_canceled_cancels_only_a_running_task() {
        let conn = migrated_db();
        let (_, tasks) = sent_spec(&conn, "repo-1", 2);
        begin_task_run(&conn, &tasks[0].id, "base000", None).unwrap();

        assert!(record_task_canceled(&conn, &tasks[0].id).unwrap());
        let canceled = task_of(&conn, &tasks[0].id);
        assert_eq!(canceled.status, TaskStatus::Canceled);
        assert_eq!(canceled.error.as_deref(), Some(RUN_CANCELED));
        assert_eq!(canceled.commit_sha, None);

        // A task that is not running stays as it is.
        assert!(!record_task_canceled(&conn, &tasks[0].id).unwrap());
        assert!(!record_task_canceled(&conn, &tasks[1].id).unwrap());
        assert_eq!(task_of(&conn, &tasks[1].id).status, TaskStatus::Draft);
    }

    #[test]
    fn begin_pr_creation_claims_a_card_awaiting_review() {
        let conn = migrated_db();
        let (_, card) = verified_card(&conn);
        conn.execute("UPDATE tasks SET error = 'Failed to create PR: x' WHERE id = ?1", [&card.id])
            .unwrap();
        // Not while another spec of the repository runs.
        let other = ready_spec(&conn, "repo-1", 1);
        begin_send(&conn, &other.id, &plan()).unwrap();
        assert!(is_chain_running(begin_pr_creation(&conn, &card.id).unwrap_err()));
        assert_eq!(task_of(&conn, &card.id).status, TaskStatus::AwaitingReview);
        stop_chain(&conn, &other.id, SpecStatus::Failed).unwrap();

        begin_pr_creation(&conn, &card.id).unwrap();
        let approved = task_of(&conn, &card.id);
        assert_eq!((approved.status, approved.error), (TaskStatus::Approved, None));
        // Once: the card no longer awaits review.
        assert!(matches!(begin_pr_creation(&conn, &card.id), Err(AppError::Conflict(_))));
        // Only a PR card.
        let (_, tasks) = sent_spec(&conn, "repo-2", 1);
        assert!(begin_pr_creation(&conn, &tasks[0].id).is_err());
    }

    #[test]
    fn a_pr_creation_cut_by_a_restart_returns_the_card_to_review() {
        let conn = migrated_db();
        let (spec, card) = verified_card(&conn);
        begin_pr_creation(&conn, &card.id).unwrap();

        assert_eq!(reset_interrupted_chains(&conn).unwrap(), vec![card.id.clone()]);

        let after = task_of(&conn, &card.id);
        assert_eq!(after.status, TaskStatus::AwaitingReview);
        assert_eq!(after.error.as_deref(), Some(PR_RESTART_NOTE));
        assert_eq!(after.verification.as_ref().unwrap().result, "done", "the checks stay");
        let events = crate::services::task_event_service::get_events_for_entity(&conn, &card.id).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].data["message"], PR_RESTART_NOTE);
        assert_eq!(spec_of(&conn, &spec.id).stage, SpecStage::Sent);
        // Idempotent.
        assert!(reset_interrupted_chains(&conn).unwrap().is_empty());
    }

    #[test]
    fn record_pr_outcome_closes_the_card_and_its_spec() {
        // Merged: only once the PR exists.
        let conn = migrated_db();
        let (spec, card) = verified_card(&conn);
        assert!(matches!(record_pr_outcome(&conn, &card.id, true), Err(AppError::Conflict(_))));
        assert_eq!(task_of(&conn, &card.id).status, TaskStatus::AwaitingReview);
        assert_eq!(spec_of(&conn, &spec.id).stage, SpecStage::Sent);
        conn.execute("UPDATE tasks SET status = 'pr_created' WHERE id = ?1", [&card.id]).unwrap();
        record_pr_outcome(&conn, &card.id, true).unwrap();
        assert_eq!(task_of(&conn, &card.id).status, TaskStatus::Done);
        let merged = spec_of(&conn, &spec.id);
        assert_eq!((merged.stage, merged.status), (SpecStage::Closed, SpecStatus::Ready));

        // Closed: with its PR, or giving up a card still awaiting review.
        for status in ["pr_created", "awaiting_review"] {
            let conn = migrated_db();
            let (spec, card) = verified_card(&conn);
            conn.execute("UPDATE tasks SET status = ?2 WHERE id = ?1", [&card.id, status]).unwrap();
            record_pr_outcome(&conn, &card.id, false).unwrap();
            assert_eq!(task_of(&conn, &card.id).status, TaskStatus::Canceled, "{status}");
            let closed = spec_of(&conn, &spec.id);
            assert_eq!((closed.stage, closed.status), (SpecStage::Closed, SpecStatus::Cancelled), "{status}");
        }

        // Never while a run holds the card.
        let conn = migrated_db();
        let (spec, card) = verified_card(&conn);
        begin_pr_changes(&conn, &card.id, "rename it", None).unwrap();
        for merged in [true, false] {
            assert!(matches!(record_pr_outcome(&conn, &card.id, merged), Err(AppError::Conflict(_))));
        }
        assert_eq!(task_of(&conn, &card.id).status, TaskStatus::Coding);
        assert_eq!(spec_of(&conn, &spec.id).stage, SpecStage::Sent);
        // Only a PR card.
        let (_, tasks) = sent_spec(&conn, "repo-2", 1);
        assert!(record_pr_outcome(&conn, &tasks[0].id, false).is_err());
    }

    #[test]
    fn reset_interrupted_chains_covers_each_case() {
        let conn = migrated_db();
        let note = "Interrupted by a server restart. Retry to run it again.";

        // 1. A spec task running, no card: task failed, spec failed.
        let (spec_a, tasks_a) = sent_spec(&conn, "repo-1", 2);
        run_and_commit(&conn, &tasks_a[0], "base000", "sha1");
        begin_task_run(&conn, &tasks_a[1].id, "sha1", None).unwrap();

        // 2. A PR card being verified (no verification yet): blocked, spec ready.
        let (spec_b, tasks_b) = sent_spec(&conn, "repo-2", 1);
        run_and_commit(&conn, &tasks_b[0], "base000", "sha1");
        let card_b = create_pr_task(&conn, &spec_b.id).unwrap();

        // 3. A PR card running changes (has a verification): error set, spec ready.
        conn.execute("INSERT INTO repositories (id, name, url) VALUES ('repo-3','r3','file:///r3')", [])
            .unwrap();
        let (spec_c, tasks_c) = sent_spec(&conn, "repo-3", 1);
        run_and_commit(&conn, &tasks_c[0], "base000", "sha1");
        let card_c = create_pr_task(&conn, &spec_c.id).unwrap();
        record_verification(
            &conn,
            &card_c.id,
            &SpecPrVerification {
                result: "done".into(),
                tests: "pass".into(),
                notes: "ok".into(),
                dirty_files: vec![],
            },
            "d",
        )
        .unwrap();
        begin_pr_changes(&conn, &card_c.id, "change", None).unwrap();

        // 4. A spec still in refine+generating is left to reset_interrupted_specs.
        let refining = spec_service::create_spec(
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
        spec_service::update_spec(
            &conn,
            &refining.id,
            &UpdateSpecInput { status: Some(SpecStatus::Generating), ..Default::default() },
        )
        .unwrap();

        let mut changed = reset_interrupted_chains(&conn).unwrap();
        changed.sort();
        let mut expected = vec![tasks_a[1].id.clone(), card_b.id.clone(), card_c.id.clone()];
        expected.sort();
        assert_eq!(changed, expected);
        // Each changed task's log says why its run stopped.
        for id in &expected {
            let events = crate::services::task_event_service::get_events_for_entity(&conn, id).unwrap();
            assert_eq!(events.len(), 1, "{id}");
            assert_eq!(events[0].event_type, crate::utils::SSEEventType::Error, "{id}");
            assert_eq!(events[0].data["message"], note, "{id}");
        }
        assert!(crate::services::task_event_service::get_events_for_entity(&conn, &tasks_a[0].id)
            .unwrap()
            .is_empty());

        let a = task_of(&conn, &tasks_a[1].id);
        assert_eq!((a.status, a.error.as_deref()), (TaskStatus::Failed, Some(note)));
        assert_eq!(task_of(&conn, &tasks_a[0].id).status, TaskStatus::Done);
        assert_eq!(spec_of(&conn, &spec_a.id).status, SpecStatus::Failed);

        let b = task_of(&conn, &card_b.id);
        assert_eq!(b.status, TaskStatus::AwaitingReview);
        assert_eq!(
            b.verification,
            Some(SpecPrVerification {
                result: "blocked".into(),
                tests: "n/a".into(),
                notes: note.into(),
                dirty_files: vec![],
            })
        );
        assert_eq!(spec_of(&conn, &spec_b.id).status, SpecStatus::Ready);

        let c = task_of(&conn, &card_c.id);
        assert_eq!(c.status, TaskStatus::AwaitingReview);
        assert_eq!(c.error.as_deref(), Some(note));
        assert_eq!(c.verification.as_ref().unwrap().result, "done");
        assert_eq!(spec_of(&conn, &spec_c.id).status, SpecStatus::Ready);

        let r = spec_of(&conn, &refining.id);
        assert_eq!((r.stage, r.status), (SpecStage::Refine, SpecStatus::Generating));

        // Idempotent.
        assert!(reset_interrupted_chains(&conn).unwrap().is_empty());
    }

    #[test]
    fn delete_chain_tasks_removes_tasks_and_the_card() {
        let conn = migrated_db();
        let (spec, tasks) = sent_spec(&conn, "repo-1", 2);
        run_and_commit(&conn, &tasks[0], "base000", "sha1");
        run_and_commit(&conn, &tasks[1], "sha1", "sha2");
        let card = create_pr_task(&conn, &spec.id).unwrap();
        let mut ids = delete_chain_tasks(&conn, &spec.id).unwrap();
        ids.sort();
        let mut expected = vec![tasks[0].id.clone(), tasks[1].id.clone(), card.id.clone()];
        expected.sort();
        assert_eq!(ids, expected);
        assert!(task_service::list_spec_tasks(&conn, &spec.id).unwrap().is_empty());
        assert_eq!(spec_of(&conn, &spec.id).pr_task_id, None);
        assert!(delete_chain_tasks(&conn, &spec.id).unwrap().is_empty());
    }
}
