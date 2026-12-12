use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::RwLock;
use tokio::time::Instant;
use tracing::{error, info, warn};

use crate::agent::sdd_output::{
    parse_generate_result, parse_refine_result, parse_task_verdict, parse_validate_result, verdict_failure_message,
    GenerateResult, RefineResult, TaskVerdict, ValidateResult, VerdictResult, VerdictTests,
};
use crate::agent::{AgentEntityContext, APIAgentRunner, APIRunnerOptions, CLIAgentRunner, CLIRunnerOptions};
use crate::db::Database;
use crate::error::AppError;
use crate::models::sdd::SpecStage;
use crate::models::task::{SpecPrVerification, Task, TaskKind, TaskStatus};
use crate::models::spec::{Spec, SpecStatus};
use crate::services::git_service::GitService;
use crate::services::task_service::AgentOutcome;
use crate::services::{checkout_git, repo_service, spec_chain_service, spec_service, task_service};
use crate::utils::{DataEventEmitter, SSEEmitter};

/// Default timeout duration (10 minutes).
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Warning threshold before timeout (5 minutes before).
#[allow(dead_code)]
const WARNING_THRESHOLD: Duration = Duration::from_secs(5 * 60);

/// Extension duration (5 minutes).
const EXTENSION_DURATION: Duration = Duration::from_secs(5 * 60);

/// Maximum number of log entries per task to prevent memory leaks.
const MAX_LOGS_PER_TASK: usize = 1000;

/// A log entry recorded during agent execution.
#[derive(Debug, Clone, serde::Serialize)]
pub struct AgentLogEntry {
    pub timestamp: String,
    pub level: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
}

/// Tracking metadata for a running agent.
///
/// The actual `CLIAgentRunner` is owned by the spawned Tokio task. This struct
/// stores only the lightweight metadata needed for management operations
/// (timeout, cancel, feedback). Communication with the runner happens via
/// a `CancellationToken` and an `mpsc` feedback channel.
#[allow(dead_code)]
struct AgentTracking {
    task_id: String,
    started_at: Instant,
    timeout_at: Instant,
    warning_sent: bool,
    /// Cancellation token shared with the runner.
    cancel_token: tokio_util::sync::CancellationToken,
    /// Feedback sender shared with the runner.
    feedback_tx: tokio::sync::mpsc::Sender<String>,
}

/// Internal enum for the spawned task to own the runner.
enum RunnerKind {
    CLI(CLIAgentRunner),
    API(APIAgentRunner),
}

/// Options for starting an agent — either CLI or API.
pub enum RunnerOptions {
    CLI(CLIRunnerOptions),
    API(APIRunnerOptions),
}

/// Test-only record of one agent start the service captured instead of
/// running (see [`AgentService::capture_starts_for_test`]).
#[cfg(test)]
#[derive(Debug, Clone)]
pub(crate) struct CapturedStart {
    pub(crate) entity_id: String,
    /// `task` or `spec`.
    pub(crate) entity_type: String,
    pub(crate) agent_type: crate::agent::AgentType,
    pub(crate) model: Option<String>,
    pub(crate) effort: Option<String>,
    pub(crate) cwd: PathBuf,
    pub(crate) prompt: String,
    /// `None` for an API runner, which has no plan-only mode.
    pub(crate) plan_only: Option<bool>,
}

#[cfg(test)]
impl CapturedStart {
    fn new(entity_context: &AgentEntityContext, options: &RunnerOptions) -> Self {
        let entity_id = entity_context.entity_id().to_string();
        let entity_type = entity_context.entity_type().to_string();
        match options {
            RunnerOptions::CLI(o) => Self {
                entity_id,
                entity_type,
                agent_type: o.agent_type.clone(),
                model: o.model.clone(),
                effort: o.effort.clone(),
                cwd: o.cwd.clone(),
                prompt: o.prompt.clone(),
                plan_only: Some(o.plan_only),
            },
            RunnerOptions::API(o) => Self {
                entity_id,
                entity_type,
                agent_type: o.agent_type.clone(),
                model: o.model.clone(),
                effort: o.effort.clone(),
                cwd: o.cwd.clone(),
                prompt: o.prompt.clone(),
                plan_only: None,
            },
        }
    }
}

/// Service for managing agent execution.
///
/// Handles starting, stopping, monitoring, and sending feedback to agent runners.
/// Each running agent is tracked by task ID.
pub struct AgentService {
    active_agents: Arc<RwLock<HashMap<String, AgentTracking>>>,
    agent_logs: Arc<RwLock<HashMap<String, Vec<AgentLogEntry>>>>,
    sse_emitter: Arc<SSEEmitter>,
    data_emitter: Arc<DataEventEmitter>,
    db: Option<Database>,
    /// Told about every run that ended, once it is no longer active.
    run_finished: Option<tokio::sync::mpsc::UnboundedSender<AgentEntityContext>>,
    /// Test-only: `Some` once [`Self::capture_starts_for_test`] was called;
    /// every start is then recorded here instead of run.
    #[cfg(test)]
    captured_starts: std::sync::Mutex<Option<Vec<CapturedStart>>>,
}

impl AgentService {
    /// Creates a new agent service.
    pub fn new(sse_emitter: Arc<SSEEmitter>, data_emitter: Arc<DataEventEmitter>) -> Self {
        Self {
            active_agents: Arc::new(RwLock::new(HashMap::new())),
            agent_logs: Arc::new(RwLock::new(HashMap::new())),
            sse_emitter,
            data_emitter,
            db: None,
            run_finished: None,
            #[cfg(test)]
            captured_starts: std::sync::Mutex::new(None),
        }
    }

    /// Sets the channel that is sent the context of every run that ended.
    /// Call it before the service is shared.
    pub fn set_run_finished_sender(&mut self, tx: tokio::sync::mpsc::UnboundedSender<AgentEntityContext>) {
        self.run_finished = Some(tx);
    }

    /// Sets the database reference for task status updates on agent completion.
    pub fn set_db(&mut self, db: Database) {
        self.db = Some(db);
    }

    /// Starts an agent for the given task.
    ///
    /// Spawns the agent as a background Tokio task and returns immediately.
    /// Supports both CLI runners (claude-code, codex, etc.) and API runners (MiniMax).
    /// The result of the agent run is communicated via SSE events.
    pub async fn start_agent(
        &self,
        entity_context: AgentEntityContext,
        options: RunnerOptions,
    ) -> Result<(), AppError> {
        let entity_id = entity_context.entity_id().to_string();

        // Check if agent is already running
        {
            let agents = self.active_agents.read().await;
            if agents.contains_key(&entity_id) {
                return Err(AppError::Conflict(format!(
                    "Agent is already running for {} {}",
                    entity_context.entity_type(),
                    entity_id
                )));
            }
        }

        #[cfg(test)]
        {
            if self.capture_start(&entity_context, &options) {
                self.track_for_test(&entity_id).await;
                return Ok(());
            }
        }

        // Initialize logs
        {
            let mut logs = self.agent_logs.write().await;
            logs.entry(entity_id.clone()).or_default();
        }

        // Extract workspace path and create the appropriate runner
        let (workspace_path, cancel_token, feedback_tx, runner_kind) = match options {
            RunnerOptions::CLI(cli_opts) => {
                self.log(
                    &entity_id,
                    "info",
                    &format!("Starting CLI agent: {}", cli_opts.agent_type),
                    None,
                )
                .await;
                let workspace_path = cli_opts.cwd.clone();
                let runner = CLIAgentRunner::new(cli_opts);
                let cancel_token = runner.cancel_token();
                let feedback_tx = runner.feedback_sender();
                (workspace_path, cancel_token, feedback_tx, RunnerKind::CLI(runner))
            }
            RunnerOptions::API(api_opts) => {
                self.log(
                    &entity_id,
                    "info",
                    &format!("Starting API agent: {}", api_opts.agent_type),
                    None,
                )
                .await;
                let workspace_path = api_opts.cwd.clone();
                let runner = APIAgentRunner::new(api_opts);
                let cancel_token = runner.cancel_token();
                let feedback_tx = runner.feedback_sender();
                (workspace_path, cancel_token, feedback_tx, RunnerKind::API(runner))
            }
        };

        let now = Instant::now();
        let timeout_at = now + DEFAULT_TIMEOUT;

        // Store tracking metadata
        {
            let mut agents = self.active_agents.write().await;
            agents.insert(
                entity_id.clone(),
                AgentTracking {
                    task_id: entity_id.clone(),
                    started_at: now,
                    timeout_at,
                    warning_sent: false,
                    cancel_token: cancel_token.clone(),
                    feedback_tx,
                },
            );
        }

        // Spawn the agent execution as a background task
        let sse = Arc::clone(&self.sse_emitter);
        let data_emitter = Arc::clone(&self.data_emitter);
        let active_agents = Arc::clone(&self.active_agents);
        let _agent_logs = Arc::clone(&self.agent_logs);
        let db = self.db.clone();
        let run_finished = self.run_finished.clone();
        let entity_id_bg = entity_id.clone();
        let entity_context_bg = entity_context.clone();

        tokio::spawn(async move {
            let result = match runner_kind {
                RunnerKind::CLI(mut runner) => runner.run(&sse).await,
                RunnerKind::API(mut runner) => runner.run(&sse).await,
            };
            // Only `cancel_agent` fires the token: the user canceled the run.
            let canceled = cancel_token.is_cancelled();

            match &entity_context_bg {
                AgentEntityContext::Task { task_id } => {
                    handle_task_completion(&result, task_id, canceled, &workspace_path, &sse, &data_emitter, &db).await;
                }
                AgentEntityContext::Spec { spec_id } => {
                    handle_spec_completion(&result, spec_id, &sse, &db).await;
                }
            }

            data_emitter.emit_change(
                entity_context_bg.entity_type(),
                "updated",
                Some(&entity_id_bg),
            );

            // Remove from active agents
            {
                let mut agents = active_agents.write().await;
                agents.remove(&entity_id_bg);
            }

            // After the removal, so a listener that starts the next run does
            // not hit "Agent is already running".
            notify_run_finished(&run_finished, entity_context_bg);
        });

        info!(
            entity_id = %entity_id,
            entity_type = entity_context.entity_type(),
            timeout_at = ?timeout_at,
            "Agent started successfully"
        );

        Ok(())
    }

    /// Test-only: tracks an agent for `entity_id` without running anything, as
    /// if an earlier run were still going, so `is_running` is true and
    /// `start_agent` refuses a second run.
    #[cfg(test)]
    pub(crate) async fn track_for_test(&self, entity_id: &str) {
        let (feedback_tx, _) = tokio::sync::mpsc::channel(1);
        let now = Instant::now();
        self.active_agents.write().await.insert(
            entity_id.to_string(),
            AgentTracking {
                task_id: entity_id.to_string(),
                started_at: now,
                timeout_at: now + DEFAULT_TIMEOUT,
                warning_sent: false,
                cancel_token: tokio_util::sync::CancellationToken::new(),
                feedback_tx,
            },
        );
    }

    /// Test-only: whether a cancel was requested for the agent tracked for
    /// `entity_id` (its cancel token fired).
    #[cfg(test)]
    pub(crate) async fn cancel_requested_for_test(&self, entity_id: &str) -> bool {
        self.active_agents
            .read()
            .await
            .get(entity_id)
            .is_some_and(|agent| agent.cancel_token.is_cancelled())
    }

    /// Test-only: forgets the agent tracked for `entity_id`, as a run's end
    /// does, without any completion handling.
    #[cfg(test)]
    pub(crate) async fn untrack_for_test(&self, entity_id: &str) {
        self.active_agents.write().await.remove(entity_id);
    }

    /// Test-only: from now on `start_agent` spawns nothing. After its usual
    /// "already running" check it records the start (see
    /// [`Self::captured_starts`]) and tracks the entity as running, like
    /// [`Self::track_for_test`]. No run ends, so no completion handler and no
    /// run-finished notification follow.
    #[cfg(test)]
    pub(crate) fn capture_starts_for_test(&self) {
        let mut captured = self.captured_starts.lock().expect("captured starts lock");
        captured.get_or_insert_with(Vec::new);
    }

    /// Test-only: every start captured since [`Self::capture_starts_for_test`],
    /// oldest first.
    #[cfg(test)]
    pub(crate) fn captured_starts(&self) -> Vec<CapturedStart> {
        let captured = self.captured_starts.lock().expect("captured starts lock");
        captured.clone().unwrap_or_default()
    }

    /// Test-only: records the start when capturing; `false` otherwise.
    #[cfg(test)]
    fn capture_start(&self, entity_context: &AgentEntityContext, options: &RunnerOptions) -> bool {
        let mut captured = self.captured_starts.lock().expect("captured starts lock");
        match captured.as_mut() {
            Some(starts) => {
                starts.push(CapturedStart::new(entity_context, options));
                true
            }
            None => false,
        }
    }

    /// Records a log entry for a task.
    async fn log(
        &self,
        task_id: &str,
        level: &str,
        message: &str,
        data: Option<serde_json::Value>,
    ) {
        let entry = AgentLogEntry {
            timestamp: chrono::Utc::now().to_rfc3339(),
            level: level.to_string(),
            message: message.to_string(),
            data: data.clone(),
        };

        {
            let mut logs = self.agent_logs.write().await;
            let task_logs = logs.entry(task_id.to_string()).or_default();
            if task_logs.len() < MAX_LOGS_PER_TASK {
                task_logs.push(entry);
            }
        }

        self.sse_emitter
            .emit_log(task_id, level, message, data)
            .await;
    }

    /// Sends feedback to a running agent.
    pub async fn send_feedback(&self, task_id: &str, message: &str) -> Result<(), AppError> {
        let agents = self.active_agents.read().await;
        if let Some(agent) = agents.get(task_id) {
            let tx = agent.feedback_tx.clone();
            if let Err(e) = tx.send(message.to_string()).await {
                warn!(task_id, error = %e, "Failed to send feedback");
            } else {
                info!(task_id, "Feedback sent to agent");
            }
            Ok(())
        } else {
            Err(AppError::NotFound(format!(
                "No active agent for task {task_id}"
            )))
        }
    }

    /// Cancels a running agent.
    pub async fn cancel_agent(&self, task_id: &str) -> Result<(), AppError> {
        let agents = self.active_agents.read().await;
        if let Some(agent) = agents.get(task_id) {
            agent.cancel_token.cancel();
            info!(task_id, "Agent cancellation requested");
            Ok(())
        } else {
            Err(AppError::NotFound(format!(
                "No active agent for task {task_id}"
            )))
        }
    }

    /// Returns whether an agent is running for the given task.
    pub async fn is_running(&self, task_id: &str) -> bool {
        let agents = self.active_agents.read().await;
        agents.contains_key(task_id)
    }

