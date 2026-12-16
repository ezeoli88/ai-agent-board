//! Send to Tasks and the chain driver.
//!
//! `POST /api/specs/{id}/send` ([`send_spec`]) checks the repository's
//! checkout, creates the spec's chain tasks, creates and switches to the spec
//! branch, and starts the chain. [`advance_chain`] runs the chain's next step:
//! the next task's implement run, then the verification run on the spec PR
//! card. The run-finished listener calls [`chain_run_finished`] after every
//! task run, once its outcome is recorded, so the chain moves on or stops.
//! The user stops it at any moment with [`request_stop`]. A stopped chain is
//! retried with [`resume_spec`] or given up with [`cancel_spec_chain`]. Once the
//! PR card awaits review, the task routes ask for changes on it
//! ([`request_pr_changes`]), run its checks again ([`run_checks_again`]) or
//! create its PR (`tasks::create_spec_pr`), after [`ensure_pr_checkout`];
//! `spec_conflicts` has what follows when its base branch conflicts. A commit
//! that was made but not recorded because the server stopped in between is found
//! and recorded by the next retry ([`recover_task_commit`]) or action on the card
//! ([`unrecorded_pr_commit`]). The commits the user makes on the spec branch
//! while the chain is stopped or the card awaits review are taken in by the next
//! retry or action on the card.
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
    build_adversarial_review_prompt, build_changes_prompt, build_implement_prompt,
    build_verification_prompt, AdversarialReviewPromptInput, ChangesPromptInput, DoneTask,
    ImplementPromptInput, VerificationPromptInput,
};
use crate::agent::{AgentEntityContext, CLIRunnerOptions};
use crate::error::AppError;
use crate::models::sdd::SpecStage;
use crate::models::spec::{Spec, SpecStatus};
use crate::models::task::{AdversarialReview, Task, TaskKind, TaskStatus};
use crate::routes::specs::spec_agent_type;
use crate::routes::tasks;
use crate::services::agent_service::{
    blocked_checks, changes_between, changes_commit_message, task_commit, task_commit_message, RunnerOptions,
};
use crate::services::spec_chain_service::{self, ChainStep, PrTip, SendPlan};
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
    crate::routes::spec_runs::discard_plan_dir(&state, &id);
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
/// 5. the repository has a local checkout (400), on the spec branch, which
///    still has the step's head (the previous task's commit, or the base, for a
///    task; the last task's commit for the verification), with no merge in
///    progress and no uncommitted changes unless `keep_changes` (409
///    `WRONG_BRANCH` / `HEAD_MOVED` / `MERGE_IN_PROGRESS` / `DIRTY_TREE`).
///
/// With `keep_changes`, a task also needs that no merge is in progress: its
/// commit would finish the merge, so it would be refused after the whole run.
///
/// The commits the user made after the step's head are taken in: a task runs
/// from the last of them, so its own changes start there, and the verification's
/// PR card has it as its tip. Its log says up to which one. Only this does so:
/// [`advance_chain`], which nobody asked for, refuses them.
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
/// That goes on even if this request is dropped, as when the page is reloaded.
/// Returns the spec.
pub(crate) async fn resume_spec(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Option<Json<ResumeBody>>,
) -> Result<Json<Spec>, AppError> {
    info!(id = %id, "POST /specs/:id/resume");

    let body = body.map(|Json(body)| body).unwrap_or_default();
    tasks::detached("Retrying the chain", async move { resume_chain(&state, &id, body).await }).await.map(Json)
}

