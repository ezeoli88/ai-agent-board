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
use crate::models::task::{AdversarialReview, SpecPrVerification, Task, TaskKind, TaskStatus};
use crate::services::task_event_service::{self, PersistEvent};
use crate::services::task_service::{self, ChainTaskInput};
use crate::services::spec_service;
use crate::utils::{SSEEvent, SSEEventType};

/// Why a restart left a chain task failed.
pub(crate) const RESTART_NOTE: &str = "Interrupted by a server restart. Retry to run it again.";

/// Why a PR card is back in review after a restart cut its change request. The
/// card has no Retry, and takes no request over uncommitted changes.
pub(crate) const CHANGES_RESTART_NOTE: &str =
    "The change request was interrupted by a server restart. Ask for the changes again in the chat. If the agent left uncommitted changes in your checkout, commit or stash them first.";

/// What a PR card says of its checks when a restart cut them: nothing runs them
/// again by itself.
pub(crate) const CHECKS_RESTART_NOTE: &str =
    "The checks were interrupted by a server restart and did not finish. Click Run checks again, or create the PR without them.";

/// What a PR card says when a restart cut its adversarial code review.
pub(crate) const REVIEW_RESTART_NOTE: &str =
    "The adversarial review was interrupted by a server restart and did not finish. Run it again when ready.";

/// Why a PR card is back in review after a restart cut its Create PR.
pub(crate) const PR_RESTART_NOTE: &str =
    "Creating the PR was interrupted by a server restart. Check the repository for the PR, then create it again.";

/// Why a PR card is back in `merge_conflicts` after a restart cut its Resolve in
/// VS Code or its Conflicts resolved. The merge may not have started, be in
/// progress or be committed: each button goes on from there, or says which one
/// does.
pub(crate) const MERGE_RESTART_NOTE: &str =
    "The merge was interrupted by a server restart. Click Resolve in VS Code to start it or go on with it, or Conflicts resolved if the conflicts are already fixed.";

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

