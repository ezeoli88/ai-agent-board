//! Send to Tasks and the chain driver.
//!
//! `POST /api/specs/{id}/send` ([`send_spec`]) checks the repository's
//! checkout, creates the spec's chain tasks, creates and switches to the spec
//! branch, and starts the chain. [`advance_chain`] runs the chain's next step:
//! the next task's implement run, then the verification run on the spec PR
//! card. The run-finished listener calls [`chain_run_finished`] after every
//! task run, once its outcome is recorded, so the chain moves on or stops.
//! A stopped chain is retried with [`resume_spec`] or given up with
//! [`cancel_spec_chain`]. Once the PR card awaits review, the task routes ask
//! for changes on it ([`request_pr_changes`]) or create its PR
//! (`tasks::create_spec_pr`), after [`ensure_pr_checkout`]. A commit that was
//! made but not recorded because the server stopped in between is found and
//! recorded by the next retry ([`recover_task_commit`]) or action on the card
//! ([`unrecorded_pr_commit`]).
//!
//! Chain runs work in the repository's own checkout (never a worktree), with
//! the spec's agent. Every git command goes through `services::checkout_git`;
//! the DB state machine is `services::spec_chain_service`. Every task status
//! the driver writes emits `status` on the task's log stream and `data-change`
//! for the task and its spec.

use std::collections::HashMap;
use std::path::{Path as FsPath, PathBuf};

use axum::{
    extract::{Path, State},
    Json,
};
use serde::Deserialize;
use tracing::{debug, error, info, warn};

use crate::agent::sdd_output::{project_commands, ProjectCommands};
use crate::agent::sdd_prompts::{
    build_changes_prompt, build_implement_prompt, build_verification_prompt, ChangesPromptInput,
    DoneTask, ImplementPromptInput, VerificationPromptInput,
};
use crate::agent::{AgentEntityContext, CLIRunnerOptions};
use crate::error::AppError;
use crate::models::sdd::SpecStage;
use crate::models::spec::{Spec, SpecStatus};
use crate::models::task::{SpecPrVerification, Task, TaskKind, TaskStatus};
use crate::routes::specs::spec_agent_type;
use crate::services::agent_service::{
    changes_between, changes_commit_message, task_commit, task_commit_message, RunnerOptions,
};
use crate::services::spec_chain_service::{self, ChainStep, SendPlan};
use crate::services::{checkout_git, repo_service, spec_service, task_service};
use crate::utils::agent_validation;
use crate::AppState;

/// Why the chain can't run: the repository is not checked out on this machine.
const NO_CHECKOUT: &str = "The repository has no local checkout";

/// `changes_data` with no files, for when git cannot compute the diff.
const NO_CHANGES: &str = r#"{"files":[],"diff":""}"#;

/// A task's error names at most this many uncommitted files.
const MAX_LISTED_FILES: usize = 20;

// ============================================================================
// Send
// ============================================================================

/// POST /api/specs/:id/send - Sends a validated spec to Tasks.
///
/// Refuses, changing nothing, unless all of these hold, in order:
/// 1. the repository has a local checkout (400);
/// 2. the spec can be sent (`ensure_can_send`) and its project commands can
///    be read, which every run of the chain needs (409/400);
/// 3. no other spec's chain runs in the checkout (409 `CHAIN_RUNNING`), first
///    checked here so a running chain's files are not reported as the user's;
/// 4. the checkout has no uncommitted changes (409 `DIRTY_TREE` with them);
/// 5. the repository's default branch resolves (locally, else `origin/`);
/// 6. the spec branch does not exist yet (409; the server never deletes one).
///
/// Then the chain tasks are created and the spec is `sent` + `generating`
/// (`begin_send`, which re-checks the spec and the lock atomically), and the
/// spec branch is created from the base and switched to (`git switch -c`: the
/// only switch the chain ever makes). If that fails, the tasks are removed and
/// the spec restored. The chain's first step starts in the background.
/// Returns the spec as sent.
pub(crate) async fn send_spec(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Spec>, AppError> {
    info!(id = %id, "POST /specs/:id/send");

    let spec_id = id.clone();
    let (spec, repository) = state
        .db
        .call(move |conn| {
            let spec = spec_service::get_spec_by_id(conn, &spec_id)?;
            let repository = repo_service::get_repository_by_id(conn, &spec.repository_id)?
                .ok_or_else(|| {
                    AppError::NotFound(format!("Repository not found: {}", spec.repository_id))
                })?;
            Ok((spec, repository))
        })
        .await?;
    let repo = repo_service::get_repo_local_path(&repository)
        .ok_or_else(|| AppError::Validation(NO_CHECKOUT.to_string()))?;

    spec_chain_service::ensure_can_send(&spec)?;
    spec_doc_and_commands(&spec)
        .map_err(|reason| AppError::Validation(format!("{reason} Edit the spec, then click Start coding again.")))?;
    let (repository_id, spec_id) = (spec.repository_id.clone(), id.clone());
    state
        .db
        .call(move |conn| {
            spec_chain_service::ensure_no_other_chain_running(conn, &repository_id, &spec_id)
        })
        .await?;

    let files = checkout_git::dirty_files(&repo).await?;
    if !files.is_empty() {
        return Err(checkout_git::dirty_tree_error(files));
    }
    let base_branch = repository.default_branch.clone();
    let base_commit = checkout_git::resolve_base(&repo, &base_branch).await?;
    let branch_name = spec_chain_service::spec_branch_name(&spec);
    if checkout_git::branch_exists(&repo, &branch_name).await? {
        return Err(AppError::Conflict(format!(
            "Branch {branch_name} already exists. Rename or delete it, then click Start coding again."
        )));
    }

    let plan = SendPlan {
        branch_name: branch_name.clone(),
        base_branch,
        base_commit: base_commit.clone(),
    };
    let (spec_id, sending) = (id.clone(), plan.clone());
    let tasks = state
        .db
        .call(move |conn| spec_chain_service::begin_send(conn, &spec_id, &sending))
        .await?;

    if let Err(e) = checkout_git::create_branch(&repo, &branch_name, &base_commit).await {
        let spec_id = id.clone();
        if let Err(undo) = state
            .db
            .call(move |conn| spec_chain_service::undo_send(conn, &spec_id))
            .await
        {
            error!(spec_id = %id, error = %undo, "Could not undo a send whose branch was not created");
        }
        return Err(e);
    }

    // Sent: the chain holds the checkout, so from here nothing may fail (the
    // client would see an error for a running chain) and the driver must run.
    let sent = stored_spec(
        &state,
        Spec {
            stage: SpecStage::Sent,
            status: SpecStatus::Generating,
            branch_name: Some(plan.branch_name),
            base_branch: Some(plan.base_branch),
            base_commit: Some(plan.base_commit),
            ..spec
        },
    )
    .await;

    state.data_emitter.emit_change("spec", "updated", Some(&id));
    for task in &tasks {
        state.data_emitter.emit_change("task", "created", Some(&task.id));
    }
    let (driver, spec_id) = (state.clone(), id.clone());
    tokio::spawn(async move { advance_chain(&driver, &spec_id).await });

    Ok(Json(sent))
}

// ============================================================================
// Retry and cancel
// ============================================================================

/// Body of `POST /api/specs/:id/resume`.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct ResumeBody {
    /// The user's note for the task's next run.
    #[serde(default)]
    note: Option<String>,
    /// Run the task on top of the uncommitted changes its last run left,
    /// instead of requiring a clean checkout.
    #[serde(default)]
    keep_changes: bool,
}