    /// Returns the number of currently active agents.
    pub async fn get_active_count(&self) -> usize {
        let agents = self.active_agents.read().await;
        agents.len()
    }

    /// Returns the logs for a task.
    pub async fn get_logs(&self, task_id: &str) -> Vec<AgentLogEntry> {
        let logs = self.agent_logs.read().await;
        logs.get(task_id).cloned().unwrap_or_default()
    }

    /// Extends the timeout for a running agent.
    ///
    /// Returns the new timeout instant.
    pub async fn extend_timeout(&self, task_id: &str) -> Result<Instant, AppError> {
        let mut agents = self.active_agents.write().await;
        if let Some(agent) = agents.get_mut(task_id) {
            agent.timeout_at = Instant::now() + EXTENSION_DURATION;
            agent.warning_sent = false;
            info!(task_id, "Timeout extended");
            Ok(agent.timeout_at)
        } else {
            Err(AppError::NotFound(format!(
                "No active agent for task {task_id}"
            )))
        }
    }
}

/// Handles completion of a task agent run. `canceled`: the user canceled the
/// run (`cancel_agent` fired its cancel token before it ended).
///
/// Runs of a spec's implement chain (`spec_task` and `spec_pr` rows) finish in
/// the repository's checkout: see [`handle_chain_completion`]. A standard
/// task (or a deleted one) takes [`handle_standard_completion`], unchanged
/// (its cancel route writes `canceled` itself). A task that can't be read
/// takes neither: nothing is recorded (see [`load_chain_run`]).
async fn handle_task_completion(
    result: &Result<crate::agent::AgentRunResult, AppError>,
    task_id: &str,
    canceled: bool,
    workspace_path: &Path,
    sse: &Arc<SSEEmitter>,
    data_emitter: &DataEventEmitter,
    db: &Option<Database>,
) {
    if let Some(db) = db {
        match load_chain_run(db, task_id).await {
            FinishedRun::Chain(run) => {
                handle_chain_completion(result, run, canceled, sse, data_emitter, db).await;
                return;
            }
            // Logged: nothing is written, and the run-finished listener fails
            // a chain task left `coding` without an agent.
            FinishedRun::Unreadable => return,
            FinishedRun::Standard => {}
        }
    }
    handle_standard_completion(result, task_id, workspace_path, sse, db).await;
}

/// Handles completion of a standard task's agent run.
///
/// The final status is written with a guarded UPDATE that never overwrites a
/// `canceled` task. When the user canceled (or deleted) the task first, the
/// run's outcome is dropped: no DB write, no SSE events, no failure log.
async fn handle_standard_completion(
    result: &Result<crate::agent::AgentRunResult, AppError>,
    task_id: &str,
    workspace_path: &std::path::Path,
    sse: &Arc<SSEEmitter>,
    db: &Option<Database>,
) {
    match result {
        Ok(res) if res.success => {
            info!(task_id = %task_id, "Agent completed successfully");

            let task = if let Some(ref db) = db {
                let tid = task_id.to_string();
                db.call(move |conn| task_service::get_task_by_id(conn, &tid))
                    .await
                    .ok()
            } else {
                None
            };
            // Already canceled: skip the change extraction (and its progress
            // logs) for a run whose outcome would be discarded anyway. The
            // guarded write below still settles a cancel that lands later.
            if task.as_ref().is_some_and(|t| t.status == TaskStatus::Canceled) {
                info!(task_id = %task_id, "Task was canceled, ignoring agent completion");
                return;
            }

            sse.emit_log(task_id, "info", "Agent completed successfully", None).await;

            sse.emit_log(task_id, "info", "Extracting changes from workspace...", None).await;
            let base_commit = task.and_then(|t| t.base_commit);
            let changes_data = extract_changes_data(workspace_path, base_commit.as_deref()).await;
            if changes_data.is_some() {
                sse.emit_log(task_id, "info", "Changes data extracted successfully", None).await;
            } else {
                sse.emit_log(task_id, "warn", "No changes detected in workspace", None).await;
            }

            let outcome = AgentOutcome {
                status: TaskStatus::AwaitingReview,
                error: None,
                changes_data,
                pr_url: res.pr_url.clone(),
            };
            if !record_task_outcome(db, task_id, outcome).await {
                return;
            }

            sse.emit_status(task_id, "awaiting_review").await;
            sse.emit_awaiting_review(task_id, "Agent completed. Review changes before creating PR.").await;
        }
        Ok(res) => {
            let err = res.error.as_deref().unwrap_or("Unknown error");

            let outcome = AgentOutcome {
                status: TaskStatus::Failed,
                error: Some(err.to_string()),
                changes_data: res.changes_data.clone(),
                pr_url: None,
            };
            if !record_task_outcome(db, task_id, outcome).await {
                return;
            }
            // Logged after the write so a user cancel (which ends the run
            // with "Agent was cancelled") logs only the info line above.
            warn!(task_id = %task_id, error = err, "Agent failed");

            sse.emit_error(task_id, err).await;
            sse.emit_status(task_id, "failed").await;
        }
        Err(e) => {
            let outcome = AgentOutcome {
                status: TaskStatus::Failed,
                error: Some(e.to_string()),
                changes_data: None,
                pr_url: None,
            };
            if !record_task_outcome(db, task_id, outcome).await {
                return;
            }
            error!(task_id = %task_id, error = %e, "Agent error");

            sse.emit_error(task_id, &e.to_string()).await;
            sse.emit_status(task_id, "failed").await;
        }
    }
}

// ---------------------------------------------------------------------------
// Implement chain runs: spec tasks and the spec PR card
// ---------------------------------------------------------------------------

/// Why a chain run fails when its repository has no checkout on this machine.
const NO_CHECKOUT: &str = "The repository has no local checkout";

/// Added to a verification's notes when the spec branch changed under it.
const BRANCH_MOVED_NOTE: &str = "The branch moved during the checks.";

/// `changes_data` with no files, for when git cannot compute the diff.
const NO_CHANGES: &str = r#"{"files":[],"diff":""}"#;

/// A finished run of a spec's implement chain.
struct ChainRun {
    /// The `spec_task` or `spec_pr` row, as it was when the run ended.
    task: Task,
    /// Where the run worked, or why that can't be known (the run then fails
    /// with this reason).
    context: Result<ChainContext, String>,
}

/// The spec branch and checkout a chain run worked in.
struct ChainContext {
    /// The checkout (the repository's local path).
    repo: PathBuf,
    /// The spec branch.
    branch: String,
    /// The spec's base commit: the PR card's diffs start there.
    spec_base: String,
    /// PR card runs only: the commit the spec branch was at when the run began
    /// (`spec_chain_service::pr_tip`: the last task's commit for the
    /// verification, the card's last review-changes commit after one).
    card_tip: Option<String>,
}

/// Which completion a finished task run takes.
enum FinishedRun {
    /// A standard task, or one deleted meanwhile: the standard path, whose
    /// guarded write then changes nothing.
    Standard,
    /// A run of a spec's implement chain.
    Chain(ChainRun),
    /// The task could not be read, so its kind is unknown: nothing may be
    /// written (the standard path would put the checkout's working-tree diff
    /// and `awaiting_review` on a chain row).
    Unreadable,
}

/// The completion `task_id`'s run takes: only a task read as `standard` (or
/// not found) takes the standard path. Any other read error is logged and
/// nothing is written.
async fn load_chain_run(db: &Database, task_id: &str) -> FinishedRun {
    let id = task_id.to_string();
    let loaded = db
        .call(move |conn| {
            let task = task_service::get_task_by_id(conn, &id)?;
            if task.kind == TaskKind::Standard {
                return Ok(None);
            }
            let context = chain_context(conn, &task);
            Ok(Some(ChainRun { task, context }))
        })
        .await;
    match loaded {
        Ok(Some(run)) => FinishedRun::Chain(run),
        Ok(None) | Err(AppError::NotFound(_)) => FinishedRun::Standard,
        Err(e) => {
            error!(task_id = %task_id, error = %e, "Could not read the task after its agent run; its outcome is not recorded");
            FinishedRun::Unreadable
        }
    }
}

/// Reads the spec branch and checkout of a chain task.
fn chain_context(conn: &rusqlite::Connection, task: &Task) -> Result<ChainContext, String> {
    let spec_id = task.spec_id.as_deref().ok_or("The task has no spec.")?;
    let spec = spec_service::get_spec_by_id(conn, spec_id).map_err(|e| e.to_string())?;
    let branch = spec.branch_name.clone().ok_or("The spec has no branch.")?;
    let spec_base = spec.base_commit.clone().ok_or("The spec has no base commit.")?;
    let repository = match task.repository_id.as_deref() {
        Some(id) => repo_service::get_repository_by_id(conn, id).map_err(|e| e.to_string())?,
        None => None,
    };
    let repo = repository
        .as_ref()
        .and_then(repo_service::get_repo_local_path)
        .ok_or(NO_CHECKOUT)?;
    let card_tip = if task.kind == TaskKind::SpecPr {
        // The same commit the card's run was started from: the card's commit
        // changes only once this run's outcome is recorded.
        spec_chain_service::pr_tip(conn, spec_id).map_err(|e| e.to_string())?
    } else {
        None
    };
    Ok(ChainContext {
        repo,
        branch,
        spec_base,
        card_tip,
    })
}

/// Finishes a chain run:
/// - a spec task is committed on success, else marked `failed`;
/// - the PR card's first run (`verification` NULL) stores the checks' result;
/// - a later PR card run (a change request) is committed on success, and the
///   card returns to review either way.
///
/// A run the user `canceled` is never committed, whatever it reported: a spec
/// task becomes `canceled` (its listener then stops the chain), the
/// verification is recorded as blocked and a change request returns to review,
/// both with [`spec_chain_service::RUN_CANCELED`]. Its changes stay in the
/// checkout.
///
/// Nothing happens for a task that is no longer `coding` (e.g. canceled):
/// nothing is committed and its changes stay in the checkout. Every recorded
/// outcome emits `status` (and `error` when it sets the task's error) on the
/// task's stream, and `data-change` for the spec; `start_agent` emits the
/// task's own `data-change` after this returns. The chain driver, told by the
/// run-finished listener, decides what runs next.
async fn handle_chain_completion(
    result: &Result<crate::agent::AgentRunResult, AppError>,
    run: ChainRun,
    canceled: bool,
    sse: &Arc<SSEEmitter>,
    data_emitter: &DataEventEmitter,
    db: &Database,
) {
    let task = &run.task;
    if task.status != TaskStatus::Coding {
        info!(task_id = %task.id, status = %task.status, "Chain task is no longer running, ignoring agent completion");
        return;
    }
    let recorded = match task.kind {
        TaskKind::SpecTask if canceled => cancel_spec_task(&run, sse, db).await,
        TaskKind::SpecTask => finish_spec_task(result, &run, sse, db).await,
        TaskKind::SpecPr if task.verification.is_none() => {
            finish_verification(result, &run, canceled, sse, db).await
        }
        TaskKind::SpecPr => finish_pr_changes(result, &run, canceled, sse, db).await,
        // `load_chain_run` sends standard tasks to the standard path.
        TaskKind::Standard => false,
    };
    if recorded {
        if let Some(spec_id) = task.spec_id.as_deref() {
            data_emitter.emit_change("spec", "updated", Some(spec_id));
        }
    }
}

/// A committed spec task run.
pub(crate) struct TaskCommit {
    pub(crate) sha: String,
    pub(crate) changes_data: String,
    pub(crate) extra_files: Vec<String>,
}

/// Records a spec task run as `done` (committed) or `failed`. Returns whether
/// the task changed; it doesn't when it left `coding` meanwhile.
async fn finish_spec_task(
    result: &Result<crate::agent::AgentRunResult, AppError>,
    run: &ChainRun,
    sse: &Arc<SSEEmitter>,
    db: &Database,
) -> bool {
    let task_id = run.task.id.as_str();
    match commit_spec_task(result, run, sse).await {
        Ok(commit) => {
            let id = task_id.to_string();
            let sha = commit.sha.clone();
            let written = db
                .call(move |conn| {
                    spec_chain_service::record_task_committed(conn, &id, &commit.sha, &commit.changes_data, &commit.extra_files)
                })
                .await;
            match written {
                Ok(true) => {
                    sse.emit_status(task_id, "done").await;
                    true
                }
                Ok(false) => {
                    warn!(task_id = %task_id, commit = %sha, "Task left coding while its run was committed; the commit stays on the spec branch");
                    false
                }
                Err(e) => {
                    error!(task_id = %task_id, commit = %sha, error = %e, "Failed to record the task's commit");
                    false
                }
            }
        }
        Err(reason) => {
            let (id, error) = (task_id.to_string(), reason.clone());
            match db
                .call(move |conn| spec_chain_service::record_task_failed(conn, &id, &error))
                .await
            {
                Ok(true) => {
                    warn!(task_id = %task_id, error = %reason, "Spec task failed");
                    sse.emit_error(task_id, &reason).await;
                    sse.emit_status(task_id, "failed").await;
                    true
                }
                Ok(false) => {
                    info!(task_id = %task_id, "Task was no longer running, ignoring agent completion");
                    false
                }
                Err(e) => {
                    error!(task_id = %task_id, error = %e, "Failed to update task status to failed");
                    false
                }
            }
        }
    }
}

/// Records a spec task run the user canceled as `canceled`, uncommitted.
/// Returns whether the task changed; it doesn't when it left `coding` meanwhile.
async fn cancel_spec_task(run: &ChainRun, sse: &Arc<SSEEmitter>, db: &Database) -> bool {
    let task_id = run.task.id.as_str();
    let id = task_id.to_string();
    match db
        .call(move |conn| spec_chain_service::record_task_canceled(conn, &id))
        .await
    {
        Ok(true) => {
            info!(task_id = %task_id, "Spec task canceled by the user; nothing is committed");
            sse.emit_error(task_id, spec_chain_service::RUN_CANCELED).await;
            sse.emit_status(task_id, "canceled").await;
            true
        }
        Ok(false) => {
            info!(task_id = %task_id, "Task was no longer running, ignoring agent completion");
            false
        }
        Err(e) => {
            error!(task_id = %task_id, error = %e, "Failed to record the canceled spec task");
            false
        }
    }
}

/// Commits a successful spec task run as `T00N · <title>`, after checking
/// that the checkout is still on the spec branch at the commit the run
/// started from. Otherwise returns why the task fails; nothing is committed.
async fn commit_spec_task(
    result: &Result<crate::agent::AgentRunResult, AppError>,
    run: &ChainRun,
    sse: &Arc<SSEEmitter>,
) -> Result<TaskCommit, String> {
    successful_verdict(result)?;
    let ctx = run.context.as_ref().map_err(Clone::clone)?;
    let from = run.task.base_commit.as_deref().ok_or("The task has no base commit.")?;
    let message = task_commit_message(run.task.spec_order, &run.task.title);
    let sha = commit_on_branch(ctx, Some(from), &message, &run.task.id, sse).await?;
    Ok(task_commit(&ctx.repo, &run.task, from, sha).await)
}