/// Refuses while another spec of the same repository holds its checkout: its
/// chain runs, or the server starts or finishes the merge of its PR card
/// ([`is_merging`]).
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
    let merging: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM tasks t JOIN specs s ON s.id = t.spec_id
             WHERE s.repository_id = ?1 AND s.id != ?2 AND t.kind = 'spec_pr'
               AND t.status = 'approved' AND t.conflict_files IS NOT NULL",
            rusqlite::params![repository_id, spec_id],
            |row| row.get(0),
        )
        .map_err(db)?;
    if merging > 0 {
        return Err(AppError::Precondition {
            code: "CHAIN_RUNNING",
            message: "The merge of another spec's PR is being started or finished in this repository's checkout. Try again when it ends.".to_string(),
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
/// verification run starts there, or at the user's commits after it, which the
/// PR card then has: see [`pr_tip`].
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

/// The commit the spec branch must be at for an action on its PR card (its
/// checks, a change request, Create PR, the end of a run): the card's last
/// commit (a change request's, a merge, the user's), else [`chain_tip`].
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

/// Stop agent on a running chain, at any moment of it. While one of its rows is
/// `coding`, an agent runs or is about to: nothing changes, and the row's id is
/// returned for the caller to stop its agent. With none, the chain is between two
/// runs and no agent is alive: it stops here as `cancelled`, so [`begin_task_run`]
/// and [`create_pr_task`] refuse the next run. 409 when the chain does not run.
pub fn stop_between_runs(conn: &Connection, spec_id: &str) -> Result<Option<String>, AppError> {
    let spec = spec_service::get_spec_by_id(conn, spec_id)?;
    if spec.stage != SpecStage::Sent || spec.status != SpecStatus::Generating {
        return Err(AppError::Conflict("No agent is running for this spec.".to_string()));
    }
    let running = task_service::list_spec_tasks(conn, spec_id)?
        .into_iter()
        .find(|t| t.status == TaskStatus::Coding)
        .map(|t| t.id);
    if running.is_none() {
        stop_chain(conn, spec_id, SpecStatus::Cancelled)?;
    }
    Ok(running)
}

/// Creates the PR card of a running chain (already `coding`: verification is
/// about to run). `base_commit` is where the spec's changes start from now, when
/// its commits have a merge of the base branch; `None` keeps the one it has. With
/// `commits` the user made after the last task's, the card gets them in the same
/// step, as in [`begin_pr_changes`].
pub fn create_pr_task(
    conn: &Connection,
    spec_id: &str,
    base_commit: Option<&str>,
    commits: Option<&PrTip>,
) -> Result<Task, AppError> {
    let tx = conn.unchecked_transaction().map_err(db)?;
    let spec = spec_service::get_spec_by_id(&tx, spec_id)?;
    if spec.stage != SpecStage::Sent {
        return Err(AppError::Conflict("The spec was not sent.".to_string()));
    }
    if spec.status != SpecStatus::Generating {
        return Err(AppError::Conflict("The spec's chain is not running.".to_string()));
    }
    if spec.pr_task_id.is_some() {
        return Err(AppError::Conflict("The spec already has a PR card.".to_string()));
    }
    let missing = |what: &str| AppError::Internal(anyhow::anyhow!("spec {spec_id} has no {what}"));
    let base_commit = base_commit.map(str::to_string).or_else(|| spec.base_commit.clone());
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
            base_commit: base_commit.clone(),
            agent_type: spec.agent_type.clone(),
            agent_model: spec.agent_model.clone(),
            agent_effort: spec.agent_effort.clone(),
        },
    )?;
    spec_service::update_spec(
        &tx,
        spec_id,
        &UpdateSpecInput {
            base_commit: Some(base_commit),
            pr_task_id: Some(Some(task.id.clone())),
            ..Default::default()
        },
    )?;
    if let Some(tip) = commits {
        store_tip(&tx, &task, tip)?;
    }
    tx.commit().map_err(db)?;
    task_service::get_task_by_id(conn, &task.id)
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
/// `commits` on the branch that the card does not have yet (the user's, or the
/// previous request's when the server stopped before recording it), the card
/// gets them in the same step, so a refused request records nothing.
pub fn begin_pr_changes(
    conn: &Connection,
    task_id: &str,
    request: &str,
    commits: Option<&PrTip>,
) -> Result<Task, AppError> {
    begin_pr_run(conn, task_id, Some(request), commits)
}

/// The user runs the checks again on the PR card: card and spec run again, with
/// the card's `commits` as in [`begin_pr_changes`]. The card loses its old checks
/// here: a running card without any is being verified, for the run's completion
/// and for [`reset_interrupted_chains`], which give it new ones however the run
/// ends.
pub fn begin_pr_checks(conn: &Connection, task_id: &str, commits: Option<&PrTip>) -> Result<Task, AppError> {
    begin_pr_run(conn, task_id, None, commits)
}

/// The user runs an adversarial code review on the PR card: card and spec run
/// in read-only mode (`status = 'coding'`, `adversarial_review.status = 'running'`),
/// preserving `verification` and `run_note`.
pub fn begin_pr_review(
    conn: &Connection,
    task_id: &str,
    review: &AdversarialReview,
    commits: Option<&PrTip>,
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
        return Err(AppError::Conflict("The spec is not ready for an adversarial review.".to_string()));
    }
    let changed = tx
        .execute(
            "UPDATE tasks SET status = 'coding', error = NULL, adversarial_review = ?2, updated_at = ?3
             WHERE id = ?1 AND status = 'awaiting_review'",
            rusqlite::params![task_id, json(review)?, now()],
        )
        .map_err(db)?;
    if changed == 0 {
        return Err(not_awaiting_review(&task));
    }
    if let Some(tip) = commits {
        store_tip(&tx, &task, tip)?;
    }
    tx.commit().map_err(db)?;
    task_service::get_task_by_id(conn, task_id)
}

/// Adversarial review finished (completed, failed or canceled): the card returns
/// to `awaiting_review`, its `verification` stays untouched, and the spec is `ready`.
pub fn record_adversarial_review(
    conn: &Connection,
    task_id: &str,
    review: &AdversarialReview,
) -> Result<(), AppError> {
    let tx = conn.unchecked_transaction().map_err(db)?;
    let task = task_service::get_task_by_id(&tx, task_id)?;
    require_kind(&task, TaskKind::SpecPr)?;
    let changed = tx
        .execute(
            "UPDATE tasks SET status = 'awaiting_review', adversarial_review = ?2,
                              error = NULL, updated_at = ?3
             WHERE id = ?1 AND status = 'coding'",
            rusqlite::params![task_id, json(review)?, now()],
        )
        .map_err(db)?;
    if changed == 0 {
        return Err(AppError::Conflict(format!(
            "The PR card is not running an adversarial review (status: {}).",
            task.status
        )));
    }
    release_spec(&tx, task_spec_id(&task)?)?;
    tx.commit().map_err(db)?;
    Ok(())
}

/// Toggles `resolved` on one finding of a spec PR card's adversarial review.
pub fn update_adversarial_finding_resolved(
    conn: &Connection,
    task_id: &str,
    finding_id: &str,
    resolved: bool,
) -> Result<Task, AppError> {
    let tx = conn.unchecked_transaction().map_err(db)?;
    let task = task_service::get_task_by_id(&tx, task_id)?;
    require_kind(&task, TaskKind::SpecPr)?;
    let mut review = task
        .adversarial_review
        .ok_or_else(|| AppError::NotFound("This card has no adversarial review yet.".to_string()))?;
    if review.is_running() {
        return Err(AppError::Conflict(
            "Cannot update findings while an adversarial review is running.".to_string(),
        ));
    }
    let Some(finding) = review.findings.iter_mut().find(|f| f.id == finding_id) else {
        return Err(AppError::NotFound(format!("Finding not found: {finding_id}")));
    };
    finding.resolved = resolved;
    tx.execute(
        "UPDATE tasks SET adversarial_review = ?2, updated_at = ?3 WHERE id = ?1",
        rusqlite::params![task_id, json(&review)?, now()],
    )
    .map_err(db)?;
    tx.commit().map_err(db)?;
    task_service::get_task_by_id(conn, task_id)
}

/// Runs the PR card again: on the user's `request`, or on its checks without one.
fn begin_pr_run(
    conn: &Connection,
    task_id: &str,
    request: Option<&str>,
    commits: Option<&PrTip>,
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
            "UPDATE tasks SET status = 'coding', error = NULL, updated_at = ?3,
                              run_note = COALESCE(?2, run_note),
                              verification = CASE WHEN ?2 IS NULL THEN NULL ELSE verification END
             WHERE id = ?1 AND status = 'awaiting_review'",
            rusqlite::params![task_id, request, now()],
        )
        .map_err(db)?;
    if changed == 0 {
        return Err(not_awaiting_review(&task));
    }
    if let Some(tip) = commits {
        store_tip(&tx, &task, tip)?;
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
/// the card then owns it until the PR is created or the card returns to review
/// ([`record_pr_not_created`]). The card gets the user's `commits` in the same
/// step, as in [`begin_pr_changes`].
pub fn begin_pr_creation(conn: &Connection, task_id: &str, commits: Option<&PrTip>) -> Result<(), AppError> {
    let tx = conn.unchecked_transaction().map_err(db)?;
    let task = task_service::get_task_by_id(&tx, task_id)?;
    require_kind(&task, TaskKind::SpecPr)?;
    let spec_id = task_spec_id(&task)?;
    let spec = spec_service::get_spec_by_id(&tx, spec_id)?;
    ensure_no_other_chain_running(&tx, &spec.repository_id, spec_id)?;
    let changed = tx
        .execute(
            "UPDATE tasks SET status = 'approved', conflict_files = NULL, error = NULL, updated_at = ?2
             WHERE id = ?1 AND status = 'awaiting_review'",
            rusqlite::params![task_id, now()],
        )
        .map_err(db)?;
    if changed == 0 {
        return Err(not_awaiting_review(&task));
    }
    if let Some(tip) = commits {
        store_tip(&tx, &task, tip)?;
    }
    tx.commit().map_err(db)?;
    Ok(())
}

/// The claimed card's PR could not be created: `approved` → `awaiting_review`
/// with `error`, which the next action on the card clears.
pub fn record_pr_not_created(conn: &Connection, task_id: &str, error: &str) -> Result<(), AppError> {
    let card = pr_card(conn, task_id)?;
    let changed = conn
        .execute(
            "UPDATE tasks SET status = 'awaiting_review', error = ?2, updated_at = ?3
             WHERE id = ?1 AND status = 'approved'",
            rusqlite::params![task_id, error, now()],
        )
        .map_err(db)?;
    if changed == 0 {
        return Err(not_creating_its_pr(&card));
    }
    Ok(())
}

/// The spec branch's tip after commits that the card does not have yet, such as
/// a merge of the base branch or the user's, as the PR card records it.
#[derive(Debug, Clone)]
pub struct PrTip {
    pub commit_sha: String,
    /// The spec branch's own changes up to it.
    pub changes_data: String,
    /// Where those changes start from now; `None` keeps the base it has.
    pub base_commit: Option<String>,
}

/// Loads the PR card `task_id`; any other task is refused.
fn pr_card(conn: &Connection, task_id: &str) -> Result<Task, AppError> {
    let card = task_service::get_task_by_id(conn, task_id)?;
    require_kind(&card, TaskKind::SpecPr)?;
    Ok(card)
}

/// Create PR found that the base branch conflicts in `files` (git may name
/// none): `approved` → `merge_conflicts`, with `error` as the reason. The spec
/// stays `ready`: nothing runs in the checkout.
pub fn record_pr_conflicts(conn: &Connection, task_id: &str, files: &[String], error: &str) -> Result<(), AppError> {
    let card = pr_card(conn, task_id)?;
    let changed = conn
        .execute(
            "UPDATE tasks SET status = 'merge_conflicts', conflict_files = ?2, error = ?3, updated_at = ?4
             WHERE id = ?1 AND status = 'approved'",
            rusqlite::params![task_id, json(&files)?, error, now()],
        )
        .map_err(db)?;
    if changed == 0 {
        return Err(not_creating_its_pr(&card));
    }
    Ok(())
}

/// The merge of the base branch started in the checkout, with conflicts in
/// `files`: the claimed card waits for the user in `merge_conflicts`, with them
/// and `note`.
pub fn record_merge_started(conn: &Connection, task_id: &str, files: &[String], note: &str) -> Result<(), AppError> {
    let card = pr_card(conn, task_id)?;
    let changed = conn
        .execute(
            "UPDATE tasks SET status = 'merge_conflicts', conflict_files = ?2, error = ?3, updated_at = ?4
             WHERE id = ?1 AND status = 'approved'",
            rusqlite::params![task_id, json(&files)?, note, now()],
        )
        .map_err(db)?;
    if changed == 0 {
        return Err(not_merging(&card));
    }
    Ok(())
}

/// Resolve in VS Code and Conflicts resolved on the PR card: `merge_conflicts` →
/// `approved` (error cleared), while no other spec holds the checkout. The
/// request that claims the card then owns it and the checkout, as in
/// [`begin_pr_creation`], until the merge waits for the user
/// ([`record_merge_started`], [`return_to_conflicts`]) or is recorded
/// ([`record_pr_merge`]).
///
/// `conflict_files` stays meanwhile, never NULL: by it every other action, on
/// this card or in this checkout, and [`reset_interrupted_chains`] tell a merge
/// from the creation of a PR ([`is_merging`]).
pub fn begin_conflict_resolution(conn: &Connection, task_id: &str) -> Result<(), AppError> {
    let tx = conn.unchecked_transaction().map_err(db)?;
    let card = pr_card(&tx, task_id)?;
    let spec_id = task_spec_id(&card)?;
    let spec = spec_service::get_spec_by_id(&tx, spec_id)?;
    ensure_no_other_chain_running(&tx, &spec.repository_id, spec_id)?;
    let changed = tx
        .execute(
            "UPDATE tasks SET status = 'approved', conflict_files = COALESCE(conflict_files, '[]'),
                              error = NULL, updated_at = ?2
             WHERE id = ?1 AND status = 'merge_conflicts'",
            rusqlite::params![task_id, now()],
        )
        .map_err(db)?;
    if changed == 0 {
        return Err(no_conflicts(&card));
    }
    tx.commit().map_err(db)?;
    Ok(())
}

/// The merge could not be started, committed or recorded: the claimed card
/// returns to `merge_conflicts` with its files and `error`.
pub fn return_to_conflicts(conn: &Connection, task_id: &str, error: &str) -> Result<(), AppError> {
    let card = pr_card(conn, task_id)?;
    let changed = conn
        .execute(
            "UPDATE tasks SET status = 'merge_conflicts', error = ?2, updated_at = ?3
             WHERE id = ?1 AND status = 'approved'",
            rusqlite::params![task_id, error, now()],
        )
        .map_err(db)?;
    if changed == 0 {
        return Err(not_merging(&card));
    }
    Ok(())
}

/// The merge is committed: the claimed card, still `approved` (its PR is
/// created next), has the branch's `tip` and no more conflicts.
pub fn record_pr_merge(conn: &Connection, task_id: &str, tip: &PrTip) -> Result<(), AppError> {
    let tx = conn.unchecked_transaction().map_err(db)?;
    let card = pr_card(&tx, task_id)?;
    let changed = tx
        .execute(
            "UPDATE tasks SET conflict_files = NULL, error = NULL, updated_at = ?2
             WHERE id = ?1 AND status = 'approved'",
            rusqlite::params![task_id, now()],
        )
        .map_err(db)?;
    if changed == 0 {
        return Err(not_merging(&card));
    }
    store_tip(&tx, &card, tip)?;
    tx.commit().map_err(db)?;
    Ok(())
}

/// Back to review on the PR card: `merge_conflicts` → `awaiting_review`, with no
/// conflicts and no error. The card gets the `commits` the user made on the spec
/// branch, such as the merge, in the same step.
pub fn back_to_review(conn: &Connection, task_id: &str, commits: Option<&PrTip>) -> Result<(), AppError> {
    let tx = conn.unchecked_transaction().map_err(db)?;
    let card = pr_card(&tx, task_id)?;
    let changed = tx
        .execute(
            "UPDATE tasks SET status = 'awaiting_review', conflict_files = NULL, error = NULL, updated_at = ?2
             WHERE id = ?1 AND status = 'merge_conflicts'",
            rusqlite::params![task_id, now()],
        )
        .map_err(db)?;
    if changed == 0 {
        return Err(no_conflicts(&card));
    }
    if let Some(tip) = commits {
        store_tip(&tx, &card, tip)?;
    }
    tx.commit().map_err(db)?;
    Ok(())
}

/// Stores `tip` on the card, and its new base on the card and its spec: every
/// later diff of the spec branch starts there.
fn store_tip(conn: &Connection, card: &Task, tip: &PrTip) -> Result<(), AppError> {
    conn.execute(
        "UPDATE tasks SET commit_sha = ?2, changes_data = ?3, base_commit = COALESCE(?4, base_commit) WHERE id = ?1",
        rusqlite::params![card.id, tip.commit_sha, tip.changes_data, tip.base_commit],
    )
    .map_err(db)?;
    conn.execute(
        "UPDATE specs SET base_commit = COALESCE(?2, base_commit), updated_at = ?3 WHERE id = ?1",
        rusqlite::params![task_spec_id(card)?, tip.base_commit, now()],
    )
    .map_err(db)?;
    Ok(())
}

/// Whether the server is starting or finishing the merge of this PR card
/// ([`begin_conflict_resolution`]). A card whose PR is being created is also
/// `approved`, without conflicts.
pub(crate) fn is_merging(card: &Task) -> bool {
    card.status == TaskStatus::Approved && card.conflict_files.is_some()
}

/// Why nothing else can be done on a card that [`is_merging`].
pub(crate) fn busy_merging() -> AppError {
    AppError::Conflict(
        "The merge of this PR is being started or finished right now. Wait for it to end, then try again.".to_string(),
    )
}

/// Why a card that is not in `merge_conflicts` has nothing to resolve.
pub(crate) fn no_conflicts(card: &Task) -> AppError {
    if is_merging(card) {
        return busy_merging();
    }
    AppError::Conflict(format!(
        "The PR card has no conflicts to resolve now (status: {}). Reload the page to see where it is.",
        card.status
    ))
}

/// Why a card that is not in `awaiting_review` takes no change request and
/// creates no PR.
pub(crate) fn not_awaiting_review(card: &Task) -> AppError {
    if is_merging(card) {
        return busy_merging();
    }
    AppError::Conflict(format!("The PR card is not awaiting review (status: {}).", card.status))
}

fn not_creating_its_pr(card: &Task) -> AppError {
    AppError::Conflict(format!("The PR card is not creating its PR (status: {}).", card.status))
}

fn not_merging(card: &Task) -> AppError {
    AppError::Conflict(format!("The PR card is not starting or finishing a merge (status: {}).", card.status))
}

/// The PR card's PR was merged (card `done`, spec closed `ready`) or closed
/// (card `canceled`, spec closed `cancelled`), in one transaction. A merge
/// needs the PR (`pr_created`); a close also gives up a card still awaiting
/// review, and with it the reason its last action failed. Never while a run
/// holds the card.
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
            "UPDATE tasks SET status = ?2, error = NULL, updated_at = ?3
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

/// The PR card was merged locally: `approved` → `done`, closing its spec as
/// `ready` in the same transaction. Returns `false` if the card was no longer
/// `approved`.
pub fn finish_spec_local_merge(conn: &Connection, task_id: &str) -> Result<bool, AppError> {
    let tx = conn.unchecked_transaction().map_err(db)?;
    let task = task_service::get_task_by_id(&tx, task_id)?;
    require_kind(&task, TaskKind::SpecPr)?;
    let changed = tx
        .execute(
            "UPDATE tasks SET status = 'done', conflict_files = NULL, error = NULL, updated_at = ?2
             WHERE id = ?1 AND status = 'approved'",
            rusqlite::params![task_id, now()],
        )
        .map_err(db)?;
    if changed == 0 {
        return Ok(false);
    }
    close_spec_for_pr(&tx, task_id, true)?;
    tx.commit().map_err(db)?;
    Ok(true)
}

/// The user finished the PR card without a PR (card `done`, spec closed
/// `ready`), in one transaction. Only a card awaiting review; the reason its
/// last action failed is cleared. Never while a run holds the card.
pub fn mark_card_done(conn: &Connection, task_id: &str) -> Result<(), AppError> {
    let tx = conn.unchecked_transaction().map_err(db)?;
    let task = task_service::get_task_by_id(&tx, task_id)?;
    require_kind(&task, TaskKind::SpecPr)?;
    let changed = tx
        .execute(
            "UPDATE tasks SET status = 'done', error = NULL, updated_at = ?2
             WHERE id = ?1 AND status = 'awaiting_review'",
            rusqlite::params![task_id, now()],
        )
        .map_err(db)?;
    if changed == 0 {
        return Err(AppError::Conflict(format!(
            "The PR card can't be marked as done now (status: {}).",
            task.status
        )));
    }
    close_spec_for_pr(&tx, task_id, true)?;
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

/// The PR card ended: the spec closes `ready` when merged (or marked as done),
/// else `cancelled`.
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
/// every PR card left `approved` and every spec left `generating`. An `approved`
/// card had its Create PR cut (back to review with [`PR_RESTART_NOTE`]) or,
/// while it still has `conflict_files`, its merge, which may be half started or
/// half committed (back to `merge_conflicts` with [`MERGE_RESTART_NOTE`]).
///
/// Each changed task's log gets an event saying why it stopped (persisted with
/// the changes, as the SSE emitter would store it): an `error` for a spec task,
/// which failed, and a `log` for a PR card, which goes on (an open page takes an
/// `error` for a failed task and stops listening). Returns the ids changed.
pub fn reset_interrupted_chains(conn: &Connection) -> Result<Vec<String>, AppError> {
    let tx = conn.unchecked_transaction().map_err(db)?;
    // What to say of each changed task.
    let mut failed: Vec<(String, &str)> = Vec::new();
    let mut cut: Vec<(String, &str)> = Vec::new();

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
        failed.push((id, RESTART_NOTE));
    }

    for id in ids("SELECT id FROM tasks WHERE kind = 'spec_pr' AND status = 'coding'")? {
        let current = task_service::get_task_by_id(&tx, &id)?;
        if current.is_adversarial_review_running() {
            let mut failed_review = current.adversarial_review.unwrap();
            failed_review.status = "failed".to_string();
            failed_review.error = Some(REVIEW_RESTART_NOTE.to_string());
            failed_review.reviewed_at = Some(now());
            tx.execute(
                "UPDATE tasks SET status = 'awaiting_review', adversarial_review = ?2, updated_at = ?3
                 WHERE id = ?1",
                rusqlite::params![id, json(&failed_review)?, now()],
            )
            .map_err(db)?;
            cut.push((id, REVIEW_RESTART_NOTE));
            continue;
        }
        let has_verification = current.verification.is_some();
        let note = if has_verification { CHANGES_RESTART_NOTE } else { CHECKS_RESTART_NOTE };
        if has_verification {
            tx.execute(
                "UPDATE tasks SET status = 'awaiting_review', error = ?2, updated_at = ?3
                 WHERE id = ?1",
                rusqlite::params![id, note, now()],
            )
            .map_err(db)?;
        } else {
            let spec_id = current.spec_id;
            let blocked = SpecPrVerification {
                result: "blocked".to_string(),
                tests: "n/a".to_string(),
                notes: note.to_string(),
                dirty_files: vec![],
                commit_sha: spec_id.and_then(|spec_id| pr_tip(&tx, &spec_id).ok().flatten()),
            };
            tx.execute(
                "UPDATE tasks SET status = 'awaiting_review', verification = ?2, updated_at = ?3
                 WHERE id = ?1",
                rusqlite::params![id, json(&blocked)?, now()],
            )
            .map_err(db)?;
        }
        cut.push((id, note));
    }

    for id in ids(
        "SELECT id FROM tasks WHERE kind = 'spec_pr' AND status = 'approved' AND conflict_files IS NOT NULL",
    )? {
        return_to_conflicts(&tx, &id, MERGE_RESTART_NOTE)?;
        cut.push((id, MERGE_RESTART_NOTE));
    }

    for id in ids("SELECT id FROM tasks WHERE kind = 'spec_pr' AND status = 'approved'")? {
        record_pr_not_created(&tx, &id, PR_RESTART_NOTE)?;
        cut.push((id, PR_RESTART_NOTE));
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
    // Same shapes as `SSEEmitter::emit_error` and `emit_log`.
    let error = |note: &str| (SSEEventType::Error, serde_json::json!({ "message": note }));
    let log = |note: &str| (SSEEventType::Log, serde_json::json!({ "timestamp": at, "level": "warn", "message": note }));
    let notes = failed
        .iter()
        .map(|(id, note)| (id, error(note)))
        .chain(cut.iter().map(|(id, note)| (id, log(note))));
    let events: Vec<PersistEvent> = notes
        .map(|(id, (event_type, data))| PersistEvent {
            entity_id: id.clone(),
            entity_type: "task".to_string(),
            event: SSEEvent { event_type, data },
            timestamp: at.clone(),
        })
        .collect();
    task_event_service::insert_events(&tx, &events)?;

    tx.commit().map_err(db)?;
    Ok(failed.into_iter().chain(cut).map(|(id, _)| id).collect())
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
        create_pr_task(&conn, &spec.id, None, None).unwrap();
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
        let card = create_pr_task(&conn, &spec.id, None, None).unwrap();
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
        let tip = PrTip { commit_sha: "sha9".into(), changes_data: "{\"files\":[1]}".into(), base_commit: None };
        // Refused: the spec is not ready.
        let conn = migrated_db();
        let (spec, card) = verified_card(&conn);
        let before = task_of(&conn, &card.id);
        conn.execute("UPDATE specs SET status = 'failed' WHERE id = ?1", [&spec.id]).unwrap();
        assert!(begin_pr_changes(&conn, &card.id, "rename it", Some(&tip)).is_err());
        let after = task_of(&conn, &card.id);
        assert_eq!((after.status, &after.commit_sha), (TaskStatus::AwaitingReview, &before.commit_sha));
        assert_eq!(after.changes_data, before.changes_data);

        // Claimed: the card has the commit it goes on from.
        conn.execute("UPDATE specs SET status = 'ready' WHERE id = ?1", [&spec.id]).unwrap();
        let running = begin_pr_changes(&conn, &card.id, "rename it", Some(&tip)).unwrap();
        assert_eq!((running.status, running.commit_sha.as_deref()), (TaskStatus::Coding, Some("sha9")));
        assert_eq!(running.changes_data.as_deref(), Some("{\"files\":[1]}"));
        assert_eq!(pr_tip(&conn, &spec.id).unwrap().as_deref(), Some("sha9"));
        assert_eq!(spec_of(&conn, &spec.id).base_commit.as_deref(), Some("base000"));
    }

    #[test]
    fn begin_pr_creation_records_the_users_commits_only_when_it_claims_the_card() {
        let conn = migrated_db();
        let (spec, card) = verified_card(&conn);
        let other = ready_spec(&conn, "repo-1", 1);
        begin_send(&conn, &other.id, &plan()).unwrap();
        assert!(is_chain_running(begin_pr_creation(&conn, &card.id, Some(&merge(Some("base111")))).unwrap_err()));
        let refused = task_of(&conn, &card.id);
        assert_eq!((refused.status, refused.commit_sha), (TaskStatus::AwaitingReview, None));
        stop_chain(&conn, &other.id, SpecStatus::Failed).unwrap();

        begin_pr_creation(&conn, &card.id, Some(&merge(Some("base111")))).unwrap();

        let claimed = task_of(&conn, &card.id);
        assert_eq!(claimed.status, TaskStatus::Approved);
        assert_eq!((claimed.commit_sha.as_deref(), claimed.changes_data.as_deref()), (Some("merge1"), Some("merged diff")));
        assert_eq!(claimed.base_commit.as_deref(), Some("base111"));
        assert_eq!(spec_of(&conn, &spec.id).base_commit.as_deref(), Some("base111"));
    }

    /// The card says why its last action failed until the next one starts.
    #[test]
    fn the_next_action_clears_the_error_of_the_last_one() {
        let actions: [(&str, fn(&Connection, &str) -> Result<(), AppError>); 5] = [
            ("Create PR", |conn, id| begin_pr_creation(conn, id, None)),
            ("change request", |conn, id| begin_pr_changes(conn, id, "x", None).map(|_| ())),
            ("recovered commit", |conn, id| record_recovered_pr_changes(conn, id, "sha", "d").map(|_| ())),
            ("close", |conn, id| record_pr_outcome(conn, id, false)),
            ("mark as done", mark_card_done),
        ];
        for (what, act) in actions {
            let conn = migrated_db();
            let (_, card) = verified_card(&conn);
            begin_pr_creation(&conn, &card.id, None).unwrap();
            record_pr_not_created(&conn, &card.id, "The push failed.").unwrap();
            let failed = task_of(&conn, &card.id);
            assert_eq!((failed.status, failed.error.as_deref()), (TaskStatus::AwaitingReview, Some("The push failed.")));

            act(&conn, &card.id).unwrap();

            assert_eq!(task_of(&conn, &card.id).error, None, "{what}");
        }
        assert_only_from("approved", |conn, id| record_pr_not_created(conn, id, "x"));
    }

    #[test]
    fn record_recovered_pr_changes_needs_a_card_awaiting_review() {
        let conn = migrated_db();
        let (spec, card) = verified_card(&conn);
        begin_pr_changes(&conn, &card.id, "Rename it", None).unwrap();
        assert!(!record_recovered_pr_changes(&conn, &card.id, "sha9", "{\"files\":[]}").unwrap());

        reset_interrupted_chains(&conn).unwrap();
        assert_eq!(task_of(&conn, &card.id).error.as_deref(), Some(CHANGES_RESTART_NOTE));
        assert!(record_recovered_pr_changes(&conn, &card.id, "sha9", "{\"files\":[]}").unwrap());

        let after = task_of(&conn, &card.id);
        assert_eq!((after.status, after.error), (TaskStatus::AwaitingReview, None));
        assert_eq!(after.commit_sha.as_deref(), Some("sha9"));
        assert_eq!(after.changes_data.as_deref(), Some("{\"files\":[]}"));
        assert_eq!(pr_tip(&conn, &spec.id).unwrap().as_deref(), Some("sha9"));

        begin_pr_creation(&conn, &card.id, None).unwrap();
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
    fn create_pr_task_moves_where_the_changes_start() {
        let conn = migrated_db();
        let (spec, tasks) = sent_spec(&conn, "repo-1", 1);
        run_and_commit(&conn, &tasks[0], "base000", "sha1");
        let card = create_pr_task(&conn, &spec.id, Some("base111"), None).unwrap();
        assert_eq!((card.base_commit.as_deref(), card.commit_sha), (Some("base111"), None));
        assert_eq!(spec_of(&conn, &spec.id).base_commit.as_deref(), Some("base111"));
    }

    #[test]
    fn stop_between_runs_leaves_a_running_agent_to_its_caller() {
        let conn = migrated_db();
        let (spec, tasks) = sent_spec(&conn, "repo-1", 1);
        begin_task_run(&conn, &tasks[0].id, "base000", None).unwrap();

        // A task, then the PR card: the spec keeps the checkout.
        assert_eq!(stop_between_runs(&conn, &spec.id).unwrap().as_ref(), Some(&tasks[0].id));
        assert_eq!(spec_of(&conn, &spec.id).status, SpecStatus::Generating);
        assert_eq!(task_of(&conn, &tasks[0].id).status, TaskStatus::Coding);
        record_task_committed(&conn, &tasks[0].id, "sha1", "{}", &[]).unwrap();
        let card = create_pr_task(&conn, &spec.id, None, None).unwrap();
        assert_eq!(stop_between_runs(&conn, &spec.id).unwrap(), Some(card.id));
        assert_eq!(spec_of(&conn, &spec.id).status, SpecStatus::Generating);
    }

    #[test]
    fn stop_between_runs_stops_a_chain_with_no_agent() {
        let conn = migrated_db();
        let (spec, tasks) = sent_spec(&conn, "repo-1", 2);
        run_and_commit(&conn, &tasks[0], "base000", "sha1");

        assert_eq!(stop_between_runs(&conn, &spec.id).unwrap(), None);

        assert_eq!(spec_of(&conn, &spec.id).status, SpecStatus::Cancelled);
        assert!(matches!(begin_task_run(&conn, &tasks[1].id, "sha1", None), Err(AppError::Conflict(_))));
        assert!(matches!(create_pr_task(&conn, &spec.id, None, None), Err(AppError::Conflict(_))));
        assert_eq!(task_service::list_spec_tasks(&conn, &spec.id).unwrap().len(), 2);
        // Nothing runs any more.
        let refused = stop_between_runs(&conn, &spec.id).unwrap_err();
        assert!(matches!(refused, AppError::Conflict(m) if m == "No agent is running for this spec."));
    }

    #[test]
    fn create_pr_task_takes_the_users_commits() {
        let conn = migrated_db();
        let (spec, tasks) = sent_spec(&conn, "repo-1", 1);
        run_and_commit(&conn, &tasks[0], "base000", "sha1");
        let tip = PrTip {
            commit_sha: "mine".into(),
            changes_data: "with mine".into(),
            base_commit: Some("base111".into()),
        };

        let card = create_pr_task(&conn, &spec.id, tip.base_commit.as_deref(), Some(&tip)).unwrap();

        assert_eq!(card.commit_sha.as_deref(), Some("mine"));
        assert_eq!(card.changes_data.as_deref(), Some("with mine"));
        assert_eq!(card.base_commit.as_deref(), Some("base111"));
        assert_eq!(spec_of(&conn, &spec.id).base_commit.as_deref(), Some("base111"));
        assert_eq!(pr_tip(&conn, &spec.id).unwrap().as_deref(), Some("mine"));
    }

    #[test]
    fn begin_pr_checks_runs_the_card_again_without_its_old_checks() {
        let conn = migrated_db();
        let (spec, card) = verified_card(&conn);
        begin_pr_changes(&conn, &card.id, "rename it", None).unwrap();
        record_pr_changes(&conn, &card.id, Ok(("sha2".into(), "changed".into()))).unwrap();

        let running = begin_pr_checks(&conn, &card.id, None).unwrap();

        assert_eq!((running.status, running.verification), (TaskStatus::Coding, None));
        assert_eq!(running.commit_sha.as_deref(), Some("sha2"));
        assert_eq!(spec_of(&conn, &spec.id).status, SpecStatus::Generating);
        assert!(matches!(begin_pr_checks(&conn, &card.id, None), Err(AppError::Conflict(_))));
        // A restart now gives it checks that say so, on the commit they had.
        reset_interrupted_chains(&conn).unwrap();
        let cut = task_of(&conn, &card.id);
        assert_eq!(cut.status, TaskStatus::AwaitingReview);
        let checks = cut.verification.clone().unwrap();
        assert_eq!((checks.result.as_str(), checks.notes.as_str()), ("blocked", CHECKS_RESTART_NOTE));
        assert_eq!(checks.commit_sha.as_deref(), Some("sha2"));
        assert!(!checks.is_stale(&cut));

        // Not while another spec of the repository runs.
        let other = ready_spec(&conn, "repo-1", 1);
        begin_send(&conn, &other.id, &plan()).unwrap();
        assert!(is_chain_running(begin_pr_checks(&conn, &card.id, None).unwrap_err()));
        assert!(task_of(&conn, &card.id).verification.is_some());
    }

    #[test]
    fn checks_are_stale_once_the_card_has_commits_they_did_not_see() {
        let conn = migrated_db();
        let (_, card) = verified_card(&conn);
        let mut card = task_of(&conn, &card.id);
        let mut checks = card.verification.clone().unwrap();
        assert!(!checks.is_stale(&card), "no commits after the tasks'");
        card.commit_sha = Some("sha2".into());
        assert!(checks.is_stale(&card));
        checks.commit_sha = Some("sha2".into());
        assert!(!checks.is_stale(&card));
        // Stored before they had their commit.
        let old = r#"{"result":"done","tests":"pass","notes":"ok","dirty_files":[]}"#;
        let old: SpecPrVerification = serde_json::from_str(old).unwrap();
        assert!(old.commit_sha.is_none() && old.is_stale(&card));
        card.commit_sha = None;
        assert!(!old.is_stale(&card));
    }

    #[test]
    fn create_pr_task_makes_the_card() {
        let conn = migrated_db();
        let (spec, tasks) = sent_spec(&conn, "repo-1", 1);
        run_and_commit(&conn, &tasks[0], "base000", "sha1");
        let card = create_pr_task(&conn, &spec.id, None, None).unwrap();
        assert_eq!(card.kind, TaskKind::SpecPr);
        assert_eq!(card.status, TaskStatus::Coding);
        assert_eq!(card.title, "My Spec: Do It!");
        assert_eq!(card.base_commit.as_deref(), Some("base000"));
        assert_eq!(card.branch_name.as_deref(), Some("spec/x-12345678"));
        assert_eq!(card.target_branch, "main");
        assert_eq!(spec_of(&conn, &spec.id).pr_task_id.as_deref(), Some(card.id.as_str()));
        assert!(matches!(create_pr_task(&conn, &spec.id, None, None), Err(AppError::Conflict(_))));
    }

    fn verified_card(conn: &Connection) -> (Spec, Task) {
        let (spec, tasks) = sent_spec(conn, "repo-1", 1);
        run_and_commit(conn, &tasks[0], "base000", "sha1");
        let card = create_pr_task(conn, &spec.id, None, None).unwrap();
        let verification = SpecPrVerification {
            result: "done".into(),
            tests: "pass".into(),
            notes: "ok".into(),
            dirty_files: vec![],
            commit_sha: Some("sha1".into()),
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
        assert!(is_chain_running(begin_pr_creation(&conn, &card.id, None).unwrap_err()));
        assert_eq!(task_of(&conn, &card.id).status, TaskStatus::AwaitingReview);
        stop_chain(&conn, &other.id, SpecStatus::Failed).unwrap();

        begin_pr_creation(&conn, &card.id, None).unwrap();
        let approved = task_of(&conn, &card.id);
        assert_eq!((approved.status, approved.error), (TaskStatus::Approved, None));
        // Once: the card no longer awaits review.
        assert!(matches!(begin_pr_creation(&conn, &card.id, None), Err(AppError::Conflict(_))));
        // Only a PR card.
        let (_, tasks) = sent_spec(&conn, "repo-2", 1);
        assert!(begin_pr_creation(&conn, &tasks[0].id, None).is_err());
    }

    #[test]
    fn a_pr_creation_cut_by_a_restart_returns_the_card_to_review() {
        let conn = migrated_db();
        let (spec, card) = verified_card(&conn);
        begin_pr_creation(&conn, &card.id, None).unwrap();

        assert_eq!(reset_interrupted_chains(&conn).unwrap(), vec![card.id.clone()]);

        let after = task_of(&conn, &card.id);
        assert_eq!(after.status, TaskStatus::AwaitingReview);
        assert_eq!(after.error.as_deref(), Some(PR_RESTART_NOTE));
        assert_eq!(after.verification.as_ref().unwrap().result, "done", "the checks stay");
        let events = crate::services::task_event_service::get_events_for_entity(&conn, &card.id).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, SSEEventType::Log);
        assert_eq!(events[0].data["message"], PR_RESTART_NOTE);
        assert_eq!(spec_of(&conn, &spec.id).stage, SpecStage::Sent);
        // Idempotent.
        assert!(reset_interrupted_chains(&conn).unwrap().is_empty());
    }

    /// A PR card left as [`record_pr_conflicts`] leaves it.
    fn conflicted_card(conn: &Connection) -> (Spec, Task) {
        let (spec, card) = verified_card(conn);
        begin_pr_creation(conn, &card.id, None).unwrap();
        record_pr_conflicts(conn, &card.id, &["a.txt".into(), "b c.txt".into()], "2 files conflict.").unwrap();
        (spec, task_of(conn, &card.id))
    }

    fn set_status(conn: &Connection, id: &str, status: &str) {
        conn.execute("UPDATE tasks SET status = ?2 WHERE id = ?1", [id, status]).unwrap();
    }

    fn merge(base_commit: Option<&str>) -> PrTip {
        PrTip {
            commit_sha: "merge1".into(),
            changes_data: "merged diff".into(),
            base_commit: base_commit.map(str::to_string),
        }
    }

    /// Runs `transition` on a conflicted card forced into every status, and
    /// asserts that it is refused, changing nothing, unless it is `allowed`.
    fn assert_only_from(allowed: &str, transition: impl Fn(&Connection, &str) -> Result<(), AppError>) {
        for status in ["draft", "coding", "awaiting_review", "approved", "merge_conflicts", "pr_created", "done", "canceled"] {
            let conn = migrated_db();
            let (spec, card) = conflicted_card(&conn);
            set_status(&conn, &card.id, status);
            let before = serde_json::to_value(task_of(&conn, &card.id)).unwrap();
            let outcome = transition(&conn, &card.id);
            if status == allowed {
                outcome.unwrap_or_else(|e| panic!("{status}: {e}"));
                continue;
            }
            // Approved with conflicts: the server has the merge now.
            let reason = if status == "approved" { "started or finished right now" } else { status };
            assert!(
                matches!(&outcome, Err(AppError::Conflict(message)) if message.contains(reason)),
                "{status}: {outcome:?}"
            );
            assert_eq!(serde_json::to_value(task_of(&conn, &card.id)).unwrap(), before, "{status}");
            assert_eq!(spec_of(&conn, &spec.id).base_commit.as_deref(), Some("base000"), "{status}");
        }
        // Only a PR card.
        let conn = migrated_db();
        let (_, tasks) = sent_spec(&conn, "repo-1", 1);
        set_status(&conn, &tasks[0].id, allowed);
        assert!(matches!(transition(&conn, &tasks[0].id), Err(AppError::Validation(_))));
    }

    #[test]
    fn record_pr_conflicts_keeps_the_files_and_the_reason() {
        let conn = migrated_db();
        let (spec, card) = conflicted_card(&conn);
        assert_eq!(card.status, TaskStatus::MergeConflicts);
        assert_eq!(card.conflict_files.as_deref(), Some(r#"["a.txt","b c.txt"]"#));
        assert_eq!(card.error.as_deref(), Some("2 files conflict."));
        // The spec is not running: the user may edit the checkout.
        assert_eq!(spec_of(&conn, &spec.id).status, SpecStatus::Ready);

        // Git may name no file: still told from a card with no conflicts.
        set_status(&conn, &card.id, "approved");
        record_pr_conflicts(&conn, &card.id, &[], "Conflicts.").unwrap();
        assert_eq!(task_of(&conn, &card.id).conflict_files.as_deref(), Some("[]"));

        assert_only_from("approved", |conn, id| record_pr_conflicts(conn, id, &[], "x"));
    }

    #[test]
    fn record_merge_started_replaces_the_files_and_the_reason() {
        let conn = migrated_db();
        let (_, card) = conflicted_card(&conn);
        begin_conflict_resolution(&conn, &card.id).unwrap();
        record_merge_started(&conn, &card.id, &["c.txt".into()], "The merge started.").unwrap();
        let after = task_of(&conn, &card.id);
        assert_eq!(after.status, TaskStatus::MergeConflicts);
        assert_eq!(after.conflict_files.as_deref(), Some(r#"["c.txt"]"#));
        assert_eq!(after.error.as_deref(), Some("The merge started."));

        assert_only_from("approved", |conn, id| record_merge_started(conn, id, &[], "x"));
    }

    #[test]
    fn begin_conflict_resolution_claims_the_card_and_keeps_its_files() {
        let conn = migrated_db();
        let (_, card) = conflicted_card(&conn);
        // Not while another spec of the repository runs.
        let other = ready_spec(&conn, "repo-1", 1);
        begin_send(&conn, &other.id, &plan()).unwrap();
        assert!(is_chain_running(begin_conflict_resolution(&conn, &card.id).unwrap_err()));
        assert_eq!(task_of(&conn, &card.id).status, TaskStatus::MergeConflicts);
        stop_chain(&conn, &other.id, SpecStatus::Failed).unwrap();

        begin_conflict_resolution(&conn, &card.id).unwrap();
        let claimed = task_of(&conn, &card.id);
        assert_eq!((claimed.status, claimed.error), (TaskStatus::Approved, None));
        assert_eq!(claimed.conflict_files, card.conflict_files);

        assert_only_from("merge_conflicts", begin_conflict_resolution);
    }

    /// The claim of a merge holds the repository's checkout, as a chain does.
    #[test]
    fn nothing_else_starts_in_the_checkout_while_the_server_merges() {
        let conn = migrated_db();
        let sendable = ready_spec(&conn, "repo-1", 1);
        let (stopped, _) = sent_spec(&conn, "repo-1", 1);
        stop_chain(&conn, &stopped.id, SpecStatus::Failed).unwrap();
        let (_, in_review) = verified_card(&conn);
        let (_, also_conflicted) = conflicted_card(&conn);
        let (_, card) = conflicted_card(&conn);
        let starts: [(&str, &dyn Fn() -> Result<(), AppError>); 5] = [
            ("send", &|| begin_send(&conn, &sendable.id, &plan()).map(|_| ())),
            ("retry", &|| claim_chain(&conn, &stopped.id)),
            ("change request", &|| begin_pr_changes(&conn, &in_review.id, "x", None).map(|_| ())),
            ("Create PR", &|| begin_pr_creation(&conn, &in_review.id, None)),
            ("merge", &|| begin_conflict_resolution(&conn, &also_conflicted.id)),
        ];

        // Git may have named no file.
        for files in [r#"["a.txt"]"#, "[]"] {
            conn.execute("UPDATE tasks SET conflict_files = ?2 WHERE id = ?1", [card.id.as_str(), files]).unwrap();
            begin_conflict_resolution(&conn, &card.id).unwrap();
            for (what, start) in &starts {
                let Err(AppError::Precondition { code, message, .. }) = start() else { panic!("{what} started") };
                assert_eq!(code, "CHAIN_RUNNING", "{what}");
                assert_eq!(
                    message,
                    "The merge of another spec's PR is being started or finished in this repository's checkout. Try again when it ends."
                );
            }
            return_to_conflicts(&conn, &card.id, "x").unwrap();
        }

        // It only holds its own repository, and only until it waits for the user.
        begin_conflict_resolution(&conn, &card.id).unwrap();
        let elsewhere = ready_spec(&conn, "repo-2", 1);
        begin_send(&conn, &elsewhere.id, &plan()).unwrap();
        return_to_conflicts(&conn, &card.id, "x").unwrap();
        // Neither does a PR that is being created: it does not use the checkout.
        begin_pr_creation(&conn, &in_review.id, None).unwrap();
        begin_send(&conn, &sendable.id, &plan()).unwrap();
    }

    /// Every other action on the card says that it is busy, not that it has no
    /// conflicts.
    #[test]
    fn a_card_whose_merge_the_server_has_is_busy() {
        let conn = migrated_db();
        let (_, card) = conflicted_card(&conn);
        begin_conflict_resolution(&conn, &card.id).unwrap();
        let before = serde_json::to_value(task_of(&conn, &card.id)).unwrap();
        for refused in [
            begin_conflict_resolution(&conn, &card.id),
            back_to_review(&conn, &card.id, None),
            begin_pr_creation(&conn, &card.id, None),
            begin_pr_changes(&conn, &card.id, "x", None).map(|_| ()),
        ] {
            let busy = "The merge of this PR is being started or finished right now. Wait for it to end, then try again.";
            assert!(matches!(&refused, Err(AppError::Conflict(message)) if message == busy), "{refused:?}");
        }
        assert_eq!(serde_json::to_value(task_of(&conn, &card.id)).unwrap(), before);

        // The merge is recorded: now it is its PR that is being created.
        record_pr_merge(&conn, &card.id, &merge(None)).unwrap();
        let refused = begin_conflict_resolution(&conn, &card.id).unwrap_err().to_string();
        assert!(refused.contains("has no conflicts to resolve now (status: approved)"), "{refused}");
    }

    #[test]
    fn return_to_conflicts_keeps_the_files_and_says_why() {
        let conn = migrated_db();
        let (_, card) = conflicted_card(&conn);
        begin_conflict_resolution(&conn, &card.id).unwrap();
        return_to_conflicts(&conn, &card.id, "A hook said no.").unwrap();
        let after = task_of(&conn, &card.id);
        assert_eq!((after.status, after.error.as_deref()), (TaskStatus::MergeConflicts, Some("A hook said no.")));
        assert_eq!(after.conflict_files, card.conflict_files);

        assert_only_from("approved", |conn, id| return_to_conflicts(conn, id, "x"));
    }

    #[test]
    fn record_pr_merge_updates_the_card_and_the_base_of_its_spec() {
        let conn = migrated_db();
        let (spec, card) = conflicted_card(&conn);
        begin_conflict_resolution(&conn, &card.id).unwrap();
        record_pr_merge(&conn, &card.id, &merge(Some("base111"))).unwrap();

        let after = task_of(&conn, &card.id);
        assert_eq!(after.status, TaskStatus::Approved, "its PR is created next");
        assert_eq!((after.conflict_files, after.error), (None, None));
        assert_eq!(after.commit_sha.as_deref(), Some("merge1"));
        assert_eq!(after.changes_data.as_deref(), Some("merged diff"));
        assert_eq!(after.base_commit.as_deref(), Some("base111"));
        assert_eq!(spec_of(&conn, &spec.id).base_commit.as_deref(), Some("base111"));
        assert_eq!(pr_tip(&conn, &spec.id).unwrap().as_deref(), Some("merge1"));

        // With no new base, both keep theirs.
        let conn = migrated_db();
        let (spec, card) = conflicted_card(&conn);
        begin_conflict_resolution(&conn, &card.id).unwrap();
        record_pr_merge(&conn, &card.id, &merge(None)).unwrap();
        assert_eq!(task_of(&conn, &card.id).base_commit.as_deref(), Some("base000"));
        assert_eq!(spec_of(&conn, &spec.id).base_commit.as_deref(), Some("base000"));

        assert_only_from("approved", |conn, id| record_pr_merge(conn, id, &merge(Some("base111"))));
    }

    #[test]
    fn back_to_review_clears_the_conflicts() {
        let conn = migrated_db();
        let (spec, card) = conflicted_card(&conn);
        back_to_review(&conn, &card.id, None).unwrap();
        let after = task_of(&conn, &card.id);
        assert_eq!(after.status, TaskStatus::AwaitingReview);
        assert_eq!((after.conflict_files, after.error, after.commit_sha), (None, None, None));
        // The card takes a change request and a PR again.
        begin_pr_changes(&conn, &card.id, "rename it", None).unwrap();
        record_pr_changes(&conn, &card.id, Err("x".into())).unwrap();
        begin_pr_creation(&conn, &card.id, None).unwrap();
        assert_eq!(spec_of(&conn, &spec.id).status, SpecStatus::Ready);

        // With the merge the user committed, in the same step.
        let conn = migrated_db();
        let (spec, card) = conflicted_card(&conn);
        back_to_review(&conn, &card.id, Some(&merge(Some("base111")))).unwrap();
        let after = task_of(&conn, &card.id);
        assert_eq!((after.status, after.conflict_files), (TaskStatus::AwaitingReview, None));
        assert_eq!(after.commit_sha.as_deref(), Some("merge1"));
        assert_eq!(after.changes_data.as_deref(), Some("merged diff"));
        assert_eq!(after.base_commit.as_deref(), Some("base111"));
        assert_eq!(spec_of(&conn, &spec.id).base_commit.as_deref(), Some("base111"));

        assert_only_from("merge_conflicts", |conn, id| back_to_review(conn, id, Some(&merge(Some("base111")))));
    }

    #[test]
    fn a_restart_returns_an_unfinished_merge_to_its_conflicts() {
        let conn = migrated_db();
        let (spec, card) = conflicted_card(&conn);
        // Waiting for the user: a restart changes nothing.
        assert!(reset_interrupted_chains(&conn).unwrap().is_empty());
        assert_eq!(task_of(&conn, &card.id).error.as_deref(), Some("2 files conflict."));

        // Git may have named no file.
        for files in [card.conflict_files.as_deref().unwrap(), "[]"] {
            conn.execute("UPDATE tasks SET conflict_files = ?2 WHERE id = ?1", [&card.id, files]).unwrap();
            conn.execute("DELETE FROM event_logs", []).unwrap();
            begin_conflict_resolution(&conn, &card.id).unwrap();

            assert_eq!(reset_interrupted_chains(&conn).unwrap(), vec![card.id.clone()], "{files}");

            let after = task_of(&conn, &card.id);
            assert_eq!(after.status, TaskStatus::MergeConflicts, "{files}");
            assert_eq!(after.error.as_deref(), Some(MERGE_RESTART_NOTE));
            assert_eq!(after.conflict_files.as_deref(), Some(files));
            assert_eq!(spec_of(&conn, &spec.id).status, SpecStatus::Ready);
            // No `error` event: an open chat shows it as a failed task.
            let events = crate::services::task_event_service::get_events_for_entity(&conn, &card.id).unwrap();
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].event_type, SSEEventType::Log);
            assert_eq!(events[0].data["message"], MERGE_RESTART_NOTE);
            assert_eq!(events[0].data["level"], "warn");
        }

        // Once the merge is recorded, it is a Create PR that was cut.
        begin_conflict_resolution(&conn, &card.id).unwrap();
        record_pr_merge(&conn, &card.id, &merge(None)).unwrap();
        assert_eq!(reset_interrupted_chains(&conn).unwrap(), vec![card.id.clone()]);
        let after = task_of(&conn, &card.id);
        assert_eq!((after.status, after.error.as_deref()), (TaskStatus::AwaitingReview, Some(PR_RESTART_NOTE)));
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
    fn mark_card_done_closes_a_card_awaiting_review_and_its_spec() {
        let conn = migrated_db();
        let (spec, card) = verified_card(&conn);
        conn.execute("UPDATE tasks SET updated_at = 'before' WHERE id = ?1", [&card.id]).unwrap();
        mark_card_done(&conn, &card.id).unwrap();
        let done = task_of(&conn, &card.id);
        assert_eq!(done.status, TaskStatus::Done);
        assert_ne!(done.updated_at, "before");
        let closed = spec_of(&conn, &spec.id);
        assert_eq!((closed.stage, closed.status), (SpecStage::Closed, SpecStatus::Ready));

        // From any other status: nothing changes.
        for status in ["draft", "coding", "approved", "merge_conflicts", "pr_created", "done", "failed", "canceled"] {
            let conn = migrated_db();
            let (spec, card) = verified_card(&conn);
            set_status(&conn, &card.id, status);
            let before = serde_json::to_value(task_of(&conn, &card.id)).unwrap();
            let outcome = mark_card_done(&conn, &card.id);
            let expected = format!("The PR card can't be marked as done now (status: {status}).");
            assert!(matches!(&outcome, Err(AppError::Conflict(message)) if *message == expected), "{status}: {outcome:?}");
            assert_eq!(serde_json::to_value(task_of(&conn, &card.id)).unwrap(), before, "{status}");
            assert_eq!(spec_of(&conn, &spec.id).stage, SpecStage::Sent, "{status}");
        }

        // The card and its spec change together or not at all.
        let conn = migrated_db();
        let (_, card) = verified_card(&conn);
        conn.execute("UPDATE tasks SET spec_id = NULL WHERE id = ?1", [&card.id]).unwrap();
        assert!(mark_card_done(&conn, &card.id).is_err());
        assert_eq!(task_of(&conn, &card.id).status, TaskStatus::AwaitingReview);

        // Only a PR card.
        let (_, tasks) = sent_spec(&conn, "repo-2", 1);
        set_status(&conn, &tasks[0].id, "awaiting_review");
        assert!(matches!(mark_card_done(&conn, &tasks[0].id), Err(AppError::Validation(_))));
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
        let card_b = create_pr_task(&conn, &spec_b.id, None, None).unwrap();

        // 3. A PR card running changes (has a verification): error set, spec ready.
        conn.execute("INSERT INTO repositories (id, name, url) VALUES ('repo-3','r3','file:///r3')", [])
            .unwrap();
        let (spec_c, tasks_c) = sent_spec(&conn, "repo-3", 1);
        run_and_commit(&conn, &tasks_c[0], "base000", "sha1");
        let card_c = create_pr_task(&conn, &spec_c.id, None, None).unwrap();
        record_verification(
            &conn,
            &card_c.id,
            &SpecPrVerification {
                result: "done".into(),
                tests: "pass".into(),
                notes: "ok".into(),
                dirty_files: vec![],
                commit_sha: Some("sha1".into()),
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
        // Each changed task's log says why its run stopped and what to do. The PR
        // card has no Retry, and did not fail.
        let checks = "The checks were interrupted by a server restart and did not finish. Click Run checks again, or create the PR without them.";
        let changes = "The change request was interrupted by a server restart. Ask for the changes again in the chat. If the agent left uncommitted changes in your checkout, commit or stash them first.";
        for (id, event_type, message) in [
            (&tasks_a[1].id, SSEEventType::Error, note),
            (&card_b.id, SSEEventType::Log, checks),
            (&card_c.id, SSEEventType::Log, changes),
        ] {
            let events = crate::services::task_event_service::get_events_for_entity(&conn, id).unwrap();
            assert_eq!(events.len(), 1, "{id}");
            assert_eq!(events[0].event_type, event_type, "{id}");
            assert_eq!(events[0].data["message"], message, "{id}");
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
                notes: checks.into(),
                dirty_files: vec![],
                commit_sha: Some("sha1".into()),
            })
        );
        assert_eq!(spec_of(&conn, &spec_b.id).status, SpecStatus::Ready);

        let c = task_of(&conn, &card_c.id);
        assert_eq!(c.status, TaskStatus::AwaitingReview);
        assert_eq!(c.error.as_deref(), Some(changes));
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
        let card = create_pr_task(&conn, &spec.id, None, None).unwrap();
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