/// The work of [`resume_spec`].
async fn resume_chain(state: &AppState, id: &str, body: ResumeBody) -> Result<Spec, AppError> {
    let ResumeBody { note, mut keep_changes } = body;
    let mut note = note.map(|n| n.trim().to_string()).filter(|n| !n.is_empty());

    let chain = load_chain(state, id).await?;
    spec_chain_service::ensure_stopped(&chain.spec)?;
    let (mut step, mut tip) = resumable_step(state, &chain).await?;
    if recover_task_commit(state, &chain, &step).await? {
        (step, tip) = resumable_step(state, &chain).await?;
        note = None;
        keep_changes = false;
    }

    match step {
        ChainStep::RunTask { task, expected_head } => {
            if task.status == TaskStatus::Coding {
                let label = task.spec_order.map_or_else(|| task.title.clone(), task_label);
                return Err(AppError::Conflict(format!("Task {label} is already running.")));
            }
            let commit = ensure_resumable_checkout(&chain, Some(&expected_head), keep_changes).await?;
            if keep_changes {
                let (repo, _) = chain.workspace().map_err(AppError::Validation)?;
                checkout_git::ensure_not_merging(repo).await?;
            }
            claim_chain(state, id).await?;
            let start = commit.unwrap_or_else(|| expected_head.clone());
            // Not again when the task's last run already started there.
            if start != expected_head && task.base_commit.as_ref() != Some(&start) {
                log_recorded_commits(state, &task.id, &start).await;
            }
            start_task_run(state, &chain, &task, &start, note.as_deref()).await;
        }
        ChainStep::Verify => {
            let commit = ensure_resumable_checkout(&chain, tip.as_deref(), keep_changes).await?;
            claim_chain(state, id).await?;
            start_verification(state, &chain, commit.as_deref()).await;
        }
        ChainStep::Idle => {
            return Err(AppError::Conflict(
                "The spec's PR card exists: continue from the card.".to_string(),
            ));
        }
    }

    let resumed = Spec { status: SpecStatus::Generating, ..chain.spec };
    Ok(stored_spec(state, resumed).await)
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
/// commit. Without this its work would be taken for the user's, and done again.
/// The run started from the task's `base_commit`, which is after the step's head
/// when it took in commits of the user's.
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
    let start = task.base_commit.as_deref().unwrap_or(expected_head);
    let message = task_commit_message(task.spec_order, &task.title);
    let Some(sha) = checkout_git::unrecorded_commit(repo, branch, start, &message).await? else {
        return Ok(false);
    };

    let commit = task_commit(repo, task, start, sha.clone()).await;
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
/// branch, which still has `tip` (the next task's expected head, or the chain's
/// tip for the verification), with no merge in progress and no uncommitted
/// changes unless `keep_changes`. 400 without a checkout, else the precondition's
/// 409. Returns the last commit the user made after `tip`, if any, for the step to
/// go on from.
async fn ensure_resumable_checkout(
    chain: &Chain,
    tip: Option<&str>,
    keep_changes: bool,
) -> Result<Option<String>, AppError> {
    let (repo, branch) = chain.workspace().map_err(AppError::Validation)?;
    checkout_git::ensure_on_branch(repo, branch, None).await?;
    let head = checkout_git::head_sha(repo).await?;
    let behind = tip.filter(|tip| *tip != head);
    if let Some(tip) = behind {
        if !checkout_git::is_ancestor(repo, tip, &head).await? {
            let tip = checkout_git::short_sha(tip);
            return Err(head_moved(format!(
                "The spec branch no longer has the chain's last commit ({tip}). Put the branch back at {tip}, then click Retry."
            )));
        }
    }
    if !keep_changes {
        checkout_git::ensure_clean_on_branch(repo, branch, Some(&head)).await?;
    }
    Ok(behind.is_some().then_some(head))
}

/// Claims a stopped chain (`generating`), announced. It starts with no request to
/// stop it.
async fn claim_chain(state: &AppState, spec_id: &str) -> Result<(), AppError> {
    let (agents, id) = (state.agent_service.clone(), spec_id.to_string());
    state
        .db
        .call(move |conn| {
            spec_chain_service::claim_chain(conn, &id)?;
            agents.clear_stop_request(&id);
            Ok(())
        })
        .await?;
    state.data_emitter.emit_change("spec", "updated", Some(spec_id));
    Ok(())
}

/// Stop agent on a sent spec: stops the chain, whatever of it runs (a task, the
/// verification or a change request) and whenever this arrives. 409 when its
/// chain does not run.
///
/// With a run marked `coding`, the spec keeps the checkout until that run's agent
/// is gone: only its agent is stopped here, and the run's end records the outcome
/// (a spec task `canceled` and the chain `cancelled`; the PR card back in review
/// and the spec `ready`). Between two runs no agent is alive, and the chain is
/// `cancelled` at once (`stop_between_runs`).
///
/// The request is also kept (`AgentService::request_stop`), for the two moments
/// when there is no agent to stop yet or any more:
/// - the run is marked and its agent not started: [`start_run`] stops it as soon
///   as it starts. The request is kept first and the agent looked for next, while
///   [`start_run`] starts the agent first and looks for a request next, so at
///   least one of them sees the other;
/// - the run is finishing well: it is recorded as it ended, and
///   [`advance_chain`] then stops the chain instead of starting the next one.
///
/// It is kept in the same database call that finds the run `coding`, and dropped
/// in the one that makes the chain run again ([`claim_chain`], [`claim_card`]).
/// Those calls go one at a time, so a request is seen by the run it was made for,
/// and never by a later retry.
pub(crate) async fn request_stop(state: &AppState, spec_id: &str) -> Result<(), AppError> {
    let (agents, id) = (state.agent_service.clone(), spec_id.to_string());
    let running = state
        .db
        .call(move |conn| {
            let running = spec_chain_service::stop_between_runs(conn, &id)?;
            if running.is_some() {
                agents.request_stop(&id);
            }
            Ok(running)
        })
        .await?;
    match running {
        Some(task_id) => {
            info!(spec_id, task_id = %task_id, "Stop requested for the chain's agent");
            // An error is one of the two moments above.
            let _ = state.agent_service.cancel_agent(&task_id).await;
        }
        None => {
            info!(spec_id, "Chain stopped between two runs");
            state.data_emitter.emit_change("spec", "updated", Some(spec_id));
        }
    }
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
#[derive(Clone)]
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
/// Only a running chain (`sent` + `generating`) advances, and one the user asked
/// to stop while its last run was finishing stops here instead
/// ([`request_stop`]). Never fails: what goes wrong is recorded on the task or
/// card and logged.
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

    let (agents, id) = (state.agent_service.clone(), spec_id.to_string());
    let step = match state
        .db
        .call(move |conn| {
            // Not while a run is marked: its own end stops the chain.
            if agents.stop_requested(&id) && spec_chain_service::stop_between_runs(conn, &id)?.is_none() {
                return Ok(None);
            }
            spec_chain_service::next_step(conn, &id).map(Some)
        })
        .await
    {
        Ok(Some(step)) => step,
        Ok(None) => {
            info!(spec_id, "Chain stopped by the user; its next step does not start");
            state.data_emitter.emit_change("spec", "updated", Some(spec_id));
            return;
        }
        Err(AppError::Conflict(reason)) => {
            debug!(spec_id, reason = %reason, "The chain stopped meanwhile; nothing to advance");
            return;
        }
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
        ChainStep::Verify => start_verification(state, &chain, None).await,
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
    start_run(state, &chain.spec.id, &task.id, options).await?;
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

/// Creates the spec PR card and starts its verification run on the spec branch.
/// The card has the commits the user made after the last task's, up to
/// `users_commit`, if any. A run that can't start is recorded on the card as
/// blocked checks, which releases the spec (`ready`).
///
/// Here, and not before, the spec's base commit moves to the last commit of the
/// base branch that its own has ([`new_base`]), as after the user merged it while
/// the chain was stopped. Until then a commit of the chain may not have that merge
/// yet, and the user can still undo it.
///
/// A conflict (the spec already has its PR card, or its chain does not run)
/// means another step got there first and owns the chain, or that the user
/// stopped it: nothing changes.
pub(crate) async fn start_verification(state: &AppState, chain: &Chain, users_commit: Option<&str>) {
    let spec_id = chain.spec.id.as_str();
    let (base_commit, commits) = match (chain.workspace(), users_commit) {
        (Ok((repo, _)), Some(sha)) => {
            let tip = tip_at(chain, repo, sha).await;
            (tip.base_commit.clone(), Some(tip))
        }
        (Ok((repo, _)), None) => match chain_tip(state, spec_id).await {
            Some(tip) => (new_base(chain, repo, &tip).await, None),
            None => (None, None),
        },
        // The run can't start either, which says why.
        (Err(_), _) => (None, None),
    };
    let id = spec_id.to_string();
    let card = match state
        .db
        .call(move |conn| {
            spec_chain_service::create_pr_task(conn, &id, base_commit.as_deref(), commits.as_ref())
        })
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
    if let Some(sha) = users_commit {
        log_recorded_commits(state, &card.id, sha).await;
    }
    task_changed(state, spec_id, &card.id, "coding").await;
    start_checks(state, chain, &card).await;
}

/// The last commit of the chain's tasks (`chain_tip`), `None` when it can't be
/// read.
async fn chain_tip(state: &AppState, spec_id: &str) -> Option<String> {
    let id = spec_id.to_string();
    state
        .db
        .call(move |conn| spec_chain_service::chain_tip(conn, &id))
        .await
        .unwrap_or_else(|e| {
            warn!(spec_id, error = %e, "Could not read the chain's last commit; the base commit stays");
            None
        })
}

/// Starts the verification run on `card`, already marked running, or records why
/// it could not start as blocked checks.
async fn start_checks(state: &AppState, chain: &Chain, card: &Task) {
    match launch_verification(state, chain, card).await {
        Ok(()) => info!(spec_id = %chain.spec.id, task_id = %card.id, "Verification run started"),
        Err(reason) => record_blocked_checks(state, chain, card, &reason).await,
    }
}

/// Starts the verification run on `card`, once the checkout is on the spec
/// branch at the card's tip (`pr_tip`, which the run's completion checks too).
/// Returns why it could not start.
async fn launch_verification(state: &AppState, chain: &Chain, card: &Task) -> Result<(), String> {
    let (repo, branch) = chain.workspace()?;
    let spec_id = chain.spec.id.clone();
    let tip = state
        .db
        .call(move |conn| spec_chain_service::pr_tip(conn, &spec_id))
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
    start_run(state, &chain.spec.id, &card.id, options).await
}

/// Records checks that could not run on the PR card: `{blocked, n/a,
/// <reason>}` for the card's tip, with the spec branch's changes since its base.
/// The card awaits review and the spec is released. No `error` event: the card
/// goes on, and an open page takes one for a failed task and stops listening.
async fn record_blocked_checks(state: &AppState, chain: &Chain, card: &Task, reason: &str) {
    let card_id = card.id.as_str();
    warn!(spec_id = %chain.spec.id, task_id = card_id, reason, "Verification run could not start");
    let changes = match (chain.workspace(), card.base_commit.as_deref()) {
        (Ok((repo, branch)), Some(base)) => branch_changes(repo, base, branch).await,
        _ => NO_CHANGES.to_string(),
    };
    let (id, spec_id, notes) = (card_id.to_string(), chain.spec.id.clone(), reason.to_string());
    match state
        .db
        .call(move |conn| {
            let tip = spec_chain_service::pr_tip(conn, &spec_id).ok().flatten();
            spec_chain_service::record_verification(conn, &id, &blocked_checks(notes, tip), &changes)
        })
        .await
    {
        Ok(()) => {
            state.sse_emitter.emit_log(card_id, "warn", reason, None).await;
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

/// The precheck before an action on the PR card (a change request, its checks
/// again, Create PR).
/// Returns the commits the user made on top of the card's last one, if any, for
/// the action to record when it claims the card: the user may fix by hand what
/// made a PR fail. Refuses with the first failure, in order:
/// 1. another spec holds the checkout (409 `CHAIN_RUNNING`), first checked so
///    its files are not reported as the user's;
/// 2. the repository has no local checkout (400);
/// 3. the checkout is not on the spec branch, the branch no longer has the
///    card's tip (`pr_tip`), a merge is in progress or there are uncommitted
///    changes (409 `WRONG_BRANCH` / `HEAD_MOVED` / `MERGE_IN_PROGRESS` /
///    `DIRTY_TREE`).
///
/// `recovered` is the card's tip when its last commit is not recorded yet
/// ([`unrecorded_pr_commit`]).
pub(crate) async fn ensure_pr_checkout(
    state: &AppState,
    chain: &Chain,
    recovered: Option<&str>,
) -> Result<Option<PrTip>, AppError> {
    let tip = free_pr_tip(state, chain).await?;
    let (repo, branch) = chain.workspace().map_err(AppError::Validation)?;
    checkout_git::ensure_on_branch(repo, branch, None).await?;
    let head = checkout_git::head_sha(repo).await?;
    let commits = match recovered.or(tip.as_deref()) {
        Some(tip) => commits_since(chain, repo, tip, &head).await?,
        None => None,
    };
    checkout_git::ensure_clean_on_branch(repo, branch, Some(&head)).await?;
    Ok(commits)
}

/// What the user committed on the spec branch, now at `head`, after the card's
/// last commit `tip`. Refused (409 `HEAD_MOVED`) when the branch no longer has
/// that one, as after a reset: there is nothing to go on from.
async fn commits_since(
    chain: &Chain,
    repo: &FsPath,
    tip: &str,
    head: &str,
) -> Result<Option<PrTip>, AppError> {
    if head == tip {
        return Ok(None);
    }
    ensure_has_commit(repo, tip, head).await?;
    Ok(Some(tip_at(chain, repo, head).await))
}

/// The spec branch, at `head`, must still have the card's last commit `tip`.
pub(crate) async fn ensure_has_commit(repo: &FsPath, tip: &str, head: &str) -> Result<(), AppError> {
    if checkout_git::is_ancestor(repo, tip, head).await? {
        return Ok(());
    }
    let tip = checkout_git::short_sha(tip);
    Err(head_moved(format!(
        "The spec branch no longer has the card's last commit ({tip}). Put the branch back at {tip}, then try again."
    )))
}

/// The refusal of a spec branch that is not where the card needs it.
pub(crate) fn head_moved(message: String) -> AppError {
    AppError::Precondition { code: checkout_git::HEAD_MOVED, message, files: vec![] }
}

/// What the PR card records when the spec branch is at `sha`: the commit, its
/// changes, and where they start, which is later than before once the base
/// branch is merged.
pub(crate) async fn tip_at(chain: &Chain, repo: &FsPath, sha: &str) -> PrTip {
    let base_commit = new_base(chain, repo, sha).await;
    let from = base_commit.as_deref().or(chain.spec.base_commit.as_deref()).unwrap_or(sha);
    let changes_data = changes_between(repo, from, sha).await;
    PrTip { commit_sha: sha.to_string(), changes_data, base_commit }
}

/// Where the spec's changes start when its branch is at `sha` ([`merged_base`]);
/// `None` keeps the base commit it has.
async fn new_base(chain: &Chain, repo: &FsPath, sha: &str) -> Option<String> {
    let base = chain.spec.base_branch.as_deref()?;
    merged_base(repo, base, chain.spec.base_commit.as_deref(), sha).await.unwrap_or_else(|e| {
        warn!(commit = sha, error = %e, "Could not tell what was merged; the base commit stays");
        None
    })
}

/// The last commit of `origin`'s `base` that `sha` has: where the changes that
/// are only the spec's start. `None` when it would not be after `old_base`, as
/// when `base` was rewritten: the changes would include others.
async fn merged_base(
    repo: &FsPath,
    base: &str,
    old_base: Option<&str>,
    sha: &str,
) -> Result<Option<String>, AppError> {
    let Some(theirs) = checkout_git::remote_tip(repo, base).await? else { return Ok(None) };
    let Some(merged) = checkout_git::merge_base(repo, sha, &theirs).await? else { return Ok(None) };
    let goes_on = match old_base {
        Some(old) => checkout_git::is_ancestor(repo, old, &merged).await?,
        None => true,
    };
    Ok(goes_on.then_some(merged))
}

/// Says on the log of a PR card, or of a task that runs from them, that the
/// user's commits up to `sha` are taken in now.
pub(crate) async fn log_recorded_commits(state: &AppState, task_id: &str, sha: &str) {
    info!(task_id, commit = sha, "Recorded the user's commits on the spec branch");
    let message = format!("Recorded your commits up to {}.", checkout_git::short_sha(sha));
    state.sse_emitter.emit_log(task_id, "info", &message, None).await;
}

/// The PR card's tip (`pr_tip`), refused while another spec holds the checkout
/// (409 `CHAIN_RUNNING`): the first check before any action on the card that
/// uses it.
pub(crate) async fn free_pr_tip(state: &AppState, chain: &Chain) -> Result<Option<String>, AppError> {
    let (repository_id, spec_id) = (chain.spec.repository_id.clone(), chain.spec.id.clone());
    state
        .db
        .call(move |conn| {
            spec_chain_service::ensure_no_other_chain_running(conn, &repository_id, &spec_id)?;
            spec_chain_service::pr_tip(conn, &spec_id)
        })
        .await
}

/// When the PR card awaits review and the checkout is at the commit of its last
/// change request, which was never recorded (the server stopped, or the
/// database write failed, right after the commit), that commit. Only reads.
/// Without it the checkout would never be at the card's tip again.
///
/// It comes before [`ensure_pr_checkout`], and refuses like its first check
/// while another spec holds the checkout.
async fn unrecorded_pr_commit(
    state: &AppState,
    chain: &Chain,
    card_id: &str,
) -> Result<Option<PrTip>, AppError> {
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

    let changes_data = changes_between(repo, base, &sha).await;
    Ok(Some(PrTip { commit_sha: sha, changes_data, base_commit: None }))
}

/// Records the card's [`unrecorded_pr_commit`], with the spec branch's changes,
/// and clears the error the restart left. Returns the commit, if there was one.
pub(crate) async fn recover_pr_commit(
    state: &AppState,
    chain: &Chain,
    card_id: &str,
) -> Result<Option<String>, AppError> {
    let Some(PrTip { commit_sha: sha, changes_data, .. }) = unrecorded_pr_commit(state, chain, card_id).await? else {
        return Ok(None);
    };
    let (id, commit) = (card_id.to_string(), sha.clone());
    let recorded = state
        .db
        .call(move |conn| spec_chain_service::record_recovered_pr_changes(conn, &id, &commit, &changes_data))
        .await?;
    if !recorded {
        // The card left review meanwhile; claiming it says why it can't run.
        return Ok(None);
    }
    commit_recovered(state, &chain.spec.id, card_id, &sha, TaskStatus::AwaitingReview).await;
    Ok(Some(sha))
}

/// A change request on the spec PR card: the user's chat `request` while the
/// card awaits review. Once the card is claimed ([`claim_card`], which refuses,
/// changing nothing) with the request as its `run_note`, the user's message joins
/// the card's chat and the review-changes run starts in the checkout. A run that
/// can't start returns the card to review with the reason (`record_pr_changes`),
/// and the request still succeeds: the card shows why.
pub(crate) async fn request_pr_changes(state: &AppState, card: &Task, request: &str) -> Result<(), AppError> {
    let (state, card, request) = (state.clone(), card.clone(), request.to_string());
    tasks::detached("Starting the change request", async move {
        let (chain, running) = claim_card(&state, &card, Some(&request)).await?;
        state.sse_emitter.store_event(&running.id, tasks::user_chat_event(&request)).await;
        match launch_pr_changes(&state, &chain, &running, &request).await {
            Ok(()) => info!(spec_id = %chain.spec.id, task_id = %running.id, "Review-changes run started"),
            Err(reason) => record_changes_not_started(&state, &chain.spec.id, &running.id, &reason).await,
        }
        Ok(())
    })
    .await
}

/// Run checks again on the spec PR card awaiting review: once the card is claimed
/// ([`claim_card`]), without its old checks, the verification runs on the spec
/// branch as it is now, and its end returns the card to review with new ones. A
/// run that can't start does so at once, with blocked checks that say why, and
/// the request still succeeds.
pub(crate) async fn run_checks_again(state: &AppState, card: &Task) -> Result<(), AppError> {
    let (state, card) = (state.clone(), card.clone());
    tasks::detached("Starting the checks", async move {
        let (chain, running) = claim_card(&state, &card, None).await?;
        start_checks(&state, &chain, &running).await;
        Ok(())
    })
    .await
}

/// Max bytes of unified diff included verbatim in the adversarial review prompt.
const MAX_REVIEW_DIFF_BYTES: usize = 80_000;

/// Runs a read-only (`plan_only: true`) adversarial code review on a `spec_pr`
/// card awaiting review. Optionally overrides the reviewer's `agent_type`,
/// `agent_model`, and `agent_effort` for cross-model auditing.
pub(crate) async fn run_adversarial_review(
    state: &AppState,
    card: &Task,
    override_agent: Option<String>,
    override_model: Option<String>,
    override_effort: Option<String>,
) -> Result<Task, AppError> {
    let (state, card) = (state.clone(), card.clone());
    tasks::detached("Starting the adversarial review", async move {
        let spec_id = card
            .spec_id
            .clone()
            .ok_or_else(|| AppError::Conflict("The PR card has no spec.".to_string()))?;
        let chain = load_chain(&state, &spec_id).await?;
        let recovered = unrecorded_pr_commit(&state, &chain, &card.id).await?;
        let recovered_sha = recovered.as_ref().map(|tip| tip.commit_sha.clone());
        let users = ensure_pr_checkout(&state, &chain, recovered_sha.as_deref()).await?;
        let users_sha = users.as_ref().map(|tip| tip.commit_sha.clone());

        let (repo, branch) = chain.workspace().map_err(AppError::Validation)?;
        let tip_sha = checkout_git::resolve_base(repo, branch).await?;
        let base_sha = users
            .as_ref()
            .and_then(|t| t.base_commit.as_deref())
            .or(chain.spec.base_commit.as_deref())
            .or(card.base_commit.as_deref())
            .ok_or_else(|| AppError::Conflict("The spec has no base commit to diff against.".to_string()))?
            .to_string();

        // Validate reviewer CLI (must support read-only enforcement, same as spec stages).
        let requested_agent = override_agent
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(chain.spec.agent_type.as_deref());
        let agent_type = spec_agent_type(requested_agent)?;
        let requested_model = if override_agent.is_some() {
            override_model.as_deref()
        } else {
            override_model.as_deref().or(chain.spec.agent_model.as_deref())
        };
        let requested_effort = if override_agent.is_some() {
            override_effort.as_deref()
        } else {
            override_effort.as_deref().or(chain.spec.agent_effort.as_deref())
        };
        let (model, effort) = agent_validation::resolve_agent_config_for_run(
            &state,
            &card.id,
            &agent_type,
            requested_model,
            requested_effort,
        )
        .await?;

        let running_review = AdversarialReview {
            status: "running".to_string(),
            summary: String::new(),
            findings: vec![],
            agent_type: Some(agent_type.as_str().to_string()),
            agent_model: model.clone(),
            commit_sha: Some(tip_sha.clone()),
            error: None,
            reviewed_at: None,
        };

        let (agents, spec_clone, id, review_clone) = (
            state.agent_service.clone(),
            spec_id.clone(),
            card.id.clone(),
            running_review.clone(),
        );
        let running = state
            .db
            .call(move |conn| {
                let commits = users.or(recovered);
                let running = spec_chain_service::begin_pr_review(conn, &id, &review_clone, commits.as_ref())?;
                agents.clear_stop_request(&spec_clone);
                Ok(running)
            })
            .await?;

        if let Some(sha) = &users_sha {
            log_recorded_commits(&state, &running.id, sha).await;
        }
        match recovered_sha {
            Some(sha) => commit_recovered(&state, &spec_id, &running.id, &sha, TaskStatus::Coding).await,
            None => task_changed(&state, &spec_id, &running.id, "coding").await,
        }

        let launch_res = launch_adversarial_review(
            &state,
            &chain,
            &running,
            &base_sha,
            &tip_sha,
            agent_type,
            model,
            effort,
        )
        .await;
        if let Err(reason) = launch_res {
            record_review_not_started(&state, &spec_id, &running.id, running_review, &reason).await;
        }
        Ok(running)
    })
    .await
}

#[allow(clippy::too_many_arguments)]
async fn launch_adversarial_review(
    state: &AppState,
    chain: &Chain,
    card: &Task,
    base_sha: &str,
    tip_sha: &str,
    agent_type: crate::agent::AgentType,
    model: Option<String>,
    effort: Option<String>,
) -> Result<(), String> {
    let (repo, _) = chain.workspace()?;
    let spec_doc = chain
        .spec
        .current_spec()
        .ok_or_else(|| "The spec has no text to review against.".to_string())?;
    let spec_id = chain.spec.id.clone();
    let tasks = state
        .db
        .call(move |conn| task_service::list_spec_tasks(conn, &spec_id))
        .await
        .map_err(|e| reason_text(&e))?;
    let done = done_tasks(&tasks, i64::MAX);
    let changed_files = checkout_git::changed_files(repo, base_sha, tip_sha)
        .await
        .map_err(|e| reason_text(&e))?;
    let (diff, diff_truncated) = checkout_git::unified_diff(repo, base_sha, tip_sha, MAX_REVIEW_DIFF_BYTES)
        .await
        .map_err(|e| reason_text(&e))?;
    let prompt = build_adversarial_review_prompt(&AdversarialReviewPromptInput {
        brief: chain.spec.brief.as_deref().unwrap_or_default(),
        spec_doc,
        done: &done,
        changed_files: &changed_files,
        diff: &diff,
        diff_truncated,
    });
    let options = RunnerOptions::CLI(CLIRunnerOptions {
        entity_id: card.id.clone(),
        agent_type,
        prompt,
        model,
        effort,
        cwd: repo.to_path_buf(),
        env: HashMap::new(),
        plan_only: true,
        read_dirs: vec![],
    });
    start_run(state, &chain.spec.id, &card.id, options).await
}

async fn record_review_not_started(
    state: &AppState,
    spec_id: &str,
    card_id: &str,
    mut review: AdversarialReview,
    reason: &str,
) {
    warn!(spec_id, task_id = card_id, reason, "Adversarial review run could not start");
    review.status = "failed".to_string();
    review.error = Some(reason.to_string());
    review.reviewed_at = Some(chrono::Utc::now().to_rfc3339());
    let id = card_id.to_string();
    match state
        .db
        .call(move |conn| spec_chain_service::record_adversarial_review(conn, &id, &review))
        .await
    {
        Ok(()) => {
            state.sse_emitter.emit_log(card_id, "warn", reason, None).await;
            task_changed(state, spec_id, card_id, "awaiting_review").await;
        }
        Err(e) => error!(spec_id, task_id = card_id, error = %e, "Could not record the adversarial review that did not start"),
    }
}

/// Claims the PR card awaiting review for a run of its agent, on the user's
/// `request` or, without one, on its checks. After [`ensure_pr_checkout`] (which
/// refuses, changing nothing), the card is `coding` and the spec holds the
/// checkout (`begin_pr_changes`, `begin_pr_checks`, which re-check the card and
/// the lock atomically), with no request to stop it. Returns the chain and the
/// card. Its run must then start, or be recorded as not started, even if the
/// user's request is dropped: nothing else would settle the card until a restart.
///
/// When the server stopped before recording the previous request's commit
/// ([`unrecorded_pr_commit`]), this run goes on from that commit, which is
/// recorded as the card runs again. A refused one does not record it, so
/// Create PR still stops to have it reviewed. The user's own commits on the
/// branch are recorded in the same way.
async fn claim_card(state: &AppState, card: &Task, request: Option<&str>) -> Result<(Chain, Task), AppError> {
    let spec_id = card
        .spec_id
        .clone()
        .ok_or_else(|| AppError::Conflict("The PR card has no spec.".to_string()))?;
    let chain = load_chain(state, &spec_id).await?;
    let recovered = unrecorded_pr_commit(state, &chain, &card.id).await?;
    let recovered_sha = recovered.as_ref().map(|tip| tip.commit_sha.clone());
    let users = ensure_pr_checkout(state, &chain, recovered_sha.as_deref()).await?;
    let users_sha = users.as_ref().map(|tip| tip.commit_sha.clone());

    let (agents, spec, id) = (state.agent_service.clone(), spec_id.clone(), card.id.clone());
    let note = request.map(str::to_string);
    let running = state
        .db
        .call(move |conn| {
            let commits = users.or(recovered);
            let running = match note {
                Some(note) => spec_chain_service::begin_pr_changes(conn, &id, &note, commits.as_ref())?,
                None => spec_chain_service::begin_pr_checks(conn, &id, commits.as_ref())?,
            };
            agents.clear_stop_request(&spec);
            Ok(running)
        })
        .await?;
    if let Some(sha) = &users_sha {
        log_recorded_commits(state, &running.id, sha).await;
    }
    match recovered_sha {
        Some(sha) => commit_recovered(state, &spec_id, &running.id, &sha, TaskStatus::Coding).await,
        None => task_changed(state, &spec_id, &running.id, "coding").await,
    }
    Ok((chain, running))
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
    start_run(state, &chain.spec.id, &card.id, options).await
}

/// A review-changes run that could not start: the card returns to review with
/// `reason` and the spec is released. No `error` event, as in
/// [`record_blocked_checks`].
async fn record_changes_not_started(state: &AppState, spec_id: &str, card_id: &str, reason: &str) {
    warn!(spec_id, task_id = card_id, reason, "Review-changes run could not start");
    let (id, error) = (card_id.to_string(), reason.to_string());
    match state
        .db
        .call(move |conn| spec_chain_service::record_pr_changes(conn, &id, Err(error)))
        .await
    {
        Ok(()) => {
            state.sse_emitter.emit_log(card_id, "warn", reason, None).await;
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

/// Starts the agent of a chain run (a spec task or the PR card), and stops it at
/// once when the user asked to stop the chain before there was an agent to stop
/// ([`request_stop`]): its end then records the stop. Returns why it could not
/// start.
async fn start_run(state: &AppState, spec_id: &str, task_id: &str, options: RunnerOptions) -> Result<(), String> {
    state
        .agent_service
        .start_agent(AgentEntityContext::Task { task_id: task_id.to_string() }, options)
        .await
        .map_err(|e| format!("Could not start the agent: {}", reason_text(&e)))?;
    if state.agent_service.stop_requested(spec_id) {
        info!(spec_id, task_id, "Agent stopped as it started: the user stopped the chain");
        // An error means that it already ended.
        let _ = state.agent_service.cancel_agent(task_id).await;
    }
    Ok(())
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

/// A status written on a chain's task or PR card: `status` on its log stream,
/// and `data-change` for it and its spec.
pub(crate) async fn task_changed(state: &AppState, spec_id: &str, task_id: &str, status: &str) {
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
pub(crate) fn reason_text(e: &AppError) -> String {
    match e {
        AppError::Precondition { message, files, .. } if !files.is_empty() => {
            format!("{message} Files: {}.", list_files(files))
        }
        AppError::Precondition { message, .. }
        | AppError::Validation(message)
        | AppError::Conflict(message)
        | AppError::NotFound(message) => message.clone(),
        AppError::Internal(inner) => inner.to_string(),
        other => other.to_string(),
    }
}

/// `a, b and 3 more`: at most [`MAX_LISTED_FILES`] names.
pub(crate) fn list_files(files: &[String]) -> String {
    let mut listed = files.iter().take(MAX_LISTED_FILES).cloned().collect::<Vec<_>>().join(", ");
    if files.len() > MAX_LISTED_FILES {
        listed.push_str(&format!(" and {} more", files.len() - MAX_LISTED_FILES));
    }
    listed
}

/// A git failure with its reason alone (409), for a request whose answer the
/// user reads as it is.
pub(crate) fn readable(e: AppError) -> AppError {
    match e {
        AppError::Internal(_) => AppError::Conflict(reason_text(&e)),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::checkout_git::test_support::TestRepo;
    use crate::services::checkout_merge;

    /// `main` with a commit, and a spec branch from it with one of its own.
    /// Returns both tips, the base's first.
    fn branched() -> (TestRepo, String, String) {
        let repo = TestRepo::new();
        let base = repo.git(&["rev-parse", "HEAD"]);
        repo.git(&["switch", "-q", "-c", "spec/a"]);
        repo.write("spec.txt", "spec\n");
        let spec = repo.commit("Spec");
        (repo, base, spec)
    }

    #[tokio::test]
    async fn the_base_moves_only_forward() {
        let (repo, old_base, spec) = branched();
        let origin_main = |sha: &str| {
            repo.git(&["update-ref", "refs/remotes/origin/main", sha]);
        };
        let merged = |sha: String| {
            let (repo, old_base) = (repo.path().to_path_buf(), old_base.clone());
            async move { merged_base(&repo, "main", Some(&old_base), &sha).await.unwrap() }
        };
        // Nothing to compare with.
        assert_eq!(merged(spec.clone()).await, None);

        // Main's new commit is not in the branch, then it is.
        repo.git(&["switch", "-q", "main"]);
        repo.write("main.txt", "main\n");
        let theirs = repo.commit("Theirs");
        origin_main(&theirs);
        assert_eq!(merged(spec.clone()).await, Some(old_base.clone()));
        repo.git(&["switch", "-q", "spec/a"]);
        checkout_merge::start_merge(repo.path(), &theirs).await.unwrap();
        let merge = repo.commit("Merge");
        assert_eq!(merged(merge.clone()).await, Some(theirs.clone()));

        // Main was rewritten, to a commit the branch does not have: what they
        // have in common is before the spec's base.
        let old_base = theirs;
        origin_main(&spec);
        assert_eq!(merged_base(repo.path(), "main", Some(&old_base), &merge).await.unwrap(), None);
    }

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
