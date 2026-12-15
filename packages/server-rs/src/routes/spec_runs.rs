//! Generate and validate runs of a spec, and the listener that starts a
//! validation on its own once a generate run has finished (and moves a spec's
//! implement chain on once one of its task runs has finished).
//!
//! Both runs follow the refine run's pattern: cheap checks, then the slow
//! lookups ([`prepare_spec_run`]), then an atomic `begin_*` claim in
//! `spec_service` that re-checks and marks the spec `generating`, then the
//! read-only agent ([`start_spec_agent`]).

use tokio::sync::mpsc::UnboundedReceiver;
use tokio::task::JoinSet;
use tracing::{debug, info, warn};

use crate::agent::sdd_prompts::{
    build_generate_prompt, build_validate_prompt, Adjustment, GeneratePromptInput,
    ValidatePromptInput, Workspace,
};
use crate::agent::AgentEntityContext;
use crate::error::AppError;
use crate::models::spec::Spec;
use crate::routes::spec_chain;
use crate::routes::specs::{prepare_spec_run, spec_runner_options, start_spec_agent, SpecRunSetup};
use crate::services::spec_worktree::{self, PlanDir};
use crate::services::spec_service;
use crate::AppState;

/// Starts a generate run: the first one after the brief was confirmed, a
/// retry, or a re-run that applies the user's `adjustment` (stored in the
/// spec's `generate_messages` before the agent starts).
pub(crate) async fn start_generate(
    state: &AppState,
    spec_id: &str,
    adjustment: Option<String>,
) -> Result<Spec, AppError> {
    let spec = load_spec(state, spec_id).await?;
    // Cheap refusals before the slow lookups; `begin_generate_run` checks again.
    spec_service::ensure_can_start_generate(&spec)?;
    ensure_no_tracked_agent(state, spec_id).await?;
    let setup = prepare_spec_run(state, &spec).await?;
    launch_generate(state, spec_id, setup, adjustment).await
}

/// Claims a generate run for a spec whose `setup` is resolved, and starts its
/// agent. Returns the spec as claimed (`generating`).
pub(crate) async fn launch_generate(
    state: &AppState,
    spec_id: &str,
    setup: SpecRunSetup,
    adjustment: Option<String>,
) -> Result<Spec, AppError> {
    let id = spec_id.to_string();
    let started = state
        .db
        .call(move |conn| spec_service::begin_generate_run(conn, &id, adjustment.as_deref()))
        .await?;
    let prompt = generate_prompt(&started.spec, setup.repo_context.as_deref(), setup.workspace());
    let run = spec_runner_options(spec_id, setup, prompt, vec![]);
    start_spec_agent(state, spec_id, started.previous_status, run).await?;
    Ok(started.spec)
}

/// Starts a validate run over the current spec (the user's edit included)
/// and tasks. Returns the spec as claimed (`generating`).
pub(crate) async fn start_validate(state: &AppState, spec_id: &str) -> Result<Spec, AppError> {
    let spec = load_spec(state, spec_id).await?;
    // Cheap refusals before the slow lookups; `begin_validate_run` checks again.
    spec_service::ensure_can_start_validate(&spec)?;
    ensure_no_tracked_agent(state, spec_id).await?;
    let setup = prepare_spec_run(state, &spec).await?;

    let id = spec_id.to_string();
    let started = state
        .db
        .call(move |conn| spec_service::begin_validate_run(conn, &id))
        .await?;
    let prompt = validate_prompt(&started.spec, setup.repo_context.as_deref(), setup.workspace());
    let run = spec_runner_options(spec_id, setup, prompt, vec![]);
    start_spec_agent(state, spec_id, started.previous_status, run).await?;
    Ok(started.spec)
}

/// Listens for ended agent runs. Runs until every sender is gone.
///
/// Every ended run arrives here (success, failure, cancel), after its outcome
/// was stored, so the stored state decides:
/// - a spec run: a validation starts after a generate run left a spec that
///   needs one (see `spec_service::needs_auto_validate`); a failed or
///   cancelled generate, or a finished validate, needs nothing. If the spec was
///   deleted or sent meanwhile, its planning directory can go now;
/// - a task run: a spec task's chain moves on or stops (see
///   [`spec_chain::chain_run_finished`]); other tasks need nothing.
///
/// A spec run is dealt with on its own, so that preparing its directory holds up
/// no other spec: whatever else starts a run of the spec meanwhile, only one
/// claims it (`spec_service::begin_validate_run`). When the listener is stopped,
/// so are these.
pub async fn handle_finished_runs(state: AppState, mut rx: UnboundedReceiver<AgentEntityContext>) {
    let mut spec_runs = JoinSet::new();
    while let Some(ctx) = rx.recv().await {
        while spec_runs.try_join_next().is_some() {}
        match ctx {
            AgentEntityContext::Spec { spec_id } => {
                let state = state.clone();
                spec_runs.spawn(async move {
                    auto_validate(&state, &spec_id).await;
                    discard_plan_dir(&state, &spec_id);
                });
            }
            AgentEntityContext::Task { task_id } => spec_chain::chain_run_finished(&state, &task_id).await,
        }
    }
    while spec_runs.join_next().await.is_some() {}
}