/// POST /api/specs/:id/resume - Retries a stopped chain from its next step
/// (body `{note?, keep_changes?}`, optional).
///
/// Refuses, changing nothing but the record of a recovered commit (below),
/// unless all of these hold, in order:
/// 1. the spec is sent and its chain stopped (`failed|cancelled`) (409);
/// 2. no other spec's chain runs in the checkout (409 `CHAIN_RUNNING`), first
///    checked so a running chain's files are not reported as the user's;
/// 3. the chain has a step to run: once its PR card exists, the card carries
///    on (409);
/// 4. the next task is not running (409);
/// 5. the repository has a local checkout (400), on the spec branch at the
///    step's head (the previous task's commit, or the base, for a task; the
///    last task's commit for the verification), with no uncommitted changes
///    unless `keep_changes` (409 `WRONG_BRANCH` / `HEAD_MOVED` /
///    `DIRTY_TREE`).
///
/// Before 4, a failed next task whose run was committed just before the server
/// stopped is recorded as `done` ([`recover_task_commit`]), and the step after
/// it is the one checked and run. It stays recorded even if that step is
/// refused: it only makes the task match git. The body was about the recovered
/// task, so the next one gets no note, and `keep_changes` no longer holds: that
/// run's work is in the commit, so what is uncommitted came from elsewhere.
///
/// Only then is the chain claimed (`generating`, re-checking 1 and 2
/// atomically) and the step run as [`advance_chain`] runs it: the task, with
/// the note, or, once every task is done, the PR card and its verification.
/// Returns the spec.
pub(crate) async fn resume_spec(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Option<Json<ResumeBody>>,
) -> Result<Json<Spec>, AppError> {
    info!(id = %id, "POST /specs/:id/resume");

    let ResumeBody { note, mut keep_changes } = body.map(|Json(body)| body).unwrap_or_default();
    let mut note = note.map(|n| n.trim().to_string()).filter(|n| !n.is_empty());

    let chain = load_chain(&state, &id).await?;
    spec_chain_service::ensure_stopped(&chain.spec)?;
    let (mut step, mut tip) = resumable_step(&state, &chain).await?;
    if recover_task_commit(&state, &chain, &step).await? {
        (step, tip) = resumable_step(&state, &chain).await?;
        note = None;
        keep_changes = false;
    }

    match step {
        ChainStep::RunTask { task, expected_head } => {
            if task.status == TaskStatus::Coding {
                let label = task.spec_order.map_or_else(|| task.title.clone(), task_label);
                return Err(AppError::Conflict(format!("Task {label} is already running.")));
            }
            ensure_resumable_checkout(&chain, Some(&expected_head), keep_changes).await?;
            claim_chain(&state, &id).await?;
            start_task_run(&state, &chain, &task, &expected_head, note.as_deref()).await;
        }
        ChainStep::Verify => {
            ensure_resumable_checkout(&chain, tip.as_deref(), keep_changes).await?;
            claim_chain(&state, &id).await?;
            start_verification(&state, &chain).await;
        }
        ChainStep::Idle => {
            return Err(AppError::Conflict(
                "The spec's PR card exists: continue from the card.".to_string(),
            ));
        }
    }

    let resumed = Spec { status: SpecStatus::Generating, ..chain.spec };
    Ok(Json(stored_spec(&state, resumed).await))
}

/// The stopped chain's next step and, for the verification, the commit it
/// starts from. 409 `CHAIN_RUNNING` while another spec's chain runs in the
/// checkout.
async fn resumable_step(state: &AppState, chain: &Chain) -> Result<(ChainStep, Option<String>), AppError> {
    let (repository_id, spec_id) = (chain.spec.repository_id.clone(), chain.spec.id.clone());
    state
        .db
        .call(move |conn| {
            spec_chain_service::ensure_no_other_chain_running(conn, &repository_id, &spec_id)?;
            let step = spec_chain_service::next_step(conn, &spec_id)?;
            let tip = match step {
                ChainStep::Verify => spec_chain_service::chain_tip(conn, &spec_id)?,
                _ => None,
            };
            Ok((step, tip))
        })
        .await
}