/// What is recorded of `task`'s commit `sha`, made on `from`: its changes and
/// the files outside the task's touches. The commit is made, so a git error
/// here only loses detail.
pub(crate) async fn task_commit(repo: &Path, task: &Task, from: &str, sha: String) -> TaskCommit {
    let changes_data = changes_between(repo, from, &sha).await;
    let extra_files = match checkout_git::changed_files(repo, from, &sha).await {
        Ok(changed) => spec_chain_service::extra_files(&changed, &task.touches),
        Err(e) => {
            warn!(task_id = %task.id, error = %e, "Could not list the files the commit changed");
            Vec::new()
        }
    };
    TaskCommit {
        sha,
        changes_data,
        extra_files,
    }
}

/// Records the PR card's verification run and returns the card to review.
/// The checks never commit; a run that failed, gave no usable report or was
/// `canceled` is recorded as `blocked`. Returns whether the card changed.
async fn finish_verification(
    result: &Result<crate::agent::AgentRunResult, AppError>,
    run: &ChainRun,
    canceled: bool,
    sse: &Arc<SSEEmitter>,
    db: &Database,
) -> bool {
    let task_id = run.task.id.as_str();
    let verdict = if canceled {
        Err(spec_chain_service::RUN_CANCELED.to_string())
    } else {
        run_verdict(result)
    };
    let (verification, changes_data) = checks_result(verdict, run).await;
    let id = task_id.to_string();
    match db
        .call(move |conn| spec_chain_service::record_verification(conn, &id, &verification, &changes_data))
        .await
    {
        Ok(()) => {
            sse.emit_status(task_id, "awaiting_review").await;
            true
        }
        Err(e) => {
            log_dropped_pr_outcome(task_id, &e);
            false
        }
    }
}

/// What the verification found (its `verdict`, or why there is none), and the
/// spec branch's changes since its base.
async fn checks_result(
    verdict: Result<TaskVerdict, String>,
    run: &ChainRun,
) -> (SpecPrVerification, String) {
    let ctx = match &run.context {
        Ok(ctx) => ctx,
        Err(reason) => return (blocked_checks(reason.clone()), NO_CHANGES.to_string()),
    };
    let mut verification = match verdict {
        Ok(v) => SpecPrVerification {
            result: verdict_result_name(v.result).to_string(),
            tests: verdict_tests_name(v.tests).to_string(),
            notes: v.notes,
            dirty_files: vec![],
        },
        Err(reason) => blocked_checks(reason),
    };

    match checkout_git::dirty_files(&ctx.repo).await {
        Ok(files) => verification.dirty_files = files,
        Err(e) => append_note(&mut verification.notes, &error_text(&e)),
    }
    match checkout_git::ensure_on_branch(&ctx.repo, &ctx.branch, ctx.card_tip.as_deref()).await {
        Ok(()) => {}
        Err(AppError::Precondition { .. }) => append_note(&mut verification.notes, BRANCH_MOVED_NOTE),
        Err(e) => append_note(&mut verification.notes, &error_text(&e)),
    }

    // The spec branch's own tip (`refs/heads/<branch>`), even when the
    // checkout is now on another branch.
    let tip = match checkout_git::resolve_base(&ctx.repo, &ctx.branch).await {
        Ok(tip) => Some(tip),
        Err(e) => {
            warn!(task_id = %run.task.id, error = %e, "Could not resolve the spec branch");
            ctx.card_tip.clone()
        }
    };
    let changes_data = match tip {
        Some(tip) => changes_between(&ctx.repo, &ctx.spec_base, &tip).await,
        None => NO_CHANGES.to_string(),
    };
    (verification, changes_data)
}

/// Records a change request's run on the PR card: committed as `Review
/// changes: …` on success, else the reason in `error` (a `canceled` run is
/// never committed). The card returns to review either way. Returns whether
/// the card changed.
async fn finish_pr_changes(
    result: &Result<crate::agent::AgentRunResult, AppError>,
    run: &ChainRun,
    canceled: bool,
    sse: &Arc<SSEEmitter>,
    db: &Database,
) -> bool {
    let task_id = run.task.id.as_str();
    let outcome = if canceled {
        Err(spec_chain_service::RUN_CANCELED.to_string())
    } else {
        commit_pr_changes(result, run, sse).await
    };
    let failure = outcome.as_ref().err().cloned();
    let id = task_id.to_string();
    match db
        .call(move |conn| spec_chain_service::record_pr_changes(conn, &id, outcome))
        .await
    {
        Ok(()) => {
            if let Some(reason) = failure {
                warn!(task_id = %task_id, error = %reason, "Change request run failed");
                sse.emit_error(task_id, &reason).await;
            }
            sse.emit_status(task_id, "awaiting_review").await;
            true
        }
        Err(e) => {
            log_dropped_pr_outcome(task_id, &e);
            false
        }
    }
}

/// Commits a successful change request run, once the checkout is checked to
/// be on the spec branch at the commit the run started from (the card's tip).
/// Returns the commit and the spec branch's changes since its base, or why
/// the run failed.
async fn commit_pr_changes(
    result: &Result<crate::agent::AgentRunResult, AppError>,
    run: &ChainRun,
    sse: &Arc<SSEEmitter>,
) -> Result<(String, String), String> {
    successful_verdict(result)?;
    let ctx = run.context.as_ref().map_err(Clone::clone)?;
    let message = changes_commit_message(run.task.run_note.as_deref());
    let sha = commit_on_branch(ctx, ctx.card_tip.as_deref(), &message, &run.task.id, sse).await?;
    let changes_data = changes_between(&ctx.repo, &ctx.spec_base, &sha).await;
    Ok((sha, changes_data))
}

/// Why a run is not committed when the commit it must build on is unknown.
/// [`chain_context`] always finds one (at least the spec's base commit).
const NO_EXPECTED_HEAD: &str = "The commit the run started from is unknown. Nothing was committed.";

/// Commits everything in the checkout as `message`, once it is checked to be
/// on the spec branch at `expected_head` (without one nothing is committed).
/// Returns the commit, or the precondition or git error as the reason the run
/// fails.
async fn commit_on_branch(
    ctx: &ChainContext,
    expected_head: Option<&str>,
    message: &str,
    task_id: &str,
    sse: &Arc<SSEEmitter>,
) -> Result<String, String> {
    let expected_head = expected_head.ok_or(NO_EXPECTED_HEAD)?;
    checkout_git::ensure_on_branch(&ctx.repo, &ctx.branch, Some(expected_head))
        .await
        .map_err(|e| error_text(&e))?;
    let sha = checkout_git::commit_all(&ctx.repo, &ctx.branch, expected_head, message)
        .await
        .map_err(|e| error_text(&e))?;
    let short = sha.get(..7).unwrap_or(&sha);
    sse.emit_log(task_id, "info", &format!("Committed {short}: {message}"), None).await;
    Ok(sha)
}

/// The `TASK_RESULT` verdict a run reported, or why there is none: the
/// runner's error or an unusable report.
fn run_verdict(result: &Result<crate::agent::AgentRunResult, AppError>) -> Result<TaskVerdict, String> {
    match result {
        Err(e) => Err(e.to_string()),
        Ok(res) if !res.success => Err(res.error.clone().unwrap_or_else(|| "Unknown error".to_string())),
        Ok(res) => parse_task_verdict(final_output(res).unwrap_or_default())
            .map_err(|e| format!("The agent's report was missing or invalid: {e}")),
    }
}

/// [`run_verdict`], where a `blocked` verdict or failing tests also fail the run.
fn successful_verdict(result: &Result<crate::agent::AgentRunResult, AppError>) -> Result<TaskVerdict, String> {
    let verdict = run_verdict(result)?;
    if verdict.is_success() {
        Ok(verdict)
    } else {
        Err(verdict_failure_message(&verdict))
    }
}

fn verdict_result_name(result: VerdictResult) -> &'static str {
    match result {
        VerdictResult::Done => "done",
        VerdictResult::Blocked => "blocked",
    }
}

fn verdict_tests_name(tests: VerdictTests) -> &'static str {
    match tests {
        VerdictTests::Pass => "pass",
        VerdictTests::Fail => "fail",
        VerdictTests::NotApplicable => "n/a",
    }
}

/// Checks that could not run or report: `{blocked, n/a, <reason>}`.
fn blocked_checks(reason: String) -> SpecPrVerification {
    SpecPrVerification {
        result: "blocked".to_string(),
        tests: "n/a".to_string(),
        notes: reason,
        dirty_files: vec![],
    }
}

fn append_note(notes: &mut String, note: &str) {
    *notes = if notes.trim().is_empty() {
        note.to_string()
    } else {
        format!("{} {note}", notes.trim_end())
    };
}

/// The `changes_data` between two commits, or no changes when git can't
/// compute it.
pub(crate) async fn changes_between(repo: &Path, from: &str, to: &str) -> String {
    checkout_git::changes_data(repo, from, to).await.unwrap_or_else(|e| {
        warn!(from, to, error = %e, "Could not compute the changes between two commits");
        NO_CHANGES.to_string()
    })
}

/// An error's text as the user reads it: a git failure without the
/// "Internal error:" prefix.
fn error_text(e: &AppError) -> String {
    match e {
        AppError::Internal(inner) => inner.to_string(),
        other => other.to_string(),
    }
}

/// A spec task's commit message: `T001 · <title>`, numbered by the task's
/// place in the chain.
pub(crate) fn task_commit_message(spec_order: Option<i64>, title: &str) -> String {
    format!("T{:03} · {}", spec_order.unwrap_or_default(), title.trim())
}

/// A change request's commit message: `Review changes: <first line of the
/// request, trimmed, at most 72 characters>`.
pub(crate) fn changes_commit_message(request: Option<&str>) -> String {
    let first_line = request.unwrap_or_default().trim().lines().next().unwrap_or_default();
    let summary: String = first_line.trim().chars().take(72).collect();
    let summary = summary.trim_end();
    if summary.is_empty() {
        "Review changes".to_string()
    } else {
        format!("Review changes: {summary}")
    }
}

/// A PR card outcome that was not recorded. A `Conflict` means the card is no
/// longer running (e.g. it was closed meanwhile): its outcome is dropped.
fn log_dropped_pr_outcome(task_id: &str, e: &AppError) {
    match e {
        AppError::Conflict(_) => {
            info!(task_id = %task_id, reason = %e, "PR card is no longer running, ignoring agent completion");
        }
        other => error!(task_id = %task_id, error = %other, "Failed to record the PR card's run"),
    }
}

/// Writes the final status of a task run. Returns `false` when the user
/// canceled the task first (or deleted it): the status stays as the user
/// left it and the caller must not emit completion events, which would
/// otherwise follow the `canceled` status with a spurious error + `failed`.
///
/// With no database, or if the write fails, returns `true` so the events
/// are still emitted, as before.
async fn record_task_outcome(db: &Option<Database>, task_id: &str, outcome: AgentOutcome) -> bool {
    let Some(db) = db else { return true };
    let status_name = outcome.status.as_str();
    let tid = task_id.to_string();
    match db
        .call(move |conn| task_service::record_agent_outcome(conn, &tid, &outcome))
        .await
    {
        Ok(true) => true,
        Ok(false) => {
            info!(task_id = %task_id, "Task was canceled, ignoring agent completion");
            false
        }
        Err(e) => {
            error!(task_id = %task_id, error = %e, "Failed to update task status to {status_name}");
            true
        }
    }
}

/// Handles completion of a spec agent run.
///
/// A successful run is parsed and stored according to the stage of the spec:
/// `refine` (one Q&A turn), `generate` (spec and tasks) or `validate` (a
/// validation pass). See [`handle_spec_success`]. Failed runs mark the spec
/// `failed`.
async fn handle_spec_completion(
    result: &Result<crate::agent::AgentRunResult, AppError>,
    spec_id: &str,
    sse: &Arc<SSEEmitter>,
    db: &Option<Database>,
) {
    match result {
        Ok(res) if res.success => {
            info!(spec_id = %spec_id, "Spec agent completed successfully");
            handle_spec_success(res, spec_id, sse, db).await;
        }
        Ok(res) => {
            let err = res.error.as_deref().unwrap_or("Unknown error");

            if !record_spec_outcome(db, spec_id, SpecStatus::Failed, None, Some(err.to_string())).await {
                return;
            }
            // Logged after the write so a user cancel (which ends the run
            // with "Agent was cancelled") logs only the info line.
            warn!(spec_id = %spec_id, error = err, "Spec agent failed");

            sse.emit_error(spec_id, err).await;
            sse.emit_status(spec_id, "failed").await;
        }
        Err(e) => {
            if !record_spec_outcome(db, spec_id, SpecStatus::Failed, None, Some(e.to_string())).await {
                return;
            }
            error!(spec_id = %spec_id, error = %e, "Spec agent error");

            sse.emit_error(spec_id, &e.to_string()).await;
            sse.emit_status(spec_id, "failed").await;
        }
    }
}

/// Tells the run-finished listener, if any, that a run ended. A closed
/// channel is ignored: nobody is listening.
fn notify_run_finished(
    tx: &Option<tokio::sync::mpsc::UnboundedSender<AgentEntityContext>>,
    ctx: AgentEntityContext,
) {
    if let Some(tx) = tx {
        let _ = tx.send(ctx);
    }
}

/// The stage of a spec, or `None` when there is no database or the spec
/// cannot be read (e.g. it was deleted mid-run). With `None`,
/// [`parse_stage_output`] fails the run; for a deleted spec the status update
/// then finds no row, so nothing is emitted.
async fn spec_stage(db: &Option<Database>, spec_id: &str) -> Option<SpecStage> {
    let db = db.as_ref()?;
    let id = spec_id.to_string();
    match db.call(move |conn| spec_service::get_spec_by_id(conn, &id)).await {
        Ok(spec) => Some(spec.stage),
        Err(e) => {
            warn!(spec_id = %spec_id, error = %e, "Could not read the spec after its agent run");
            None
        }
    }
}

/// What a successful refine run returned, or why its output is unusable.
fn refine_outcome(output: Option<&str>) -> Result<RefineResult, String> {
    output
        .ok_or_else(|| "missing REFINE_STATE block".to_string())
        .and_then(parse_refine_result)
}