/// Starts a validation if the spec needs one. Never fails: a refusal is
/// logged, and reported on the spec's log stream unless another run simply
/// started first.
async fn auto_validate(state: &AppState, spec_id: &str) {
    let spec = match load_spec(state, spec_id).await {
        Ok(spec) => spec,
        Err(AppError::NotFound(_)) => {
            debug!(spec_id, "Spec deleted before its run ended; nothing to validate");
            return;
        }
        Err(e) => {
            warn!(spec_id, error = %e, "Could not read the spec after its run ended");
            return;
        }
    };
    if !spec_service::needs_auto_validate(&spec) {
        return;
    }

    match start_validate(state, spec_id).await {
        Ok(_) => info!(spec_id, "Validation started after generate"),
        // Another run claimed the spec first (the user clicked Validate or
        // sent a change): that run is the one to watch.
        Err(AppError::Conflict(reason)) => {
            debug!(spec_id, reason = %reason, "Auto-validate skipped: another run started first");
        }
        Err(e) => {
            warn!(spec_id, error = %e, "Could not start validation after generate");
            state
                .sse_emitter
                .emit_error(spec_id, &format!("Could not start checking for gaps: {e}"))
                .await;
        }
    }
}

/// Removes, in the background, the directory the spec was planned in, if it is
/// no longer planned: deleted, or sent to code. Call it after that is stored.
///
/// Never while an agent of the spec is tracked: its end calls this again (see
/// [`handle_finished_runs`]). What can't be removed is left for the next
/// startup ([`sweep_plan_dirs`]).
pub(crate) fn discard_plan_dir(state: &AppState, spec_id: &str) {
    let (state, spec_id) = (state.clone(), spec_id.to_string());
    tokio::spawn(async move { remove_unless_planned(&state, &spec_id).await });
}

/// Removes the planning directories of the specs that are no longer planned,
/// which a server that was stopped, or a directory in use, left behind.
pub(crate) async fn sweep_plan_dirs(state: AppState) {
    for spec_id in spec_worktree::spec_ids(&state.config.spec_worktrees_dir) {
        remove_unless_planned(&state, &spec_id).await;
    }
}

async fn remove_unless_planned(state: &AppState, spec_id: &str) {
    // Not a spec's: not ours to delete.
    let Ok(dir) = PlanDir::lock(&state.config.spec_worktrees_dir, spec_id).await else { return };
    if state.agent_service.is_running(spec_id).await {
        return;
    }
    match load_spec(state, spec_id).await {
        Ok(spec) if spec_service::is_planned(&spec.stage) => {}
        Ok(_) | Err(AppError::NotFound(_)) => dir.remove().await,
        Err(e) => warn!(spec_id, error = %e, "Could not read the spec of a planning directory"),
    }
}

async fn load_spec(state: &AppState, spec_id: &str) -> Result<Spec, AppError> {
    let id = spec_id.to_string();
    state
        .db
        .call(move |conn| spec_service::get_spec_by_id(conn, &id))
        .await
}

/// Refuses a run while an earlier agent of the spec is still tracked (it may
/// have stored its result already): `start_agent` would refuse it only after
/// the status flip.
pub(crate) async fn ensure_no_tracked_agent(state: &AppState, spec_id: &str) -> Result<(), AppError> {
    if state.agent_service.is_running(spec_id).await {
        return Err(AppError::Conflict(spec_service::AGENT_STILL_RUNNING.to_string()));
    }
    Ok(())
}

/// The prompt for a generate run of `spec` as claimed. It reworks the
/// previous version only when the user's adjustment is pending (the last
/// generate message is theirs); otherwise it generates from the brief.
fn generate_prompt(spec: &Spec, repo_context: Option<&str>, workspace: Workspace) -> String {
    let adjustment = spec_service::has_pending_adjustment(spec).then(|| Adjustment {
        previous_spec: spec.current_spec(),
        previous_tasks: &spec.generated_tasks,
        gaps: spec.validation.as_ref().map_or(&[][..], |v| v.gaps.as_slice()),
        messages: &spec.generate_messages,
    });
    build_generate_prompt(&GeneratePromptInput {
        brief: spec.brief.as_deref().unwrap_or_default(),
        repo_context,
        workspace,
        adjustment,
    })
}