/// When `step` is a `failed` task whose run was committed but never recorded
/// (the server stopped, or the database write failed, right after the commit:
/// `checkout_git::unrecorded_commit`), records the task as `done` with that
/// commit. Without this the checkout would never be at the step's head again.
///
/// Returns whether there was such a commit: the chain's next step is then
/// another one. A `canceled` task is left alone: its run is never committed.
async fn recover_task_commit(state: &AppState, chain: &Chain, step: &ChainStep) -> Result<bool, AppError> {
    let ChainStep::RunTask { task, expected_head } = step else {
        return Ok(false);
    };
    // Without a checkout the resume is refused later, with the reason.
    let (TaskStatus::Failed, Ok((repo, branch))) = (&task.status, chain.workspace()) else {
        return Ok(false);
    };
    let message = task_commit_message(task.spec_order, &task.title);
    let Some(sha) = checkout_git::unrecorded_commit(repo, branch, expected_head, &message).await? else {
        return Ok(false);
    };

    let commit = task_commit(repo, task, expected_head, sha.clone()).await;
    let id = task.id.clone();
    let recorded = state
        .db
        .call(move |conn| {
            spec_chain_service::record_recovered_task(conn, &id, &commit.sha, &commit.changes_data, &commit.extra_files)
        })
        .await?;
    // Not recorded: another request did it, or the chain is no longer stopped.
    // Reading the step again tells which.
    if recorded {
        commit_recovered(state, &chain.spec.id, &task.id, &sha, TaskStatus::Done).await;
    }
    Ok(true)
}

/// A commit just recorded on a task or card that is now `status`: logged on
/// it, and announced.
async fn commit_recovered(state: &AppState, spec_id: &str, task_id: &str, sha: &str, status: TaskStatus) {
    info!(spec_id, task_id, commit = sha, "Recorded a commit made before the server stopped");
    let message = format!(
        "Recovered commit {}, made just before the server stopped.",
        checkout_git::short_sha(sha)
    );
    state.sse_emitter.emit_log(task_id, "info", &message, None).await;
    task_changed(state, spec_id, task_id, status.as_str()).await;
}

/// Resume's check of the checkout, before it claims the chain: on the spec
/// branch at `head` (the next task's expected head, or the chain's tip for the
/// verification), with no uncommitted changes unless `keep_changes`. 400
/// without a checkout, else the precondition's 409.
async fn ensure_resumable_checkout(
    chain: &Chain,
    head: Option<&str>,
    keep_changes: bool,
) -> Result<(), AppError> {
    let (repo, branch) = chain.workspace().map_err(AppError::Validation)?;
    if keep_changes {
        checkout_git::ensure_on_branch(repo, branch, head).await
    } else {
        checkout_git::ensure_clean_on_branch(repo, branch, head).await
    }
}

/// Claims a stopped chain (`generating`), announced.
async fn claim_chain(state: &AppState, spec_id: &str) -> Result<(), AppError> {
    let id = spec_id.to_string();
    state
        .db
        .call(move |conn| spec_chain_service::claim_chain(conn, &id))
        .await?;
    state.data_emitter.emit_change("spec", "updated", Some(spec_id));
    Ok(())
}