/// The text a run's blocks are parsed from: the agent's whole final text, or
/// the summary when the runner gave none (the summary can be cut to the last
/// lines, which may drop the block's markers).
fn final_output(res: &crate::agent::AgentRunResult) -> Option<&str> {
    res.final_text.as_deref().or(res.summary.as_deref())
}

/// A successful run's parsed output, by stage.
enum StageResult {
    Refine(RefineResult),
    Generate(GenerateResult),
    Validate(ValidateResult),
}

/// Parses a successful run's output for the stage the spec is in. The error
/// is the text of the error event.
fn parse_stage_output(stage: Option<SpecStage>, output: Option<&str>) -> Result<StageResult, String> {
    let invalid = |what: &str, reason: String| format!("{what} output was invalid: {reason}");
    match stage {
        Some(SpecStage::Refine) => refine_outcome(output)
            .map(StageResult::Refine)
            .map_err(|r| invalid("Refine", r)),
        Some(SpecStage::Generate) => output
            .ok_or_else(|| "missing GENERATED_SPEC block".to_string())
            .and_then(parse_generate_result)
            .map(StageResult::Generate)
            .map_err(|r| invalid("Generate", r)),
        Some(SpecStage::Validate) => output
            .ok_or_else(|| "missing VALIDATION block".to_string())
            .and_then(parse_validate_result)
            .map(StageResult::Validate)
            .map_err(|r| invalid("Validate", r)),
        Some(other) => Err(format!("Spec run finished in stage {other}, which runs no agent")),
        None => Err("Could not read the spec after its agent run".to_string()),
    }
}

/// Finishes a successful run: stores the parsed result and sets `ready`, or
/// marks the run `failed` with a readable reason when the output is unusable
/// or cannot be saved, so the user can retry.
async fn handle_spec_success(
    res: &crate::agent::AgentRunResult,
    spec_id: &str,
    sse: &Arc<SSEEmitter>,
    db: &Option<Database>,
) {
    let stage = spec_stage(db, spec_id).await;
    match parse_stage_output(stage, final_output(res)) {
        Ok(parsed) => {
            let stored = match parsed {
                StageResult::Refine(r) => {
                    store_result(db, spec_id, sse, "refine", move |conn, id| spec_service::apply_refine_result(conn, id, &r)).await
                }
                StageResult::Generate(r) => {
                    store_result(db, spec_id, sse, "generate", move |conn, id| spec_service::apply_generate_result(conn, id, &r)).await
                }
                StageResult::Validate(r) => {
                    store_result(db, spec_id, sse, "validate", move |conn, id| spec_service::apply_validate_result(conn, id, &r)).await
                }
            };
            if !stored {
                return;
            }
            sse.emit_status(spec_id, "ready").await;
            sse.emit_complete(spec_id, None, res.summary.as_deref()).await;
        }
        Err(err) => {
            if !record_spec_outcome(db, spec_id, SpecStatus::Failed, None, Some(err.clone())).await {
                return;
            }
            warn!(spec_id = %spec_id, error = %err, "Spec run failed");

            sse.emit_error(spec_id, &err).await;
            sse.emit_status(spec_id, "failed").await;
        }
    }
}

/// Stores a run's result with `apply`. Like [`record_spec_outcome`], returns
/// `false` when the caller must emit no success events: the user cancelled
/// (or deleted) the spec first, or the write failed. A failed write marks
/// the spec `failed` and emits the error itself, so a spec is never left
/// `generating`. With no database, returns `true`.
async fn store_result<F>(
    db: &Option<Database>,
    spec_id: &str,
    sse: &Arc<SSEEmitter>,
    what: &str,
    apply: F,
) -> bool
where
    F: FnOnce(&rusqlite::Connection, &str) -> Result<Spec, AppError> + Send + 'static,
{
    let Some(db) = db else { return true };
    let id = spec_id.to_string();
    match db.call(move |conn| apply(conn, &id)).await {
        Ok(spec) if spec.status == SpecStatus::Cancelled => {
            info!(spec_id = %spec_id, "Spec was cancelled, ignoring {what} result");
            false
        }
        Ok(_) => true,
        Err(AppError::NotFound(_)) => {
            info!(spec_id = %spec_id, "Spec was deleted, ignoring {what} result");
            false
        }
        Err(e) => {
            error!(spec_id = %spec_id, error = %e, "Failed to store the {what} result");
            let msg = format!("Could not save the agent's result: {e}");
            if record_spec_outcome(&Some(db.clone()), spec_id, SpecStatus::Failed, None, Some(msg.clone())).await {
                sse.emit_error(spec_id, &msg).await;
                sse.emit_status(spec_id, "failed").await;
            }
            false
        }
    }
}

/// Writes the final status of a spec run. Returns `false` when the user
/// cancelled the spec first (or deleted it): the status stays as the user
/// left it and the caller must not emit completion events, which would
/// otherwise follow the `cancelled` status with a spurious error + `failed`.
///
/// With no database, or if the write fails, returns `true` so the events
/// are still emitted, as before.
async fn record_spec_outcome(
    db: &Option<Database>,
    spec_id: &str,
    status: SpecStatus,
    draft_spec: Option<String>,
    error_msg: Option<String>,
) -> bool {
    let Some(db) = db else { return true };
    let status_name = status.as_str();
    match spec_service::update_spec_status(db, spec_id, status, draft_spec, error_msg).await {
        Ok(true) => true,
        Ok(false) => {
            info!(spec_id = %spec_id, "Spec was cancelled, ignoring agent completion");
            false
        }
        Err(e) => {
            error!(spec_id = %spec_id, error = %e, "Failed to update spec status to {status_name}");
            true
        }
    }
}

/// Extracts changes data (file list + diff) from a workspace directory after
/// an agent completes, and returns it as a serialized JSON string suitable for
/// storing in `changes_data`.
///
/// This mirrors the TypeScript server's `persistChangesData` method which calls
/// `gitService.getChangedFiles()` and `gitService.getDiff()` after agent success.
async fn extract_changes_data(
    workspace_path: &std::path::Path,
    target_branch: Option<&str>,
) -> Option<String> {
    use serde_json::json;

    // Resolve the base ref for diffing (target_branch or fallback)
    let base_ref = resolve_diff_base(workspace_path, target_branch).await;

    // Get the full diff text
    let diff = get_workspace_diff(workspace_path, base_ref.as_deref()).await;

    // Get the list of changed files with stats
    let files = get_changed_file_list(workspace_path, base_ref.as_deref()).await;

    let changes = json!({
        "files": files,
        "diff": diff,
    });

    match serde_json::to_string(&changes) {
        Ok(s) => {
            info!(
                files_count = files.len(),
                diff_len = diff.len(),
                "Extracted changes data from workspace"
            );
            Some(s)
        }
        Err(e) => {
            warn!("Failed to serialize changes data: {e}");
            None
        }
    }
}

/// Resolves the best base reference for diffing in a workspace.
///
/// `base_ref_hint` can be a commit hash (from `base_commit`) or a branch name
/// (from `target_branch`). If it looks like a commit hash (40 hex chars), it is
/// verified directly. Otherwise it is resolved as a branch name.
async fn resolve_diff_base(
    workspace_path: &std::path::Path,
    base_ref_hint: Option<&str>,
) -> Option<String> {
    if let Some(hint) = base_ref_hint {
        // If it looks like a full SHA-1 hash, verify it directly
        let is_commit_hash = hint.len() >= 7
            && hint.chars().all(|c| c.is_ascii_hexdigit());
        if is_commit_hash {
            let verify_ref = format!("{hint}^{{commit}}");
            let result = GitService::exec_git(
                &["rev-parse", "--verify", &verify_ref],
                workspace_path,
                None,
            )
            .await;
            if let Ok(r) = result {
                if r.exit_code == 0 {
                    return Some(hint.to_string());
                }
            }
        }

        // Try as origin/<branch>
        let remote_ref = format!("origin/{hint}");
        let result = GitService::exec_git(
            &["rev-parse", "--verify", &remote_ref],
            workspace_path,
            None,
        )
        .await;
        if let Ok(r) = result {
            if r.exit_code == 0 {
                return Some(remote_ref);
            }
        }

        // Try as local branch
        let result = GitService::exec_git(
            &["rev-parse", "--verify", hint],
            workspace_path,
            None,
        )
        .await;
        if let Ok(r) = result {
            if r.exit_code == 0 {
                return Some(hint.to_string());
            }
        }
    }

    // Fallback: try origin/main, origin/master, main, master
    for candidate in &["origin/main", "origin/master", "main", "master"] {
        let result = GitService::exec_git(
            &["rev-parse", "--verify", candidate],
            workspace_path,
            None,
        )
        .await;
        if let Ok(r) = result {
            if r.exit_code == 0 {
                return Some(candidate.to_string());
            }
        }
    }

    None
}

/// Gets the full diff text from a workspace.
async fn get_workspace_diff(
    workspace_path: &std::path::Path,
    base_ref: Option<&str>,
) -> String {
    let mut diff = String::new();

    // Get committed changes against base
    if let Some(base) = base_ref {
        if let Ok(result) = GitService::exec_git(
            &["diff", base, "HEAD"],
            workspace_path,
            None,
        )
        .await
        {
            if result.exit_code == 0 && !result.stdout.is_empty() {
                diff.push_str(&result.stdout);
                diff.push('\n');
            }
        }
    }

    // Include uncommitted staged changes
    if let Ok(result) = GitService::exec_git(&["diff", "--cached"], workspace_path, None).await {
        if result.exit_code == 0 && !result.stdout.is_empty() {
            diff.push_str(&result.stdout);
            diff.push('\n');
        }
    }

    // Include uncommitted unstaged changes
    if let Ok(result) = GitService::exec_git(&["diff"], workspace_path, None).await {
        if result.exit_code == 0 && !result.stdout.is_empty() {
            diff.push_str(&result.stdout);
            diff.push('\n');
        }
    }

    diff
}