/// The prompt for a validate run of `spec`: the brief, the current spec (the
/// user's edit included) and the tasks.
fn validate_prompt(spec: &Spec, repo_context: Option<&str>, workspace: Workspace) -> String {
    build_validate_prompt(&ValidatePromptInput {
        brief: spec.brief.as_deref().unwrap_or_default(),
        spec: spec.current_spec().unwrap_or_default(),
        tasks: &spec.generated_tasks,
        repo_context,
        workspace,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::sdd::{
        GapArtifact, GapKind, GeneratedTask, RefineMessage, RefineRole, SpecStage, Validation,
        ValidationGap,
    };
    use crate::models::spec::SpecStatus;

    const REPO: Workspace = Workspace { path: "C:/repo", temporary: false };

    fn message(role: RefineRole, content: &str) -> RefineMessage {
        RefineMessage { role, content: content.into(), at: "t".into() }
    }

    /// A spec after one generate run and one validation, with the user's edit.
    fn generated_spec() -> Spec {
        Spec {
            id: "spec-1".into(),
            repository_id: "repo-1".into(),
            title: "Email alerts".into(),
            user_input: "Email alerts".into(),
            draft_spec: Some("AGENT DRAFT".into()),
            final_spec: Some("USER EDIT".into()),
            agent_type: None,
            agent_model: None,
            agent_effort: None,
            status: SpecStatus::Generating,
            task_id: None,
            created_at: String::new(),
            updated_at: String::new(),
            approved_at: None,
            stage: SpecStage::Generate,
            brief: Some("CONFIRMED BRIEF".into()),
            brief_state: None,
            brief_confirmed_at: Some("t".into()),
            refine_messages: Vec::new(),
            generated_tasks: vec![GeneratedTask {
                id: "T001".into(),
                title: "PREVIOUS TASK".into(),
                description: String::new(),
                user_story: None,
                touches: vec!["package.json".into()],
            }],
            generate_messages: vec![message(RefineRole::Agent, "AGENT NOTE")],
            validation: Some(Validation {
                iteration: 1,
                coverage: 50,
                gaps: vec![ValidationGap {
                    id: "V001".into(),
                    kind: GapKind::Missing,
                    artifact: GapArtifact::Tasks,
                    description: "GAP TEXT".into(),
                }],
                covered: vec![],
                created_at: "t".into(),
                stale: false,
            }),
            validation_override: None,
            branch_name: None,
            base_branch: None,
            base_commit: None,
            pr_task_id: None,
        }
    }

    #[test]
    fn generate_prompt_without_a_pending_adjustment_starts_from_the_brief() {
        // The last message is the agent's: a retry, not a requested change.
        let prompt = generate_prompt(&generated_spec(), Some("## Repository: demo"), REPO);

        for needle in ["CONFIRMED BRIEF", "## Repository: demo", "`C:/repo`"] {
            assert!(prompt.contains(needle), "missing {needle}");
        }
        for absent in ["USER EDIT", "PREVIOUS TASK", "GAP TEXT", "AGENT NOTE", "## Requested changes"] {
            assert!(!prompt.contains(absent), "unexpected {absent}");
        }
    }

    #[test]
    fn generate_prompt_with_a_pending_adjustment_reworks_the_previous_version() {
        let mut spec = generated_spec();
        spec.generate_messages.push(message(RefineRole::User, "ADD THE TOGGLE"));

        let prompt = generate_prompt(&spec, None, REPO);

        for needle in [
            "CONFIRMED BRIEF",
            "USER EDIT",
            "PREVIOUS TASK",
            "GAP TEXT",
            "AGENT NOTE",
            "ADD THE TOGGLE",
            "## Requested changes",
        ] {
            assert!(prompt.contains(needle), "missing {needle}");
        }
        // The user's edit is the previous spec, not the agent's draft.
        assert!(!prompt.contains("AGENT DRAFT"));
    }

    #[test]
    fn validate_prompt_checks_the_current_spec_and_tasks_against_the_brief() {
        let prompt = validate_prompt(&generated_spec(), Some("## Repository: demo"), REPO);

        for needle in ["CONFIRMED BRIEF", "USER EDIT", "PREVIOUS TASK", "## Repository: demo"] {
            assert!(prompt.contains(needle), "missing {needle}");
        }
        assert!(!prompt.contains("AGENT DRAFT"));
        // Validation never sees the last validation's gaps.
        assert!(!prompt.contains("GAP TEXT"));
    }
}