/// POST /api/specs/:id/cancel-chain - Gives up a stopped chain: its
/// unfinished tasks are canceled and the spec closes as `cancelled`. Refused
/// while the chain runs, and once the PR card exists (the card closes it), with
/// 409. Only database rows change: no git command runs. Returns the spec.
pub(crate) async fn cancel_spec_chain(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Spec>, AppError> {
    info!(id = %id, "POST /specs/:id/cancel-chain");

    let spec_id = id.clone();
    let (canceled, spec) = state
        .db
        .call(move |conn| {
            let canceled = spec_chain_service::cancel_chain(conn, &spec_id)?;
            Ok((canceled, spec_service::get_spec_by_id(conn, &spec_id)?))
        })
        .await?;

    for task_id in &canceled {
        task_changed(&state, &id, task_id, TaskStatus::Canceled.as_str()).await;
    }
    state.data_emitter.emit_change("spec", "updated", Some(&id));
    Ok(Json(spec))
}

// ============================================================================
// The chain driver
// ============================================================================

/// A sent spec as its chain's next step reads it.
pub(crate) struct Chain {
    pub(crate) spec: Spec,
    /// The repository's checkout, or why there is none.
    checkout: Result<PathBuf, String>,
}

impl Chain {
    /// The chain holds the checkout: an agent of it runs or is about to.
    fn is_running(&self) -> bool {
        self.spec.stage == SpecStage::Sent && self.spec.status == SpecStatus::Generating
    }

    /// The checkout and spec branch the chain works in, or why it can't.
    pub(crate) fn workspace(&self) -> Result<(&FsPath, &str), String> {
        let repo = self.checkout.as_deref().map_err(Clone::clone)?;
        let branch = self.spec.branch_name.as_deref().ok_or("The spec has no branch.")?;
        Ok((repo, branch))
    }
}

/// Reads the spec and its checkout.
pub(crate) async fn load_chain(state: &AppState, spec_id: &str) -> Result<Chain, AppError> {
    let id = spec_id.to_string();
    let (spec, repository) = state
        .db
        .call(move |conn| {
            let spec = spec_service::get_spec_by_id(conn, &id)?;
            let repository = repo_service::get_repository_by_id(conn, &spec.repository_id)?;
            Ok((spec, repository))
        })
        .await?;
    let checkout = repository
        .as_ref()
        .and_then(repo_service::get_repo_local_path)
        .ok_or_else(|| NO_CHECKOUT.to_string());
    Ok(Chain { spec, checkout })
}

/// Runs the chain's next step (see `spec_chain_service::next_step`):
/// - the next task: the checkout must be clean, on the spec branch, at the
///   previous task's commit (or the base). Otherwise the task fails with the
///   reason and the chain stops; nothing in the checkout changes;
/// - after the last task, the PR card and its verification run;
/// - nothing once the PR card exists.
///
/// Only a running chain (`sent` + `generating`) advances. Never fails: what
/// goes wrong is recorded on the task or card and logged.
pub(crate) async fn advance_chain(state: &AppState, spec_id: &str) {
    let chain = match load_chain(state, spec_id).await {
        Ok(chain) => chain,
        Err(e) => {
            warn!(spec_id, error = %e, "Could not read the spec to advance its chain");
            return;
        }
    };
    if !chain.is_running() {
        debug!(spec_id, stage = %chain.spec.stage, status = %chain.spec.status, "Chain is not running; nothing to advance");
        return;
    }

    let id = spec_id.to_string();
    let step = match state
        .db
        .call(move |conn| spec_chain_service::next_step(conn, &id))
        .await
    {
        Ok(step) => step,
        Err(e) => {
            error!(spec_id, error = %e, "Could not find the chain's next step");
            stop_chain(state, spec_id, SpecStatus::Failed).await;
            return;
        }
    };

    match step {
        ChainStep::RunTask { task, expected_head } => {
            if task.status == TaskStatus::Coding {
                debug!(spec_id, task_id = %task.id, "The next task is already running");
                return;
            }
            let checked = match chain.workspace() {
                Ok((repo, branch)) => {
                    checkout_git::ensure_clean_on_branch(repo, branch, Some(&expected_head))
                        .await
                        .map_err(|e| reason_text(&e))
                }
                Err(reason) => Err(reason),
            };
            match checked {
                Ok(()) => start_task_run(state, &chain, &task, &expected_head, None).await,
                Err(reason) => fail_before_run(state, &chain, &task, &expected_head, &reason).await,
            }
        }
        ChainStep::Verify => start_verification(state, &chain).await,
        ChainStep::Idle => debug!(spec_id, "The PR card exists; the chain has nothing to run"),
    }
}

/// Marks `task` running from `expected_head` (with the user's `note`, on a
/// retry) and starts its implement run in the checkout. The checkout must
/// already be checked.
pub(crate) async fn start_task_run(
    state: &AppState,
    chain: &Chain,
    task: &Task,
    expected_head: &str,
    note: Option<&str>,
) {
    if let Some(running) = begin_run(state, chain, task, expected_head, note).await {
        start_marked_task(state, chain, &running).await;
    }
}

/// Starts the implement run of `running`, which `begin_task_run` just marked
/// running. A failure is recorded on the task and stops the chain.
///
/// The agent starts only if the task is still `coding` right before: a late
/// run-finished notification of the task's previous run may have failed it
/// meanwhile (see [`chain_run_finished`]), and then that outcome stands.
pub(crate) async fn start_marked_task(state: &AppState, chain: &Chain, running: &Task) {
    match launch_task_run(state, chain, running).await {
        Ok(true) => info!(spec_id = %chain.spec.id, task_id = %running.id, "Spec task run started"),
        Ok(false) => info!(
            spec_id = %chain.spec.id,
            task_id = %running.id,
            "Spec task left coding before its agent started; not started"
        ),
        Err(reason) => fail_task(state, &chain.spec.id, &running.id, &reason).await,
    }
}

/// A check before `task`'s run failed: the task is marked running and then
/// failed with `reason`, so it shows why, and the chain stops.
async fn fail_before_run(
    state: &AppState,
    chain: &Chain,
    task: &Task,
    expected_head: &str,
    reason: &str,
) {
    if let Some(running) = begin_run(state, chain, task, expected_head, None).await {
        fail_task(state, &chain.spec.id, &running.id, reason).await;
    }
}

/// `begin_task_run`, announced. `None` when the task was not marked: a
/// conflict means another step owns the task or the chain stopped, so
/// nothing changes, unless the task is in a status the chain never runs a
/// task from, which stops the chain (see [`stop_on_unrunnable_task`]); any
/// other error stops the chain.
async fn begin_run(
    state: &AppState,
    chain: &Chain,
    task: &Task,
    expected_head: &str,
    note: Option<&str>,
) -> Option<Task> {
    let (id, head, note) = (task.id.clone(), expected_head.to_string(), note.map(str::to_string));
    match state
        .db
        .call(move |conn| spec_chain_service::begin_task_run(conn, &id, &head, note.as_deref()))
        .await
    {
        Ok(running) => {
            task_changed(state, &chain.spec.id, &running.id, "coding").await;
            Some(running)
        }
        Err(AppError::Conflict(reason)) => {
            info!(spec_id = %chain.spec.id, task_id = %task.id, reason = %reason, "Spec task not started");
            stop_on_unrunnable_task(state, &chain.spec.id, &task.id).await;
            None
        }
        Err(e) => {
            error!(spec_id = %chain.spec.id, task_id = %task.id, error = %e, "Could not mark the spec task running");
            stop_chain(state, &chain.spec.id, SpecStatus::Failed).await;
            None
        }
    }
}

/// After `begin_task_run` refused `task_id`: a chain left `generating` with
/// a next task it can never run (say `awaiting_review`) would hold the
/// checkout with nothing running, so it stops `failed` with why on the task.
/// A chain that stopped, or a task another step owns, stays as it is.
async fn stop_on_unrunnable_task(state: &AppState, spec_id: &str, task_id: &str) {
    let id = task_id.to_string();
    match state
        .db
        .call(move |conn| spec_chain_service::stop_on_unrunnable_task(conn, &id))
        .await
    {
        Ok(Some(reason)) => {
            error!(spec_id, task_id, reason = %reason, "Spec task can't run; the chain stopped");
            state.sse_emitter.emit_error(task_id, &reason).await;
            state.data_emitter.emit_change("task", "updated", Some(task_id));
            state.data_emitter.emit_change("spec", "updated", Some(spec_id));
        }
        Ok(None) => {}
        Err(e) => error!(spec_id, task_id, error = %e, "Could not check the spec task the chain could not run"),
    }
}

/// Starts the implement run of `task` (already marked running) in the
/// checkout, unless the task left `coding` meanwhile (`Ok(false)`). Returns
/// why it could not start.
async fn launch_task_run(state: &AppState, chain: &Chain, task: &Task) -> Result<bool, String> {
    let (repo, _) = chain.workspace()?;
    let prompt = implement_prompt(state, &chain.spec, task).await?;
    let options = runner_options(state, &chain.spec, &task.id, repo.to_path_buf(), prompt)
        .await
        .map_err(|e| reason_text(&e))?;
    if !is_coding(state, &task.id).await? {
        return Ok(false);
    }
    start_run(state, &task.id, options).await?;
    Ok(true)
}

/// Whether the task is still `coding` (`false` once deleted).
async fn is_coding(state: &AppState, task_id: &str) -> Result<bool, String> {
    let id = task_id.to_string();
    match state
        .db
        .call(move |conn| task_service::get_task_by_id(conn, &id))
        .await
    {
        Ok(task) => Ok(task.status == TaskStatus::Coding),
        Err(AppError::NotFound(_)) => Ok(false),
        Err(e) => Err(reason_text(&e)),
    }
}

/// The prompt for `task`'s implement run: the brief, the spec, the tasks
/// already committed, the generated task at the same place in the chain, the
/// project commands and the user's note (the task's `run_note`).
async fn implement_prompt(state: &AppState, spec: &Spec, task: &Task) -> Result<String, String> {
    let (spec_doc, commands) = spec_doc_and_commands(spec)?;
    let order = task.spec_order.ok_or("The task has no place in the chain.")?;
    let generated = usize::try_from(order)
        .ok()
        .and_then(|n| n.checked_sub(1))
        .and_then(|i| spec.generated_tasks.get(i))
        .ok_or_else(|| format!("The spec has no task {}.", task_label(order)))?;
    let spec_id = spec.id.clone();
    let tasks = state
        .db
        .call(move |conn| task_service::list_spec_tasks(conn, &spec_id))
        .await
        .map_err(|e| reason_text(&e))?;
    let done = done_tasks(&tasks, order);
    Ok(build_implement_prompt(&ImplementPromptInput {
        brief: spec.brief.as_deref().unwrap_or_default(),
        spec_doc,
        task: generated,
        done: &done,
        commands: &commands,
        note: task.run_note.as_deref(),
    }))
}

/// The committed spec tasks before chain position `before`, in order.
fn done_tasks(tasks: &[Task], before: i64) -> Vec<DoneTask> {
    tasks
        .iter()
        .filter(|t| t.kind == TaskKind::SpecTask && t.status == TaskStatus::Done)
        .filter_map(|t| {
            let order = t.spec_order.filter(|o| *o < before)?;
            Some(DoneTask {
                id: task_label(order),
                title: t.title.clone(),
                commit_sha: t.commit_sha.clone()?,
            })
        })
        .collect()
}

/// Creates the spec PR card and starts its verification run on the spec
/// branch. A run that can't start is recorded on the card as blocked checks,
/// which releases the spec (`ready`).
///
/// A conflict (the spec already has its PR card, or was not sent) means
/// another step got there first and owns the chain: nothing changes.
pub(crate) async fn start_verification(state: &AppState, chain: &Chain) {
    let spec_id = chain.spec.id.as_str();
    let id = spec_id.to_string();
    let card = match state
        .db
        .call(move |conn| spec_chain_service::create_pr_task(conn, &id))
        .await
    {
        Ok(card) => card,
        Err(AppError::Conflict(reason)) => {
            info!(spec_id, reason = %reason, "Spec PR card not created");
            return;
        }
        Err(e) => {
            error!(spec_id, error = %e, "Could not create the spec PR card");
            stop_chain(state, spec_id, SpecStatus::Failed).await;
            return;
        }
    };
    state.data_emitter.emit_change("task", "created", Some(&card.id));
    task_changed(state, spec_id, &card.id, "coding").await;

    match launch_verification(state, chain, &card).await {
        Ok(()) => info!(spec_id, task_id = %card.id, "Verification run started"),
        Err(reason) => record_blocked_checks(state, chain, &card.id, &reason).await,
    }
}

/// Starts the verification run on `card`, once the checkout is on the spec
/// branch at the last task's commit (`chain_tip`, which the run's completion
/// checks too). Returns why it could not start.
async fn launch_verification(state: &AppState, chain: &Chain, card: &Task) -> Result<(), String> {
    let (repo, branch) = chain.workspace()?;
    let spec_id = chain.spec.id.clone();
    let tip = state
        .db
        .call(move |conn| spec_chain_service::chain_tip(conn, &spec_id))
        .await
        .map_err(|e| reason_text(&e))?;
    checkout_git::ensure_on_branch(repo, branch, tip.as_deref())
        .await
        .map_err(|e| reason_text(&e))?;

    let (spec_doc, commands) = spec_doc_and_commands(&chain.spec)?;
    let prompt = build_verification_prompt(&VerificationPromptInput {
        spec_doc,
        commands: &commands,
    });
    let options = runner_options(state, &chain.spec, &card.id, repo.to_path_buf(), prompt)
        .await
        .map_err(|e| reason_text(&e))?;
    start_run(state, &card.id, options).await
}

/// Records checks that could not run on the PR card: `{blocked, n/a,
/// <reason>}`, with the spec branch's changes since its base. The card awaits
/// review and the spec is released.
async fn record_blocked_checks(state: &AppState, chain: &Chain, card_id: &str, reason: &str) {
    warn!(spec_id = %chain.spec.id, task_id = card_id, reason, "Verification run could not start");
    let changes = match (chain.workspace(), chain.spec.base_commit.as_deref()) {
        (Ok((repo, branch)), Some(base)) => branch_changes(repo, base, branch).await,
        _ => NO_CHANGES.to_string(),
    };
    let verification = SpecPrVerification {
        result: "blocked".to_string(),
        tests: "n/a".to_string(),
        notes: reason.to_string(),
        dirty_files: vec![],
    };
    let id = card_id.to_string();
    match state
        .db
        .call(move |conn| spec_chain_service::record_verification(conn, &id, &verification, &changes))
        .await
    {
        Ok(()) => {
            state.sse_emitter.emit_error(card_id, reason).await;
            task_changed(state, &chain.spec.id, card_id, "awaiting_review").await;
        }
        Err(e) => {
            error!(spec_id = %chain.spec.id, task_id = card_id, error = %e, "Could not record the blocked verification");
        }
    }
}

/// The spec branch's changes from `base` to its tip (`refs/heads/<branch>`),
/// or no changes when git can't compute them.
async fn branch_changes(repo: &FsPath, base: &str, branch: &str) -> String {
    let tip = match checkout_git::resolve_base(repo, branch).await {
        Ok(tip) => tip,
        Err(e) => {
            warn!(branch, error = %e, "Could not resolve the spec branch");
            return NO_CHANGES.to_string();
        }
    };
    checkout_git::changes_data(repo, base, &tip).await.unwrap_or_else(|e| {
        warn!(base, tip = %tip, error = %e, "Could not compute the spec branch's changes");
        NO_CHANGES.to_string()
    })
}

// ============================================================================
// The PR card
// ============================================================================

/// The precheck before an action on the PR card (a change request, Create PR).
/// Refuses with the first failure, in order:
/// 1. another spec's chain runs in the checkout (409 `CHAIN_RUNNING`), first
///    checked so a running chain's files are not reported as the user's;
/// 2. the repository has no local checkout (400);
/// 3. the checkout is not on the spec branch at the card's tip (`pr_tip`), or
///    has uncommitted changes (409 `WRONG_BRANCH` / `HEAD_MOVED` /
///    `DIRTY_TREE`).
///
/// `recovered` is the card's tip when its last commit is not recorded yet
/// ([`unrecorded_pr_commit`]).
pub(crate) async fn ensure_pr_checkout(
    state: &AppState,
    chain: &Chain,
    recovered: Option<&str>,
) -> Result<(), AppError> {
    let (repository_id, spec_id) = (chain.spec.repository_id.clone(), chain.spec.id.clone());
    let tip = state
        .db
        .call(move |conn| {
            spec_chain_service::ensure_no_other_chain_running(conn, &repository_id, &spec_id)?;
            spec_chain_service::pr_tip(conn, &spec_id)
        })
        .await?;
    let (repo, branch) = chain.workspace().map_err(AppError::Validation)?;
    checkout_git::ensure_clean_on_branch(repo, branch, recovered.or(tip.as_deref())).await
}

/// The commit of a change request that was never recorded on the PR card.
struct PrCommit {
    sha: String,
    /// The spec branch's changes up to it.
    changes: String,
}

/// When the PR card awaits review and the checkout is at the commit of its last
/// change request, which was never recorded (the server stopped, or the
/// database write failed, right after the commit), that commit. Only reads.
/// Without it the checkout would never be at the card's tip again.
///
/// It comes before [`ensure_pr_checkout`], and refuses like its first check
/// while another spec's chain runs in the checkout.
async fn unrecorded_pr_commit(
    state: &AppState,
    chain: &Chain,
    card_id: &str,
) -> Result<Option<PrCommit>, AppError> {
    let (repository_id, spec_id, id) =
        (chain.spec.repository_id.clone(), chain.spec.id.clone(), card_id.to_string());
    let (card, tip) = state
        .db
        .call(move |conn| {
            spec_chain_service::ensure_no_other_chain_running(conn, &repository_id, &spec_id)?;
            Ok((task_service::get_task_by_id(conn, &id)?, spec_chain_service::pr_tip(conn, &spec_id)?))
        })
        .await?;
    // No request, no commit of one. Without a checkout the action is refused
    // next, with the reason.
    let (TaskStatus::AwaitingReview, Some(request), Some(tip), Some(base), Ok((repo, branch))) = (
        &card.status,
        card.run_note.as_deref(),
        tip,
        chain.spec.base_commit.as_deref(),
        chain.workspace(),
    ) else {
        return Ok(None);
    };
    let message = changes_commit_message(Some(request));
    let Some(sha) = checkout_git::unrecorded_commit(repo, branch, &tip, &message).await? else {
        return Ok(None);
    };

    let changes = changes_between(repo, base, &sha).await;
    Ok(Some(PrCommit { sha, changes }))
}

/// Records the card's [`unrecorded_pr_commit`], with the spec branch's changes,
/// and clears the error the restart left. Returns the commit, if there was one.
pub(crate) async fn recover_pr_commit(
    state: &AppState,
    chain: &Chain,
    card_id: &str,
) -> Result<Option<String>, AppError> {
    let Some(PrCommit { sha, changes }) = unrecorded_pr_commit(state, chain, card_id).await? else {
        return Ok(None);
    };
    let (id, commit) = (card_id.to_string(), sha.clone());
    let recorded = state
        .db
        .call(move |conn| spec_chain_service::record_recovered_pr_changes(conn, &id, &commit, &changes))
        .await?;
    if !recorded {
        // The card left review meanwhile; claiming it says why it can't run.
        return Ok(None);
    }
    commit_recovered(state, &chain.spec.id, card_id, &sha, TaskStatus::AwaitingReview).await;
    Ok(Some(sha))
}

/// A change request on the spec PR card: the user's chat `request` while the
/// card awaits review. After [`ensure_pr_checkout`] (which refuses, changing
/// nothing), the card runs again with the request as its `run_note` and the
/// spec holds the checkout (`begin_pr_changes`, which re-checks the card and
/// the lock atomically); the user's message joins the card's chat; the
/// review-changes run starts in the checkout. A run that can't start returns
/// the card to review with the reason (`record_pr_changes`), and the request
/// still succeeds: the card shows why.
///
/// When the server stopped before recording the previous request's commit
/// ([`unrecorded_pr_commit`]), this one goes on from that commit, which is
/// recorded as the card runs again. A refused request does not record it, so
/// Create PR still stops to have it reviewed.
pub(crate) async fn request_pr_changes(state: &AppState, card: &Task, request: &str) -> Result<(), AppError> {
    let spec_id = card
        .spec_id
        .clone()
        .ok_or_else(|| AppError::Conflict("The PR card has no spec.".to_string()))?;
    let chain = load_chain(state, &spec_id).await?;
    let recovered = unrecorded_pr_commit(state, &chain, &card.id).await?;
    let recovered_sha = recovered.as_ref().map(|commit| commit.sha.clone());
    ensure_pr_checkout(state, &chain, recovered_sha.as_deref()).await?;

    let (id, note) = (card.id.clone(), request.to_string());
    let running = state
        .db
        .call(move |conn| {
            let recovered = recovered.as_ref().map(|commit| (commit.sha.as_str(), commit.changes.as_str()));
            spec_chain_service::begin_pr_changes(conn, &id, &note, recovered)
        })
        .await?;
    match recovered_sha {
        Some(sha) => commit_recovered(state, &spec_id, &running.id, &sha, TaskStatus::Coding).await,
        None => task_changed(state, &spec_id, &running.id, "coding").await,
    }
    state
        .sse_emitter
        .store_event(&running.id, crate::routes::tasks::user_chat_event(request))
        .await;

    match launch_pr_changes(state, &chain, &running, request).await {
        Ok(()) => info!(spec_id = %spec_id, task_id = %running.id, "Review-changes run started"),
        Err(reason) => record_changes_not_started(state, &spec_id, &running.id, &reason).await,
    }
    Ok(())
}

/// Starts the review-changes run on `card` (already marked running) in the
/// checkout. Returns why it could not start.
async fn launch_pr_changes(state: &AppState, chain: &Chain, card: &Task, request: &str) -> Result<(), String> {
    let (repo, _) = chain.workspace()?;
    let (spec_doc, commands) = spec_doc_and_commands(&chain.spec)?;
    let spec_id = chain.spec.id.clone();
    let tasks = state
        .db
        .call(move |conn| task_service::list_spec_tasks(conn, &spec_id))
        .await
        .map_err(|e| reason_text(&e))?;
    let done = done_tasks(&tasks, i64::MAX);
    let prompt = build_changes_prompt(&ChangesPromptInput {
        brief: chain.spec.brief.as_deref().unwrap_or_default(),
        spec_doc,
        done: &done,
        commands: &commands,
        request,
    });
    let options = runner_options(state, &chain.spec, &card.id, repo.to_path_buf(), prompt)
        .await
        .map_err(|e| reason_text(&e))?;
    start_run(state, &card.id, options).await
}

/// A review-changes run that could not start: the card returns to review with
/// `reason` and the spec is released.
async fn record_changes_not_started(state: &AppState, spec_id: &str, card_id: &str, reason: &str) {
    warn!(spec_id, task_id = card_id, reason, "Review-changes run could not start");
    let (id, error) = (card_id.to_string(), reason.to_string());
    match state
        .db
        .call(move |conn| spec_chain_service::record_pr_changes(conn, &id, Err(error)))
        .await
    {
        Ok(()) => {
            state.sse_emitter.emit_error(card_id, reason).await;
            task_changed(state, spec_id, card_id, "awaiting_review").await;
        }
        Err(e) => error!(spec_id, task_id = card_id, error = %e, "Could not record the review-changes run that did not start"),
    }
}

// ============================================================================
// Run-finished listener
// ============================================================================

/// After a task run ended and its outcome was recorded: a spec task `done`
/// advances its chain, `failed` or `canceled` stops it. Standard tasks need
/// nothing, and neither does the PR card (its completion released the spec).
/// A spec task still `coding` with no agent lost its outcome (e.g. a database
/// error): it fails, so the chain does not wait forever.
pub(crate) async fn chain_run_finished(state: &AppState, task_id: &str) {
    let id = task_id.to_string();
    let task = match state
        .db
        .call(move |conn| task_service::get_task_by_id(conn, &id))
        .await
    {
        Ok(task) => task,
        Err(AppError::NotFound(_)) => {
            debug!(task_id, "Task deleted before its run ended; no chain to advance");
            return;
        }
        Err(e) => {
            warn!(task_id, error = %e, "Could not read the task after its run ended");
            return;
        }
    };
    if task.kind != TaskKind::SpecTask {
        return;
    }
    let Some(spec_id) = task.spec_id.as_deref() else {
        warn!(task_id, "Spec task has no spec");
        return;
    };

    match task.status {
        TaskStatus::Done => advance_chain(state, spec_id).await,
        TaskStatus::Failed => stop_chain(state, spec_id, SpecStatus::Failed).await,
        TaskStatus::Canceled => stop_chain(state, spec_id, SpecStatus::Cancelled).await,
        TaskStatus::Coding if !state.agent_service.is_running(task_id).await => {
            let reason = "The run ended, but its result could not be recorded. Retry to run it again.";
            fail_task(state, spec_id, task_id, reason).await;
        }
        other => debug!(task_id, status = %other, "Spec task run ended; nothing to do"),
    }
}

// ============================================================================
// Helpers
// ============================================================================

/// Starts the agent of a chain run (a spec task or the PR card). Returns why
/// it could not start.
async fn start_run(state: &AppState, task_id: &str, options: RunnerOptions) -> Result<(), String> {
    state
        .agent_service
        .start_agent(AgentEntityContext::Task { task_id: task_id.to_string() }, options)
        .await
        .map_err(|e| format!("Could not start the agent: {}", reason_text(&e)))
}

/// The spec as stored, to answer a request that started its chain. The chain
/// already runs, so a failed read must not fail the request: `fallback`, the
/// spec as the request left it, answers instead.
async fn stored_spec(state: &AppState, fallback: Spec) -> Spec {
    let id = fallback.id.clone();
    match state
        .db
        .call(move |conn| spec_service::get_spec_by_id(conn, &id))
        .await
    {
        Ok(spec) => spec,
        Err(e) => {
            warn!(spec_id = %fallback.id, error = %e, "Could not reload the spec; answering with the fields the request set");
            fallback
        }
    }
}

/// Records why a running spec task failed and stops the chain.
async fn fail_task(state: &AppState, spec_id: &str, task_id: &str, reason: &str) {
    warn!(spec_id, task_id, reason, "Spec task failed");
    let (id, error) = (task_id.to_string(), reason.to_string());
    match state
        .db
        .call(move |conn| spec_chain_service::record_task_failed(conn, &id, &error))
        .await
    {
        Ok(true) => {
            state.sse_emitter.emit_error(task_id, reason).await;
            task_changed(state, spec_id, task_id, "failed").await;
        }
        Ok(false) => info!(spec_id, task_id, "Spec task left coding first; its failure is not recorded"),
        Err(e) => error!(spec_id, task_id, error = %e, "Could not record the spec task's failure"),
    }
    stop_chain(state, spec_id, SpecStatus::Failed).await;
}

/// Stops a running chain as `failed` or `cancelled` (a stopped one stays).
async fn stop_chain(state: &AppState, spec_id: &str, status: SpecStatus) {
    let id = spec_id.to_string();
    match state
        .db
        .call(move |conn| spec_chain_service::stop_chain(conn, &id, status))
        .await
    {
        Ok(()) => state.data_emitter.emit_change("spec", "updated", Some(spec_id)),
        Err(e) => error!(spec_id, error = %e, "Could not stop the spec's chain"),
    }
}

/// A task status the driver wrote: `status` on the task's log stream, and
/// `data-change` for the task and its spec.
async fn task_changed(state: &AppState, spec_id: &str, task_id: &str, status: &str) {
    state.sse_emitter.emit_status(task_id, status).await;
    state.data_emitter.emit_change("task", "updated", Some(task_id));
    state.data_emitter.emit_change("spec", "updated", Some(spec_id));
}

/// CLI runner options for a chain run: the spec's agent (the same one its
/// spec runs use, see `specs::spec_agent_type`), model and effort (stale
/// values dropped with a warning on the task's log), working in the checkout,
/// not plan-only, with no extra directories.
async fn runner_options(
    state: &AppState,
    spec: &Spec,
    task_id: &str,
    cwd: PathBuf,
    prompt: String,
) -> Result<RunnerOptions, AppError> {
    let agent_type = spec_agent_type(spec.agent_type.as_deref())?;
    let (model, effort) = agent_validation::resolve_agent_config_for_run(
        state,
        task_id,
        &agent_type,
        spec.agent_model.as_deref(),
        spec.agent_effort.as_deref(),
    )
    .await?;
    Ok(RunnerOptions::CLI(CLIRunnerOptions {
        entity_id: task_id.to_string(),
        agent_type,
        prompt,
        model,
        effort,
        cwd,
        env: HashMap::new(),
        plan_only: false,
        read_dirs: vec![],
    }))
}

/// The spec text the chain implements (the user's edit, else the agent's
/// draft: what the validation checked) and the project commands it declares.
fn spec_doc_and_commands(spec: &Spec) -> Result<(&str, ProjectCommands), String> {
    let spec_doc = spec.current_spec().ok_or("The spec has no text to implement.")?;
    let commands = project_commands(spec_doc)
        .map_err(|e| format!("The spec's project commands can't be read: {e}."))?;
    Ok((spec_doc, commands))
}

/// `T001`: a spec task's label, from its place in the chain.
fn task_label(order: i64) -> String {
    format!("T{order:03}")
}

/// An error as the user reads it on a task: the message without the error
/// kind's prefix, and for an uncommitted tree the files (at most
/// [`MAX_LISTED_FILES`]).
fn reason_text(e: &AppError) -> String {
    match e {
        AppError::Precondition { message, files, .. } if !files.is_empty() => {
            let mut listed = files
                .iter()
                .take(MAX_LISTED_FILES)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            if files.len() > MAX_LISTED_FILES {
                listed.push_str(&format!(" and {} more", files.len() - MAX_LISTED_FILES));
            }
            format!("{message} Files: {listed}.")
        }
        AppError::Precondition { message, .. }
        | AppError::Validation(message)
        | AppError::Conflict(message)
        | AppError::NotFound(message) => message.clone(),
        AppError::Internal(inner) => inner.to_string(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn precondition(files: usize) -> AppError {
        AppError::Precondition {
            code: checkout_git::DIRTY_TREE,
            message: "Dirty.".to_string(),
            files: (1..=files).map(|n| format!("f{n}")).collect(),
        }
    }

    #[test]
    fn reason_text_lists_the_files_of_a_dirty_tree() {
        assert_eq!(reason_text(&precondition(2)), "Dirty. Files: f1, f2.");
        let many = reason_text(&precondition(MAX_LISTED_FILES + 3));
        assert!(many.ends_with(", f20 and 3 more."), "{many}");
        assert_eq!(reason_text(&precondition(0)), "Dirty.");
    }

    #[test]
    fn reason_text_drops_the_error_kind_prefix() {
        assert_eq!(reason_text(&AppError::Conflict("Busy.".into())), "Busy.");
        assert_eq!(reason_text(&AppError::Validation("Bad.".into())), "Bad.");
        assert_eq!(
            reason_text(&AppError::Internal(anyhow::anyhow!("Commit failed: hook"))),
            "Commit failed: hook"
        );
    }
}