/// Gets the list of changed files with status and line counts.
async fn get_changed_file_list(
    workspace_path: &std::path::Path,
    base_ref: Option<&str>,
) -> Vec<serde_json::Value> {
    use serde_json::json;
    use std::collections::HashMap as StdHashMap;

    let mut file_statuses: StdHashMap<String, &str> = StdHashMap::new();

    // Get committed changes
    let diff_args: Vec<&str> = if let Some(base) = base_ref {
        vec!["diff", "--name-status", base, "HEAD"]
    } else {
        vec!["diff", "--name-status", "--root", "HEAD"]
    };

    if let Ok(result) = GitService::exec_git(&diff_args, workspace_path, None).await {
        if result.exit_code == 0 {
            for line in result.stdout.lines().filter(|l| !l.is_empty()) {
                let parts: Vec<&str> = line.splitn(2, '\t').collect();
                if parts.len() >= 2 {
                    let status = match parts[0] {
                        "A" => "added",
                        "D" => "deleted",
                        _ => "modified",
                    };
                    file_statuses.insert(parts[1].to_string(), status);
                }
            }
        }
    }

    // Get uncommitted changes
    // NOTE: We must use the raw stdout (not trimmed) because `git status --porcelain`
    // uses a fixed-width format " M filename" where the leading space is significant.
    // exec_git() trims the full output, which strips the leading space on the first line.
    // To work around this, we parse more defensively using the last 2 non-space chars
    // before the filename.
    if let Ok(result) =
        GitService::exec_git(&["status", "--porcelain"], workspace_path, None).await
    {
        if result.exit_code == 0 {
            for line in result.stdout.lines().filter(|l| !l.is_empty()) {
                // git status --porcelain format: "XY filename"
                // But exec_git trims the output, so the first line may lose its leading space.
                // Instead of relying on fixed positions, find the filename after the status codes.
                // The filename starts after "XY " (2 status chars + 1 space).
                // However if trim() ate the leading space, we might have "M filename" or "?? filename".
                // Safest approach: split on first space after status chars.
                let file_path = if line.len() >= 4 && line.as_bytes()[2] == b' ' {
                    // Normal format: "XY filename" (e.g., " M index.js" or "?? new.js")
                    &line[3..]
                } else if line.len() >= 3 && line.as_bytes()[1] == b' ' {
                    // Trimmed format: "X filename" (e.g., "M index.js" after trim ate leading space)
                    &line[2..]
                } else {
                    continue;
                };

                let file_path = file_path.trim().to_string();
                if file_path.is_empty() {
                    continue;
                }

                // Determine status from the available status chars
                let status = if line.contains("??") || line.starts_with('A') || line.contains('A') {
                    "added"
                } else if line.starts_with('D') || line.contains('D') {
                    "deleted"
                } else {
                    "modified"
                };

                file_statuses.entry(file_path).or_insert(status);
            }
        }
    }

    // Build file list with numstat and file content
    let mut files = Vec::new();
    let max_content_size = 500_000; // 500KB limit per file

    for (file_path, status) in &file_statuses {
        let (mut additions, mut deletions) = (0i64, 0i64);

        // Get line counts from committed numstat
        let numstat_args: Vec<&str> = if let Some(base) = base_ref {
            vec!["diff", "--numstat", base, "HEAD", "--", file_path]
        } else {
            vec!["diff", "--numstat", "--root", "HEAD", "--", file_path]
        };

        if let Ok(result) = GitService::exec_git(&numstat_args, workspace_path, None).await {
            if result.exit_code == 0 && !result.stdout.is_empty() {
                let parts: Vec<&str> = result.stdout.split('\t').collect();
                if parts.len() >= 2 {
                    additions = parts[0].trim().parse().unwrap_or(0);
                    deletions = parts[1].trim().parse().unwrap_or(0);
                }
            }
        }

        // Fallback: uncommitted numstat
        if additions == 0 && deletions == 0 && *status != "deleted" {
            if let Ok(result) =
                GitService::exec_git(&["diff", "--numstat", "--", file_path], workspace_path, None)
                    .await
            {
                if result.exit_code == 0 && !result.stdout.is_empty() {
                    let parts: Vec<&str> = result.stdout.split('\t').collect();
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
                let full_path = workspace_path.join(file_path);
                if let Ok(content) = tokio::fs::read_to_string(&full_path).await {
                    if content.len() <= max_content_size {
                        if additions == 0 {
                            additions = content.lines().count() as i64;
                            file_json["additions"] = json!(additions);
                        }
                        file_json["newContent"] = json!(content);
                    }
                }
            }
            "deleted" => {
                if let Some(base) = base_ref {
                    let spec = format!("{base}:{file_path}");
                    if let Ok(r) = GitService::exec_git(&["show", &spec], workspace_path, None).await {
                        if r.exit_code == 0 && r.stdout.len() <= max_content_size {
                            file_json["oldContent"] = json!(r.stdout);
                        }
                    }
                }
                file_json["newContent"] = json!("");
            }
            "modified" => {
                if let Some(base) = base_ref {
                    let spec = format!("{base}:{file_path}");
                    if let Ok(r) = GitService::exec_git(&["show", &spec], workspace_path, None).await {
                        if r.exit_code == 0 && r.stdout.len() <= max_content_size {
                            file_json["oldContent"] = json!(r.stdout);
                        }
                    }
                } else {
                    file_json["oldContent"] = json!("");
                }
                let full_path = workspace_path.join(file_path);
                if let Ok(content) = tokio::fs::read_to_string(&full_path).await {
                    if content.len() <= max_content_size {
                        file_json["newContent"] = json!(content);
                    }
                }
            }
            _ => {}
        }

        files.push(file_json);
    }

    files
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::AgentRunResult;
    use crate::models::sdd::{RefineRole, SpecStage};
    use crate::models::spec::{CreateSpecInput, Spec, UpdateSpecInput};
    use crate::utils::{SSEEvent, SSEEventType};

    const QUESTION_OUTPUT: &str = "Checked the repo.\n---REFINE_STATE_START---\n{\"categories\":{\"problem\":\"clear\",\"user\":\"clear\",\"done_criteria\":\"ambiguous\",\"out_of_scope\":\"missing\",\"constraints\":\"clear\",\"ui_flow\":\"clear\"},\"security_findings\":[],\"question\":\"Which email provider?\",\"brief\":null}\n---REFINE_STATE_END---";

    #[test]
    fn refine_outcome_without_a_summary_is_a_missing_block() {
        assert_eq!(refine_outcome(None).unwrap_err(), "missing REFINE_STATE block");
    }

    #[test]
    fn refine_outcome_parses_a_valid_block() {
        let result = refine_outcome(Some(QUESTION_OUTPUT)).unwrap();
        assert_eq!(result.question.as_deref(), Some("Which email provider?"));
        assert!(result.brief.is_none());
    }

    #[test]
    fn refine_outcome_reports_invalid_output() {
        assert_eq!(
            refine_outcome(Some("I could not decide.")).unwrap_err(),
            "missing REFINE_STATE block"
        );
    }

    /// An in-memory database with every migration, one repository and one
    /// `generating` spec in the given stage. Returns `(db, spec_id)`.
    async fn db_with_generating_spec(stage: SpecStage) -> (Database, String) {
        let db = Database::open(std::path::Path::new(":memory:")).unwrap();
        let spec_id = db
            .call(move |conn| {
                crate::db::migrations::run_migrations(conn)?;
                conn.execute(
                    "INSERT INTO repositories (id, name, url) VALUES ('repo-1', 'Repo', 'file:///repo')",
                    [],
                )?;
                let spec = spec_service::create_spec(
                    conn,
                    &CreateSpecInput {
                        repository_id: "repo-1".into(),
                        user_input: "Email alerts".into(),
                        title: None,
                        agent_type: None,
                        agent_model: None,
                        agent_effort: None,
                    },
                )?;
                spec_service::update_spec(
                    conn,
                    &spec.id,
                    &UpdateSpecInput {
                        status: Some(SpecStatus::Generating),
                        stage: Some(stage),
                        ..Default::default()
                    },
                )?;
                Ok(spec.id)
            })
            .await
            .unwrap();
        (db, spec_id)
    }

    async fn load(db: &Database, spec_id: &str) -> Spec {
        let id = spec_id.to_string();
        db.call(move |conn| spec_service::get_spec_by_id(conn, &id)).await.unwrap()
    }

    /// A successful run whose runner gave no final text (the summary is used).
    fn success(summary: &str) -> Result<AgentRunResult, AppError> {
        Ok(AgentRunResult {
            success: true,
            pr_url: None,
            error: None,
            summary: Some(summary.to_string()),
            changes_data: None,
            final_text: None,
        })
    }

    #[test]
    fn final_output_prefers_the_final_text_over_the_summary() {
        let mut res = success("last lines only").unwrap();
        assert_eq!(final_output(&res), Some("last lines only"));
        res.final_text = Some(QUESTION_OUTPUT.to_string());
        assert_eq!(final_output(&res), Some(QUESTION_OUTPUT));
    }

    #[tokio::test]
    async fn refine_completion_parses_the_final_text_when_the_summary_lost_the_block() {
        let (db, spec_id) = db_with_generating_spec(SpecStage::Refine).await;
        let sse = Arc::new(SSEEmitter::new());
        // The summary kept only the tail of the block; the final text is whole.
        let mut res = success("\"brief\":null}\n---REFINE_STATE_END---").unwrap();
        res.final_text = Some(QUESTION_OUTPUT.to_string());

        handle_spec_completion(&Ok(res), &spec_id, &sse, &Some(db.clone())).await;

        let spec = load(&db, &spec_id).await;
        assert_eq!(spec.status, SpecStatus::Ready);
        assert_eq!(spec.refine_messages[0].content, "Which email provider?");
        // The stored/displayed summary is still the runner's summary.
        let history = sse.get_history(&spec_id).await;
        assert_eq!(
            events_of(&history, SSEEventType::Complete),
            vec![&serde_json::json!({ "summary": "\"brief\":null}\n---REFINE_STATE_END---" })]
        );
    }

    fn events_of(history: &[SSEEvent], kind: SSEEventType) -> Vec<&serde_json::Value> {
        history.iter().filter(|e| e.event_type == kind).map(|e| &e.data).collect()
    }

    #[tokio::test]
    async fn refine_completion_with_a_question_stores_it_and_sets_ready() {
        let (db, spec_id) = db_with_generating_spec(SpecStage::Refine).await;
        let sse = Arc::new(SSEEmitter::new());

        handle_spec_completion(&success(QUESTION_OUTPUT), &spec_id, &sse, &Some(db.clone())).await;

        let spec = load(&db, &spec_id).await;
        assert_eq!(spec.status, SpecStatus::Ready);
        assert_eq!(spec.stage, SpecStage::Refine);
        assert_eq!(spec.refine_messages.len(), 1);
        assert_eq!(spec.refine_messages[0].role, RefineRole::Agent);
        assert_eq!(spec.refine_messages[0].content, "Which email provider?");
        // Refine never writes the legacy draft.
        assert_eq!(spec.draft_spec, None);
        let history = sse.get_history(&spec_id).await;
        assert_eq!(events_of(&history, SSEEventType::Status), vec![&serde_json::json!({ "status": "ready" })]);
        assert_eq!(events_of(&history, SSEEventType::Complete).len(), 1);
        assert!(events_of(&history, SSEEventType::Error).is_empty());
    }

    #[tokio::test]
    async fn refine_completion_with_a_brief_stores_it_and_sets_ready() {
        const BRIEF_OUTPUT: &str = "All clear.\n---REFINE_STATE_START---\n{\"categories\":{\"problem\":\"clear\",\"user\":\"clear\",\"done_criteria\":\"clear\",\"out_of_scope\":\"clear\",\"constraints\":\"clear\",\"ui_flow\":\"clear\"},\"security_findings\":[],\"question\":null,\"brief\":\"# Email alerts brief\"}\n---REFINE_STATE_END---";
        let (db, spec_id) = db_with_generating_spec(SpecStage::Refine).await;
        let sse = Arc::new(SSEEmitter::new());

        handle_spec_completion(&success(BRIEF_OUTPUT), &spec_id, &sse, &Some(db.clone())).await;

        let spec = load(&db, &spec_id).await;
        assert_eq!(spec.status, SpecStatus::Ready);
        assert_eq!(spec.stage, SpecStage::Refine);
        assert_eq!(spec.brief.as_deref(), Some("# Email alerts brief"));
        assert_eq!(spec.brief_confirmed_at, None);
        let state = spec.brief_state.expect("brief_state stored");
        assert!(state.categories.all_clear());
        assert!(state.security_findings.is_empty());
        // A brief is not a question: the conversation is unchanged.
        assert!(spec.refine_messages.is_empty());
        assert_eq!(spec.draft_spec, None);
        let history = sse.get_history(&spec_id).await;
        assert_eq!(events_of(&history, SSEEventType::Status), vec![&serde_json::json!({ "status": "ready" })]);
        assert!(events_of(&history, SSEEventType::Error).is_empty());
    }

    #[tokio::test]
    async fn refine_completion_with_invalid_output_fails_with_a_readable_error() {
        let (db, spec_id) = db_with_generating_spec(SpecStage::Refine).await;
        let sse = Arc::new(SSEEmitter::new());

        handle_spec_completion(&success("Done, no block."), &spec_id, &sse, &Some(db.clone())).await;

        let spec = load(&db, &spec_id).await;
        assert_eq!(spec.status, SpecStatus::Failed);
        assert!(spec.refine_messages.is_empty());
        assert_eq!(spec.draft_spec, None);
        let history = sse.get_history(&spec_id).await;
        assert_eq!(
            events_of(&history, SSEEventType::Error),
            vec![&serde_json::json!({ "message": "Refine output was invalid: missing REFINE_STATE block" })]
        );
        assert_eq!(events_of(&history, SSEEventType::Status), vec![&serde_json::json!({ "status": "failed" })]);
        assert!(events_of(&history, SSEEventType::Complete).is_empty());
    }

    #[tokio::test]
    async fn refine_completion_after_a_cancel_changes_nothing() {
        let (db, spec_id) = db_with_generating_spec(SpecStage::Refine).await;
        let id = spec_id.clone();
        db.call(move |conn| spec_service::cancel_if_generating(conn, &id)).await.unwrap();
        let sse = Arc::new(SSEEmitter::new());

        handle_spec_completion(&success(QUESTION_OUTPUT), &spec_id, &sse, &Some(db.clone())).await;

        let spec = load(&db, &spec_id).await;
        assert_eq!(spec.status, SpecStatus::Cancelled);
        assert!(spec.refine_messages.is_empty());
        assert!(sse.get_history(&spec_id).await.is_empty());
    }

    const SPEC_DOC: &str = "# Alerts\n\n## User stories\n- US-1: as a user\n\n## Out of scope (v1)\n- SMS\n\n## Approach\nUse a queue.\n\n## Project commands\n- install: `npm ci`\n- test: `npm test`\n- lint: N/A — no linter\n- build: `npm run build`\n";

    fn generate_output(notes: &str) -> String {
        let tasks = serde_json::json!({"tasks":[{"id":"T001","title":"Queue","description":"Add a queue","user_story":null,"touches":["package.json"]}],"notes":notes});
        format!("---GENERATED_SPEC_START---\n{SPEC_DOC}\n---GENERATED_SPEC_END---\n---GENERATED_TASKS_START---\n{tasks}\n---GENERATED_TASKS_END---\n")
    }

    fn validate_output(gap_count: u32) -> String {
        format!("x\n---VALIDATION_START---\n{{\"coverage\":80,\"gap_count\":{gap_count},\"gaps\":[{{\"id\":\"V001\",\"kind\":\"missing\",\"artifact\":\"tasks\",\"description\":\"No task\"}}],\"covered\":[\"a\"]}}\n---VALIDATION_END---")
    }

    #[tokio::test]
    async fn generate_completion_stores_the_result_and_moves_to_validate() {
        let (db, spec_id) = db_with_generating_spec(SpecStage::Generate).await;
        let sse = Arc::new(SSEEmitter::new());

        handle_spec_completion(&success(&generate_output("Two risks")), &spec_id, &sse, &Some(db.clone())).await;

        let spec = load(&db, &spec_id).await;
        assert_eq!(spec.stage, SpecStage::Validate);
        assert_eq!(spec.status, SpecStatus::Ready);
        assert_eq!(spec.draft_spec.as_deref(), Some(SPEC_DOC.trim()));
        assert_eq!(spec.generated_tasks.len(), 1);
        assert_eq!(spec.generate_messages.last().unwrap().content, "Two risks");
        let history = sse.get_history(&spec_id).await;
        assert_eq!(events_of(&history, SSEEventType::Status), vec![&serde_json::json!({ "status": "ready" })]);
        assert_eq!(events_of(&history, SSEEventType::Complete).len(), 1);
        assert!(events_of(&history, SSEEventType::Error).is_empty());
    }

    #[tokio::test]
    async fn generate_completion_without_blocks_fails_with_a_readable_error() {
        let (db, spec_id) = db_with_generating_spec(SpecStage::Generate).await;
        let sse = Arc::new(SSEEmitter::new());

        handle_spec_completion(&success("Done, no blocks."), &spec_id, &sse, &Some(db.clone())).await;

        let spec = load(&db, &spec_id).await;
        assert_eq!(spec.status, SpecStatus::Failed);
        assert_eq!(spec.stage, SpecStage::Generate);
        let history = sse.get_history(&spec_id).await;
        assert_eq!(
            events_of(&history, SSEEventType::Error),
            vec![&serde_json::json!({ "message": "Generate output was invalid: missing GENERATED_SPEC block" })]
        );
        assert_eq!(events_of(&history, SSEEventType::Status), vec![&serde_json::json!({ "status": "failed" })]);
        assert!(events_of(&history, SSEEventType::Complete).is_empty());
    }

    #[tokio::test]
    async fn generate_completion_after_a_cancel_changes_nothing() {
        let (db, spec_id) = db_with_generating_spec(SpecStage::Generate).await;
        let id = spec_id.clone();
        db.call(move |conn| spec_service::cancel_if_generating(conn, &id)).await.unwrap();
        let sse = Arc::new(SSEEmitter::new());

        handle_spec_completion(&success(&generate_output("n")), &spec_id, &sse, &Some(db.clone())).await;

        let spec = load(&db, &spec_id).await;
        assert_eq!(spec.status, SpecStatus::Cancelled);
        assert_eq!(spec.stage, SpecStage::Generate);
        assert!(spec.generated_tasks.is_empty());
        assert!(sse.get_history(&spec_id).await.is_empty());
    }

    #[tokio::test]
    async fn validate_completion_stores_the_validation() {
        let (db, spec_id) = db_with_generating_spec(SpecStage::Validate).await;
        let sse = Arc::new(SSEEmitter::new());

        handle_spec_completion(&success(&validate_output(1)), &spec_id, &sse, &Some(db.clone())).await;

        let spec = load(&db, &spec_id).await;
        assert_eq!(spec.status, SpecStatus::Ready);
        assert_eq!(spec.stage, SpecStage::Validate);
        assert_eq!(spec.validation.expect("validation stored").iteration, 1);
        let history = sse.get_history(&spec_id).await;
        assert_eq!(events_of(&history, SSEEventType::Status), vec![&serde_json::json!({ "status": "ready" })]);
        assert_eq!(events_of(&history, SSEEventType::Complete).len(), 1);
    }

    #[tokio::test]
    async fn validate_completion_with_a_gap_count_mismatch_fails() {
        let (db, spec_id) = db_with_generating_spec(SpecStage::Validate).await;
        let sse = Arc::new(SSEEmitter::new());

        handle_spec_completion(&success(&validate_output(2)), &spec_id, &sse, &Some(db.clone())).await;

        let spec = load(&db, &spec_id).await;
        assert_eq!(spec.status, SpecStatus::Failed);
        assert!(spec.validation.is_none());
        let history = sse.get_history(&spec_id).await;
        assert_eq!(
            events_of(&history, SSEEventType::Error),
            vec![&serde_json::json!({ "message": "Validate output was invalid: gap_count is 2 but 1 gaps are listed" })]
        );
        assert_eq!(events_of(&history, SSEEventType::Status), vec![&serde_json::json!({ "status": "failed" })]);
    }

    #[tokio::test]
    async fn completion_in_a_stage_that_runs_no_agent_fails() {
        let (db, spec_id) = db_with_generating_spec(SpecStage::Sent).await;
        let sse = Arc::new(SSEEmitter::new());

        handle_spec_completion(&success("whatever"), &spec_id, &sse, &Some(db.clone())).await;

        let spec = load(&db, &spec_id).await;
        assert_eq!(spec.status, SpecStatus::Failed);
        let history = sse.get_history(&spec_id).await;
        assert_eq!(
            events_of(&history, SSEEventType::Error),
            vec![&serde_json::json!({ "message": "Spec run finished in stage sent, which runs no agent" })]
        );
        assert_eq!(events_of(&history, SSEEventType::Status), vec![&serde_json::json!({ "status": "failed" })]);
    }

    #[tokio::test]
    async fn a_database_error_while_storing_a_result_fails_the_spec_instead_of_leaving_it_generating() {
        for stage in [SpecStage::Refine, SpecStage::Generate, SpecStage::Validate] {
            let (db, spec_id) = db_with_generating_spec(stage).await;
            // Make every write of the result fail, but not the status update.
            db.call(|conn| {
                conn.execute_batch(
                    "CREATE TRIGGER block_result BEFORE UPDATE OF validation, generated_tasks, brief_state, refine_messages ON specs BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
                )?;
                Ok(())
            })
            .await
            .unwrap();
            let sse = Arc::new(SSEEmitter::new());
            let output = match stage {
                SpecStage::Refine => QUESTION_OUTPUT.to_string(),
                SpecStage::Generate => generate_output("n"),
                _ => validate_output(1),
            };

            handle_spec_completion(&success(&output), &spec_id, &sse, &Some(db.clone())).await;

            let spec = load(&db, &spec_id).await;
            assert_eq!(spec.status, SpecStatus::Failed, "stage {stage}");
            let history = sse.get_history(&spec_id).await;
            let errors = events_of(&history, SSEEventType::Error);
            assert_eq!(errors.len(), 1, "stage {stage}");
            assert!(
                errors[0]["message"].as_str().unwrap().starts_with("Could not save the agent's result: "),
                "stage {stage}: {errors:?}"
            );
            assert_eq!(events_of(&history, SSEEventType::Status), vec![&serde_json::json!({ "status": "failed" })]);
        }
    }

    #[test]
    fn notify_run_finished_sends_the_context_when_a_sender_is_set() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        notify_run_finished(&Some(tx), AgentEntityContext::Spec { spec_id: "s1".into() });
        match rx.try_recv().unwrap() {
            AgentEntityContext::Spec { spec_id } => assert_eq!(spec_id, "s1"),
            other => panic!("unexpected context {other:?}"),
        }
    }

    #[test]
    fn notify_run_finished_does_nothing_without_a_sender_or_a_listener() {
        notify_run_finished(&None, AgentEntityContext::Spec { spec_id: "s1".into() });
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        drop(rx);
        notify_run_finished(&Some(tx), AgentEntityContext::Spec { spec_id: "s1".into() });
    }

    #[tokio::test]
    async fn captured_starts_record_the_run_and_track_it_without_spawning() {
        let mut service = AgentService::new(Arc::new(SSEEmitter::new()), Arc::new(DataEventEmitter::new()));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        service.set_run_finished_sender(tx);
        service.capture_starts_for_test();
        // A directory that does not exist: even a real spawn could not run here.
        let cwd = std::env::temp_dir().join(format!("agent-board-capture-test-{}", uuid::Uuid::new_v4()));
        let options = || {
            RunnerOptions::CLI(CLIRunnerOptions {
                entity_id: "task-1".into(),
                agent_type: crate::agent::AgentType::Codex,
                prompt: "PROMPT".into(),
                model: Some("m1".into()),
                effort: Some("high".into()),
                cwd: cwd.clone(),
                env: HashMap::new(),
                plan_only: false,
                read_dirs: vec![],
            })
        };

        service
            .start_agent(AgentEntityContext::Task { task_id: "task-1".into() }, options())
            .await
            .unwrap();

        let starts = service.captured_starts();
        assert_eq!(starts.len(), 1);
        let start = &starts[0];
        assert_eq!((start.entity_id.as_str(), start.entity_type.as_str()), ("task-1", "task"));
        assert_eq!(start.agent_type, crate::agent::AgentType::Codex);
        assert_eq!(start.model.as_deref(), Some("m1"));
        assert_eq!(start.effort.as_deref(), Some("high"));
        assert_eq!(start.cwd, cwd);
        assert_eq!(start.prompt, "PROMPT");
        assert_eq!(start.plan_only, Some(false));
        // Tracked as running: a second start is refused and not captured.
        assert!(service.is_running("task-1").await);
        let again = service
            .start_agent(AgentEntityContext::Task { task_id: "task-1".into() }, options())
            .await;
        assert!(matches!(again, Err(AppError::Conflict(_))), "{again:?}");
        assert_eq!(service.captured_starts().len(), 1);
        // Nothing ran: no run ends and nobody is told about one.
        tokio::task::yield_now().await;
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn without_capture_mode_nothing_is_captured() {
        let service = AgentService::new(Arc::new(SSEEmitter::new()), Arc::new(DataEventEmitter::new()));
        // Refused by the "already running" check, so nothing is spawned.
        service.track_for_test("task-1").await;
        let result = service
            .start_agent(
                AgentEntityContext::Task { task_id: "task-1".into() },
                RunnerOptions::CLI(CLIRunnerOptions {
                    entity_id: "task-1".into(),
                    agent_type: crate::agent::AgentType::ClaudeCode,
                    prompt: String::new(),
                    model: None,
                    effort: None,
                    cwd: std::env::temp_dir().join("agent-board-capture-test-missing"),
                    env: HashMap::new(),
                    plan_only: false,
                    read_dirs: vec![],
                }),
            )
            .await;
        assert!(result.is_err());
        assert!(service.captured_starts().is_empty());
    }

    /// Completion of implement-chain runs (spec tasks and the spec PR card).
    /// Each test works in a throwaway `TestRepo` on a spec branch, registered
    /// as the repository's checkout in an in-memory database. No agent runs:
    /// the handler is called with a constructed `AgentRunResult`.
    mod chain_runs {
        use super::*;
        use crate::models::sdd::{GeneratedTask, Validation};
        use crate::services::checkout_git::test_support::TestRepo;
        use crate::services::spec_chain_service::SendPlan;
        use crate::utils::DataChangeEvent;
        use serde_json::{json, Value};

        const SPEC_BRANCH: &str = "spec/add-greeting-12345678";

        /// A checkout (a `TestRepo` on the spec branch) and a database whose
        /// repository is that checkout, holding a sent spec with `n` tasks.
        struct Chain {
            repo: TestRepo,
            db: Database,
            spec_id: String,
            /// The spec's base commit: where the spec branch starts.
            base: String,
            tasks: Vec<Task>,
        }

        fn generated_task(n: usize) -> GeneratedTask {
            GeneratedTask {
                id: format!("T{n:03}"),
                title: format!("Task {n}"),
                description: format!("Do {n}"),
                user_story: None,
                touches: vec![format!("src/t{n}.rs")],
            }
        }

        impl Chain {
            async fn new(n: usize) -> Self {
                let repo = TestRepo::new();
                repo.git(&["switch", "-q", "-c", SPEC_BRANCH]);
                let base = repo.git(&["rev-parse", "HEAD"]);
                let url = format!("file://{}", repo.path().display());
                let plan = SendPlan {
                    branch_name: SPEC_BRANCH.into(),
                    base_branch: "main".into(),
                    base_commit: base.clone(),
                };
                let db = Database::open(std::path::Path::new(":memory:")).unwrap();
                let (spec_id, tasks) = db
                    .call(move |conn| {
                        crate::db::migrations::run_migrations(conn)?;
                        conn.execute(
                            "INSERT INTO repositories (id, name, url) VALUES ('repo-1', 'Repo', ?1)",
                            [&url],
                        )?;
                        let spec = spec_service::create_spec(
                            conn,
                            &CreateSpecInput {
                                repository_id: "repo-1".into(),
                                user_input: "Greet users".into(),
                                title: Some("Add greeting".into()),
                                agent_type: None,
                                agent_model: None,
                                agent_effort: None,
                            },
                        )?;
                        spec_service::update_spec(
                            conn,
                            &spec.id,
                            &UpdateSpecInput {
                                stage: Some(SpecStage::Validate),
                                status: Some(SpecStatus::Ready),
                                generated_tasks: Some((1..=n).map(generated_task).collect()),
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
                        )?;
                        let tasks = spec_chain_service::begin_send(conn, &spec.id, &plan)?;
                        Ok((spec.id, tasks))
                    })
                    .await
                    .unwrap();
                Self { repo, db, spec_id, base, tasks }
            }

            /// Marks task `i` (0-based) running from `head`, as the chain
            /// driver does before it starts the agent. Returns its id.
            async fn start(&self, i: usize, head: &str) -> String {
                let id = self.tasks[i].id.clone();
                let (tid, head) = (id.clone(), head.to_string());
                self.db
                    .call(move |conn| spec_chain_service::begin_task_run(conn, &tid, &head, None))
                    .await
                    .unwrap();
                id
            }

            /// Every task run and committed by the test (not the handler),
            /// then the PR card, which starts `coding` for its verification.
            /// Returns the card's id and the spec branch's tip.
            async fn verifying_card(&self) -> (String, String) {
                let mut head = self.base.clone();
                for (i, task) in self.tasks.iter().enumerate() {
                    self.start(i, &head).await;
                    self.repo.write(&format!("src/t{}.rs", i + 1), "done\n");
                    head = self.repo.commit(&format!("T{:03} · {}", i + 1, task.title));
                    let (id, sha) = (task.id.clone(), head.clone());
                    let committed = self
                        .db
                        .call(move |conn| spec_chain_service::record_task_committed(conn, &id, &sha, "{}", &[]))
                        .await
                        .unwrap();
                    assert!(committed);
                }
                let spec_id = self.spec_id.clone();
                let card = self
                    .db
                    .call(move |conn| spec_chain_service::create_pr_task(conn, &spec_id))
                    .await
                    .unwrap();
                (card.id, head)
            }

            /// A verified PR card on which the user requested `request`: the
            /// card is `coding` for a changes run. Returns its id and the tip.
            async fn reviewing_card(&self, request: &str) -> (String, String) {
                let (card, tip) = self.verifying_card().await;
                let (id, request) = (card.clone(), request.to_string());
                self.db
                    .call(move |conn| {
                        spec_chain_service::record_verification(conn, &id, &passed_checks(), "{}")?;
                        spec_chain_service::begin_pr_changes(conn, &id, &request, None)
                    })
                    .await
                    .unwrap();
                (card, tip)
            }

            async fn task(&self, id: &str) -> Task {
                let id = id.to_string();
                self.db.call(move |conn| task_service::get_task_by_id(conn, &id)).await.unwrap()
            }

            async fn spec(&self) -> Spec {
                load(&self.db, &self.spec_id).await
            }

            fn head(&self) -> String {
                self.repo.git(&["rev-parse", "HEAD"])
            }

            /// `git status --porcelain` of the checkout (trimmed).
            fn status(&self) -> String {
                self.repo.git(&["status", "--porcelain", "--untracked-files=all"])
            }

            /// Runs the completion handler for `task_id`. Returns the task's
            /// SSE history and the data-change events it emitted.
            async fn finish(
                &self,
                task_id: &str,
                result: Result<AgentRunResult, AppError>,
            ) -> (Vec<SSEEvent>, Vec<DataChangeEvent>) {
                self.complete(task_id, result, false).await
            }

            /// [`Self::finish`] for a run the user canceled (its cancel token
            /// fired before the run ended).
            async fn finish_canceled(
                &self,
                task_id: &str,
                result: Result<AgentRunResult, AppError>,
            ) -> (Vec<SSEEvent>, Vec<DataChangeEvent>) {
                self.complete(task_id, result, true).await
            }

            async fn complete(
                &self,
                task_id: &str,
                result: Result<AgentRunResult, AppError>,
                canceled: bool,
            ) -> (Vec<SSEEvent>, Vec<DataChangeEvent>) {
                let sse = Arc::new(SSEEmitter::new());
                let data = DataEventEmitter::new();
                let mut rx = data.subscribe();
                handle_task_completion(
                    &result,
                    task_id,
                    canceled,
                    self.repo.path(),
                    &sse,
                    &data,
                    &Some(self.db.clone()),
                )
                .await;
                let mut changes = Vec::new();
                while let Ok(event) = rx.try_recv() {
                    changes.push(event);
                }
                (sse.get_history(task_id).await, changes)
            }

            /// The only data-change the handler emits itself: the spec's.
            /// (`start_agent` emits the task's after the handler returns.)
            fn assert_spec_changed(&self, changes: &[DataChangeEvent]) {
                let seen: Vec<(&str, &str, Option<&str>)> = changes
                    .iter()
                    .map(|c| (c.entity.as_str(), c.action.as_str(), c.id.as_deref()))
                    .collect();
                assert_eq!(seen, vec![("spec", "updated", Some(self.spec_id.as_str()))]);
            }
        }

        fn passed_checks() -> SpecPrVerification {
            SpecPrVerification {
                result: "done".into(),
                tests: "pass".into(),
                notes: "ok".into(),
                dirty_files: vec![],
            }
        }

        /// A successful run whose final text ends with a `TASK_RESULT` block.
        fn verdict(result: &str, tests: &str, notes: &str) -> Result<AgentRunResult, AppError> {
            let block = json!({ "result": result, "tests": tests, "notes": notes });
            Ok(AgentRunResult {
                success: true,
                pr_url: None,
                error: None,
                summary: Some("Finished.".into()),
                changes_data: None,
                final_text: Some(format!(
                    "I made the change.\n---TASK_RESULT_START---\n{block}\n---TASK_RESULT_END---"
                )),
            })
        }

        /// A run the runner reports as failed (e.g. the CLI exited non-zero).
        fn runner_failed(error: &str) -> Result<AgentRunResult, AppError> {
            Ok(AgentRunResult {
                success: false,
                pr_url: None,
                error: Some(error.into()),
                summary: None,
                changes_data: None,
                final_text: None,
            })
        }

        fn changed_paths(changes_data: Option<&str>) -> Vec<String> {
            let data: Value = serde_json::from_str(changes_data.expect("changes_data stored")).unwrap();
            let mut paths: Vec<String> = data["files"]
                .as_array()
                .unwrap()
                .iter()
                .map(|f| f["path"].as_str().unwrap().to_string())
                .collect();
            paths.sort();
            paths
        }

        // ---------------------------------------------------- messages

        #[test]
        fn task_commit_message_labels_the_task_from_its_order() {
            assert_eq!(task_commit_message(Some(1), "Add greeting"), "T001 · Add greeting");
            assert_eq!(task_commit_message(Some(12), "Wire the queue"), "T012 · Wire the queue");
        }

        #[test]
        fn changes_commit_message_uses_the_first_line_trimmed_to_72_chars() {
            assert_eq!(
                changes_commit_message(Some("  Rename the button  \nand keep the tests green")),
                "Review changes: Rename the button"
            );
            // 72 characters, not bytes.
            let long = "é".repeat(80);
            assert_eq!(
                changes_commit_message(Some(&long)),
                format!("Review changes: {}", "é".repeat(72))
            );
            // Leading blank lines are trimmed away with the rest.
            assert_eq!(changes_commit_message(Some("\n\n  Fix it\n")), "Review changes: Fix it");
            assert_eq!(changes_commit_message(Some("  ")), "Review changes");
            assert_eq!(changes_commit_message(None), "Review changes");
        }

        // ---------------------------------------------------- spec tasks

        #[tokio::test]
        async fn a_done_spec_task_is_committed_with_its_changes_and_extra_files() {
            let chain = Chain::new(2).await;
            let id = chain.start(0, &chain.base).await;
            chain.repo.write("src/t1.rs", "fn greet() {}\n");
            chain.repo.write("notes.md", "scratch\n");

            let (events, changes) = chain.finish(&id, verdict("done", "pass", "Added greet.")).await;

            let sha = chain.head();
            assert_ne!(sha, chain.base);
            assert_eq!(chain.repo.git(&["rev-parse", "HEAD^"]), chain.base);
            assert_eq!(
                chain.repo.git(&["log", "-1", "--format=%s|%an <%ae>"]),
                "T001 · Task 1|Agent Board <agent@agent-board.local>"
            );
            assert_eq!(chain.repo.git(&["branch", "--show-current"]), SPEC_BRANCH);
            assert_eq!(chain.status(), "");

            let task = chain.task(&id).await;
            assert_eq!(task.status, TaskStatus::Done);
            assert_eq!(task.commit_sha.as_deref(), Some(sha.as_str()));
            assert_eq!(task.error, None);
            assert_eq!(task.extra_files, vec!["notes.md".to_string()]);
            assert_eq!(changed_paths(task.changes_data.as_deref()), vec!["notes.md", "src/t1.rs"]);
            let data: Value = serde_json::from_str(task.changes_data.as_deref().unwrap()).unwrap();
            assert!(data["diff"].as_str().unwrap().contains("+fn greet() {}"), "{data}");

            assert_eq!(events_of(&events, SSEEventType::Status), vec![&json!({ "status": "done" })]);
            assert!(events_of(&events, SSEEventType::Error).is_empty());
            chain.assert_spec_changed(&changes);
            // The next task is untouched.
            assert_eq!(chain.task(&chain.tasks[1].id).await.status, TaskStatus::Draft);
        }

        #[tokio::test]
        async fn a_done_spec_task_without_changes_gets_an_empty_commit() {
            let chain = Chain::new(1).await;
            let id = chain.start(0, &chain.base).await;

            chain.finish(&id, verdict("done", "n/a", "The environment works.")).await;

            let sha = chain.head();
            assert_ne!(sha, chain.base);
            assert_eq!(chain.repo.git(&["rev-parse", "HEAD^"]), chain.base);
            assert_eq!(chain.repo.git(&["diff", "--name-only", &chain.base, &sha]), "");
            assert_eq!(chain.repo.git(&["log", "-1", "--format=%s"]), "T001 · Task 1");
            let task = chain.task(&id).await;
            assert_eq!(task.status, TaskStatus::Done);
            assert_eq!(task.commit_sha.as_deref(), Some(sha.as_str()));
            assert!(task.extra_files.is_empty());
            assert!(changed_paths(task.changes_data.as_deref()).is_empty());
        }

        #[tokio::test]
        async fn an_unsuccessful_run_fails_the_task_without_committing() {
            let cases: Vec<(&str, Result<AgentRunResult, AppError>, &str)> = vec![
                (
                    "blocked",
                    verdict("blocked", "n/a", "No database."),
                    "The agent did not finish the task: No database.",
                ),
                (
                    "failing tests",
                    verdict("done", "fail", "2 tests fail."),
                    "The agent reported failing tests: 2 tests fail.",
                ),
                (
                    "missing block",
                    success("All done, no report."),
                    "The agent's report was missing or invalid: missing TASK_RESULT block",
                ),
                ("runner failure", runner_failed("CLI exited with code 1"), "CLI exited with code 1"),
                (
                    "runner error",
                    Err(AppError::Internal(anyhow::anyhow!("spawn failed"))),
                    "Internal error: spawn failed",
                ),
            ];
            for (case, result, expected) in cases {
                let chain = Chain::new(1).await;
                let id = chain.start(0, &chain.base).await;
                chain.repo.write("src/t1.rs", "partial\n");

                let (events, changes) = chain.finish(&id, result).await;

                assert_eq!(chain.head(), chain.base, "{case}: nothing is committed");
                assert_eq!(chain.status(), "?? src/t1.rs", "{case}: the change stays");
                let task = chain.task(&id).await;
                assert_eq!(task.status, TaskStatus::Failed, "{case}");
                assert_eq!(task.error.as_deref(), Some(expected), "{case}");
                assert_eq!(task.commit_sha, None, "{case}");
                assert_eq!(
                    events_of(&events, SSEEventType::Error),
                    vec![&json!({ "message": expected })],
                    "{case}"
                );
                assert_eq!(
                    events_of(&events, SSEEventType::Status),
                    vec![&json!({ "status": "failed" })],
                    "{case}"
                );
                chain.assert_spec_changed(&changes);
            }
        }

        #[tokio::test]
        async fn a_canceled_spec_task_stays_canceled_and_uncommitted() {
            let chain = Chain::new(1).await;
            let id = chain.start(0, &chain.base).await;
            chain.repo.write("src/t1.rs", "partial\n");
            let tid = id.clone();
            chain
                .db
                .call(move |conn| {
                    conn.execute("UPDATE tasks SET status = 'canceled' WHERE id = ?1", [&tid])?;
                    Ok(())
                })
                .await
                .unwrap();

            let (events, changes) = chain.finish(&id, verdict("done", "pass", "ok")).await;

            assert_eq!(chain.head(), chain.base);
            assert_eq!(chain.status(), "?? src/t1.rs");
            let task = chain.task(&id).await;
            assert_eq!(task.status, TaskStatus::Canceled);
            assert_eq!(task.commit_sha, None);
            assert_eq!(task.error, None);
            assert!(events.is_empty(), "{events:?}");
            assert!(changes.is_empty(), "{changes:?}");
        }

        #[tokio::test]
        async fn a_commit_made_during_the_run_fails_the_task_with_head_moved() {
            let chain = Chain::new(1).await;
            let id = chain.start(0, &chain.base).await;
            chain.repo.write("mine.txt", "the user's work\n");
            let user_commit = chain.repo.commit("User commit during the run");
            chain.repo.write("src/t1.rs", "agent work\n");

            let (events, _) = chain.finish(&id, verdict("done", "pass", "ok")).await;

            assert_eq!(chain.head(), user_commit, "nothing else is committed");
            assert_eq!(chain.status(), "?? src/t1.rs");
            let task = chain.task(&id).await;
            assert_eq!(task.status, TaskStatus::Failed);
            let expected = format!(
                "The spec branch moved outside agent-board (expected {}, found {}). Nothing was committed.",
                &chain.base[..7],
                &user_commit[..7]
            );
            assert_eq!(task.error.as_deref(), Some(expected.as_str()));
            assert_eq!(events_of(&events, SSEEventType::Error), vec![&json!({ "message": expected })]);
            assert_eq!(events_of(&events, SSEEventType::Status), vec![&json!({ "status": "failed" })]);
        }

        #[tokio::test]
        async fn a_branch_switched_during_the_run_fails_the_task_with_wrong_branch() {
            let chain = Chain::new(1).await;
            let id = chain.start(0, &chain.base).await;
            chain.repo.write("src/t1.rs", "agent work\n");
            chain.repo.git(&["switch", "-q", "main"]);

            chain.finish(&id, verdict("done", "pass", "ok")).await;

            assert_eq!(chain.repo.git(&["rev-parse", "main"]), chain.base);
            assert_eq!(chain.repo.git(&["rev-parse", SPEC_BRANCH]), chain.base);
            assert_eq!(chain.repo.git(&["branch", "--show-current"]), "main", "never switched back");
            assert_eq!(chain.status(), "?? src/t1.rs");
            let task = chain.task(&id).await;
            assert_eq!(task.status, TaskStatus::Failed);
            let error = task.error.unwrap();
            assert!(
                error.starts_with("The checkout is on ") && error.contains("main") && error.contains(SPEC_BRANCH),
                "{error}"
            );
        }

        #[tokio::test]
        async fn a_failing_commit_hook_fails_the_task_and_keeps_the_changes() {
            let chain = Chain::new(1).await;
            let id = chain.start(0, &chain.base).await;
            chain
                .repo
                .write(".git/hooks/pre-commit", "#!/bin/sh\necho 'lint says no' >&2\nexit 1\n");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let hook = chain.repo.path().join(".git/hooks/pre-commit");
                std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            chain.repo.write("src/t1.rs", "agent work\n");

            chain.finish(&id, verdict("done", "pass", "ok")).await;

            assert_eq!(chain.head(), chain.base);
            assert!(chain.status().contains("src/t1.rs"), "{}", chain.status());
            let task = chain.task(&id).await;
            assert_eq!(task.status, TaskStatus::Failed);
            let error = task.error.unwrap();
            assert!(error.starts_with("Commit failed: ") && error.contains("lint says no"), "{error}");
        }

        #[tokio::test]
        async fn a_branch_switched_during_the_commit_fails_the_task_with_wrong_branch() {
            let chain = Chain::new(1).await;
            let id = chain.start(0, &chain.base).await;
            chain.repo.hook("pre-commit", "git symbolic-ref HEAD refs/heads/main\n");
            chain.repo.write("src/t1.rs", "agent work\n");

            chain.finish(&id, verdict("done", "pass", "ok")).await;

            assert_eq!(chain.repo.git(&["rev-parse", "main"]), chain.base);
            assert_eq!(chain.repo.git(&["rev-parse", SPEC_BRANCH]), chain.base);
            assert!(chain.status().contains("src/t1.rs"), "{}", chain.status());
            let task = chain.task(&id).await;
            assert_eq!(task.status, TaskStatus::Failed);
            let expected = format!("The checkout is on main. Switch to {SPEC_BRANCH} first.");
            assert_eq!(task.error.as_deref(), Some(expected.as_str()));
            assert_eq!(task.commit_sha, None);
        }

        #[tokio::test]
        async fn nothing_is_committed_without_the_commit_to_build_on() {
            let chain = Chain::new(1).await;
            chain.repo.write("src/t1.rs", "agent work\n");
            let ctx = ChainContext {
                repo: chain.repo.path().to_path_buf(),
                branch: SPEC_BRANCH.into(),
                spec_base: chain.base.clone(),
                card_tip: None,
            };

            let refused = commit_on_branch(&ctx, None, "Review changes", "card", &Arc::new(SSEEmitter::new())).await;

            assert_eq!(refused, Err(NO_EXPECTED_HEAD.to_string()));
            assert_eq!(chain.head(), chain.base);
            assert_eq!(chain.status(), "?? src/t1.rs", "not even staged");
        }

        #[tokio::test]
        async fn a_spec_task_without_a_local_checkout_fails() {
            let chain = Chain::new(1).await;
            let id = chain.start(0, &chain.base).await;
            chain
                .db
                .call(|conn| {
                    conn.execute(
                        "UPDATE repositories SET url = 'https://example.com/acme/app.git' WHERE id = 'repo-1'",
                        [],
                    )?;
                    Ok(())
                })
                .await
                .unwrap();
            chain.repo.write("src/t1.rs", "agent work\n");

            chain.finish(&id, verdict("done", "pass", "ok")).await;

            assert_eq!(chain.head(), chain.base);
            let task = chain.task(&id).await;
            assert_eq!(task.status, TaskStatus::Failed);
            assert_eq!(task.error.as_deref(), Some("The repository has no local checkout"));
        }

        // ------------------------------------------- PR card: verification

        #[tokio::test]
        async fn a_verification_run_stores_the_verdict_and_dirty_files() {
            let chain = Chain::new(2).await;
            let (card_id, tip) = chain.verifying_card().await;
            chain.repo.write("build/out.txt", "artifact\n");

            let (events, changes) = chain.finish(&card_id, verdict("done", "pass", "All checks pass.")).await;

            assert_eq!(chain.head(), tip, "the verification never commits");
            let card = chain.task(&card_id).await;
            assert_eq!(card.status, TaskStatus::AwaitingReview);
            assert_eq!(
                card.verification,
                Some(SpecPrVerification {
                    result: "done".into(),
                    tests: "pass".into(),
                    notes: "All checks pass.".into(),
                    dirty_files: vec!["build/out.txt".into()],
                })
            );
            assert_eq!(card.error, None);
            // The whole spec branch, between commits: never the working tree.
            assert_eq!(changed_paths(card.changes_data.as_deref()), vec!["src/t1.rs", "src/t2.rs"]);
            assert_eq!(chain.spec().await.status, SpecStatus::Ready);
            assert_eq!(
                events_of(&events, SSEEventType::Status),
                vec![&json!({ "status": "awaiting_review" })]
            );
            assert!(events_of(&events, SSEEventType::Error).is_empty());
            chain.assert_spec_changed(&changes);
        }

        #[tokio::test]
        async fn a_verification_run_without_a_usable_report_is_recorded_as_blocked() {
            let cases: Vec<(Result<AgentRunResult, AppError>, &str)> = vec![
                (
                    success("Checks done."),
                    "The agent's report was missing or invalid: missing TASK_RESULT block",
                ),
                (runner_failed("Agent was cancelled"), "Agent was cancelled"),
            ];
            for (result, reason) in cases {
                let chain = Chain::new(1).await;
                let (card_id, tip) = chain.verifying_card().await;

                chain.finish(&card_id, result).await;

                assert_eq!(chain.head(), tip);
                let card = chain.task(&card_id).await;
                assert_eq!(card.status, TaskStatus::AwaitingReview, "{reason}");
                assert_eq!(
                    card.verification,
                    Some(SpecPrVerification {
                        result: "blocked".into(),
                        tests: "n/a".into(),
                        notes: reason.into(),
                        dirty_files: vec![],
                    })
                );
                assert_eq!(changed_paths(card.changes_data.as_deref()), vec!["src/t1.rs"]);
                assert_eq!(chain.spec().await.status, SpecStatus::Ready, "{reason}");
            }
        }

        #[tokio::test]
        async fn a_verification_run_notes_a_branch_that_moved() {
            let chain = Chain::new(1).await;
            let (card_id, _) = chain.verifying_card().await;
            chain.repo.write("fix.txt", "the user's fix\n");
            let moved = chain.repo.commit("User commit during the checks");

            chain.finish(&card_id, verdict("done", "pass", "All good.")).await;

            assert_eq!(chain.head(), moved);
            let card = chain.task(&card_id).await;
            assert_eq!(card.status, TaskStatus::AwaitingReview);
            let verification = card.verification.unwrap();
            assert_eq!(verification.result, "done");
            assert_eq!(verification.notes, "All good. The branch moved during the checks.");
            // The diff is the branch as it is now.
            assert_eq!(changed_paths(card.changes_data.as_deref()), vec!["fix.txt", "src/t1.rs"]);
        }

        // ------------------------------------------- PR card: changes run

        #[tokio::test]
        async fn a_changes_run_commits_review_changes_and_returns_to_review() {
            let chain = Chain::new(1).await;
            let (card_id, tip) = chain.reviewing_card("  Rename the greeting to hello  \nKeep the tests.").await;
            chain.repo.write("src/t1.rs", "hello\n");

            let (events, changes) = chain.finish(&card_id, verdict("done", "pass", "Renamed.")).await;

            let sha = chain.head();
            assert_eq!(chain.repo.git(&["rev-parse", "HEAD^"]), tip);
            assert_eq!(
                chain.repo.git(&["log", "-1", "--format=%s|%an"]),
                "Review changes: Rename the greeting to hello|Agent Board"
            );
            assert_eq!(chain.status(), "");
            let card = chain.task(&card_id).await;
            assert_eq!(card.status, TaskStatus::AwaitingReview);
            assert_eq!(card.commit_sha.as_deref(), Some(sha.as_str()));
            assert_eq!(card.error, None);
            assert_eq!(card.verification, Some(passed_checks()), "the checks stay as they were");
            let data: Value = serde_json::from_str(card.changes_data.as_deref().unwrap()).unwrap();
            assert_eq!(data["files"][0]["path"], "src/t1.rs");
            assert_eq!(data["files"][0]["oldContent"], "", "diffed from the spec's base");
            assert_eq!(data["files"][0]["newContent"], "hello\n");
            assert_eq!(chain.spec().await.status, SpecStatus::Ready);
            assert_eq!(
                events_of(&events, SSEEventType::Status),
                vec![&json!({ "status": "awaiting_review" })]
            );
            assert!(events_of(&events, SSEEventType::Error).is_empty());
            chain.assert_spec_changed(&changes);
        }

        #[tokio::test]
        async fn a_failed_changes_run_returns_to_review_with_the_error_and_no_commit() {
            let chain = Chain::new(1).await;
            let (card_id, tip) = chain.reviewing_card("Rename it").await;
            chain.repo.write("src/t1.rs", "partial\n");

            let (events, changes) = chain.finish(&card_id, verdict("blocked", "n/a", "Unclear request.")).await;

            assert_eq!(chain.head(), tip);
            assert!(chain.status().contains("src/t1.rs"), "the change stays");
            let card = chain.task(&card_id).await;
            assert_eq!(card.status, TaskStatus::AwaitingReview);
            let expected = "The agent did not finish the task: Unclear request.";
            assert_eq!(card.error.as_deref(), Some(expected));
            assert_eq!(card.commit_sha, None);
            assert_eq!(card.verification, Some(passed_checks()));
            assert_eq!(chain.spec().await.status, SpecStatus::Ready);
            assert_eq!(events_of(&events, SSEEventType::Error), vec![&json!({ "message": expected })]);
            assert_eq!(
                events_of(&events, SSEEventType::Status),
                vec![&json!({ "status": "awaiting_review" })]
            );
            chain.assert_spec_changed(&changes);
        }

        #[tokio::test]
        async fn a_changes_run_on_another_branch_returns_to_review_with_wrong_branch() {
            let chain = Chain::new(1).await;
            let (card_id, tip) = chain.reviewing_card("Rename it").await;
            chain.repo.write("other.txt", "agent work\n");
            chain.repo.git(&["switch", "-q", "main"]);

            chain.finish(&card_id, verdict("done", "pass", "Renamed.")).await;

            assert_eq!(chain.repo.git(&["rev-parse", SPEC_BRANCH]), tip);
            assert_eq!(chain.repo.git(&["rev-parse", "main"]), chain.base);
            let card = chain.task(&card_id).await;
            assert_eq!(card.status, TaskStatus::AwaitingReview);
            let error = card.error.unwrap();
            assert!(error.starts_with("The checkout is on ") && error.contains(SPEC_BRANCH), "{error}");
        }

        // ------------------------------------------- PR card: its tip

        /// A reviewing card whose first change request was committed, now
        /// `coding` for a second one. Returns its id and the first change's
        /// commit (the card's tip).
        async fn changed_card(chain: &Chain) -> (String, String) {
            let (card_id, _) = chain.reviewing_card("First change").await;
            chain.repo.write("src/t1.rs", "first\n");
            chain.finish(&card_id, verdict("done", "pass", "First.")).await;
            let first = chain.head();
            assert_eq!(chain.task(&card_id).await.commit_sha.as_deref(), Some(first.as_str()));
            let id = card_id.clone();
            chain
                .db
                .call(move |conn| spec_chain_service::begin_pr_changes(conn, &id, "Second change", None))
                .await
                .unwrap();
            (card_id, first)
        }

        #[tokio::test]
        async fn a_second_changes_run_is_committed_on_the_cards_last_commit() {
            let chain = Chain::new(1).await;
            let (card_id, first) = changed_card(&chain).await;
            chain.repo.write("src/t1.rs", "second\n");

            chain.finish(&card_id, verdict("done", "pass", "Second.")).await;

            let sha = chain.head();
            assert_eq!(chain.repo.git(&["rev-parse", "HEAD^"]), first);
            assert_eq!(chain.repo.git(&["log", "-1", "--format=%s"]), "Review changes: Second change");
            let card = chain.task(&card_id).await;
            assert_eq!((card.status, card.error), (TaskStatus::AwaitingReview, None));
            assert_eq!(card.commit_sha.as_deref(), Some(sha.as_str()));
        }

        #[tokio::test]
        async fn a_changes_run_after_a_commit_by_hand_returns_to_review_with_head_moved() {
            let chain = Chain::new(1).await;
            let (card_id, tip) = chain.reviewing_card("Rename it").await;
            chain.repo.write("hand.txt", "not reviewed by agent-board\n");
            let by_hand = chain.repo.commit("By hand");
            chain.repo.write("src/t1.rs", "agent work\n");

            let (events, _) = chain.finish(&card_id, verdict("done", "pass", "Renamed.")).await;

            assert_eq!(chain.head(), by_hand, "nothing else is committed");
            assert_eq!(chain.status(), "M src/t1.rs", "the agent's change stays");
            let card = chain.task(&card_id).await;
            assert_eq!(card.status, TaskStatus::AwaitingReview);
            assert_eq!(card.commit_sha, None);
            let expected = format!(
                "The spec branch moved outside agent-board (expected {}, found {}). Nothing was committed.",
                &tip[..7],
                &by_hand[..7]
            );
            assert_eq!(card.error.as_deref(), Some(expected.as_str()));
            assert_eq!(events_of(&events, SSEEventType::Error), vec![&json!({ "message": expected })]);
        }

        // ------------------------------------------------ user cancel

        #[tokio::test]
        async fn a_run_the_user_canceled_cancels_the_spec_task_without_committing() {
            let chain = Chain::new(2).await;
            let id = chain.start(0, &chain.base).await;
            chain.repo.write("src/t1.rs", "partial\n");

            // Even a run that reports success: the user stopped it.
            let (events, changes) = chain.finish_canceled(&id, verdict("done", "pass", "ok")).await;

            assert_eq!(chain.head(), chain.base);
            assert_eq!(chain.status(), "?? src/t1.rs", "the changes stay");
            let task = chain.task(&id).await;
            assert_eq!(task.status, TaskStatus::Canceled);
            assert_eq!(task.error.as_deref(), Some(spec_chain_service::RUN_CANCELED));
            assert_eq!(task.commit_sha, None);
            assert_eq!(
                events_of(&events, SSEEventType::Error),
                vec![&json!({ "message": spec_chain_service::RUN_CANCELED })]
            );
            assert_eq!(events_of(&events, SSEEventType::Status), vec![&json!({ "status": "canceled" })]);
            chain.assert_spec_changed(&changes);
            assert_eq!(chain.task(&chain.tasks[1].id).await.status, TaskStatus::Draft);
        }

        #[tokio::test]
        async fn a_verification_the_user_canceled_is_recorded_as_blocked() {
            let chain = Chain::new(1).await;
            let (card_id, tip) = chain.verifying_card().await;
            chain.repo.write("build/out.txt", "artifact\n");

            let (events, changes) =
                chain.finish_canceled(&card_id, runner_failed("Agent was cancelled")).await;

            assert_eq!(chain.head(), tip);
            let card = chain.task(&card_id).await;
            assert_eq!(card.status, TaskStatus::AwaitingReview);
            assert_eq!(
                card.verification,
                Some(SpecPrVerification {
                    result: "blocked".into(),
                    tests: "n/a".into(),
                    notes: spec_chain_service::RUN_CANCELED.into(),
                    dirty_files: vec!["build/out.txt".into()],
                })
            );
            assert_eq!(changed_paths(card.changes_data.as_deref()), vec!["src/t1.rs"]);
            assert_eq!(chain.spec().await.status, SpecStatus::Ready);
            assert_eq!(
                events_of(&events, SSEEventType::Status),
                vec![&json!({ "status": "awaiting_review" })]
            );
            chain.assert_spec_changed(&changes);
        }

        #[tokio::test]
        async fn a_changes_run_the_user_canceled_returns_to_review_without_committing() {
            let chain = Chain::new(1).await;
            let (card_id, tip) = chain.reviewing_card("Rename it").await;
            chain.repo.write("src/t1.rs", "half done\n");

            let (events, changes) = chain.finish_canceled(&card_id, verdict("done", "pass", "Renamed.")).await;

            assert_eq!(chain.head(), tip);
            assert!(chain.status().contains("src/t1.rs"), "the change stays");
            let card = chain.task(&card_id).await;
            assert_eq!(card.status, TaskStatus::AwaitingReview);
            assert_eq!(card.error.as_deref(), Some(spec_chain_service::RUN_CANCELED));
            assert_eq!(card.commit_sha, None);
            assert_eq!(card.verification, Some(passed_checks()));
            assert_eq!(chain.spec().await.status, SpecStatus::Ready);
            assert_eq!(
                events_of(&events, SSEEventType::Error),
                vec![&json!({ "message": spec_chain_service::RUN_CANCELED })]
            );
            assert_eq!(
                events_of(&events, SSEEventType::Status),
                vec![&json!({ "status": "awaiting_review" })]
            );
            chain.assert_spec_changed(&changes);
        }

        // ---------------------------------------------- standard tasks

        #[tokio::test]
        async fn a_standard_task_still_takes_the_standard_path() {
            let chain = Chain::new(1).await;
            chain
                .db
                .call(|conn| {
                    conn.execute(
                        "INSERT INTO tasks (id, title, description, repo_url, repository_id, status)
                         VALUES ('task-std', 't', 'd', 'u', 'repo-1', 'coding')",
                        [],
                    )?;
                    Ok(())
                })
                .await
                .unwrap();

            let (events, changes) = chain
                .finish("task-std", Err(AppError::Internal(anyhow::anyhow!("boom"))))
                .await;

            let task = chain.task("task-std").await;
            assert_eq!(task.status, TaskStatus::Failed);
            assert_eq!(task.error.as_deref(), Some("Internal error: boom"));
            assert_eq!(
                events_of(&events, SSEEventType::Error),
                vec![&json!({ "message": "Internal error: boom" })]
            );
            assert_eq!(events_of(&events, SSEEventType::Status), vec![&json!({ "status": "failed" })]);
            assert!(changes.is_empty(), "no spec to tell: {changes:?}");
            assert_eq!(chain.head(), chain.base);
        }

        /// The raw `status`, `changes_data` and `error` columns of a task.
        async fn raw_row(chain: &Chain, id: &str) -> (String, Option<String>, Option<String>) {
            let id = id.to_string();
            chain
                .db
                .call(move |conn| {
                    Ok(conn.query_row(
                        "SELECT status, changes_data, error FROM tasks WHERE id = ?1",
                        [&id],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    )?)
                })
                .await
                .unwrap()
        }

        #[tokio::test]
        async fn a_chain_task_that_cannot_be_read_is_not_completed_as_a_standard_task() {
            for result in [verdict("done", "pass", "Added greet."), runner_failed("CLI exited with code 1")] {
                let chain = Chain::new(1).await;
                let id = chain.start(0, &chain.base).await;
                chain.repo.write("src/t1.rs", "fn greet() {}\n");
                // The row can't be read back (here: a status no code knows).
                let tid = id.clone();
                chain
                    .db
                    .call(move |conn| {
                        conn.execute("UPDATE tasks SET status = 'unreadable' WHERE id = ?1", [&tid])?;
                        Ok(())
                    })
                    .await
                    .unwrap();

                let (events, changes) = chain.finish(&id, result).await;

                // Nothing is written: no standard outcome, no working-tree
                // diff on the chain row, no commit, no events.
                assert_eq!(raw_row(&chain, &id).await, ("unreadable".to_string(), None, None));
                assert_eq!(chain.head(), chain.base);
                assert_eq!(chain.status(), "?? src/t1.rs");
                assert!(events.is_empty(), "{events:?}");
                assert!(changes.is_empty(), "{changes:?}");
            }
        }
    }
}
