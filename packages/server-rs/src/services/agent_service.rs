use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::RwLock;
use tokio::time::Instant;
use tracing::{error, info, warn};

use crate::agent::sdd_output::{parse_refine_result, RefineResult};
use crate::agent::{AgentEntityContext, APIAgentRunner, APIRunnerOptions, CLIAgentRunner, CLIRunnerOptions};
use crate::db::Database;
use crate::error::AppError;
use crate::models::sdd::SpecStage;
use crate::models::task::TaskStatus;
use crate::models::spec::SpecStatus;
use crate::services::git_service::GitService;
use crate::services::task_service::AgentOutcome;
use crate::services::{task_service, spec_service};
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
        }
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
        let entity_id_bg = entity_id.clone();
        let entity_context_bg = entity_context.clone();

        tokio::spawn(async move {
            let result = match runner_kind {
                RunnerKind::CLI(mut runner) => runner.run(&sse).await,
                RunnerKind::API(mut runner) => runner.run(&sse).await,
            };

            match &entity_context_bg {
                AgentEntityContext::Task { task_id } => {
                    handle_task_completion(&result, task_id, &workspace_path, &sse, &db).await;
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
        });

        info!(
            entity_id = %entity_id,
            entity_type = entity_context.entity_type(),
            timeout_at = ?timeout_at,
            "Agent started successfully"
        );

        Ok(())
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

/// Handles completion of a task agent run.
///
/// The final status is written with a guarded UPDATE that never overwrites a
/// `canceled` task. When the user canceled (or deleted) the task first, the
/// run's outcome is dropped: no DB write, no SSE events, no failure log.
async fn handle_task_completion(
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
/// A successful run of a spec in stage `refine` is one Q&A turn: its output
/// must end with a `REFINE_STATE` block (see [`handle_refine_success`]). Runs
/// in other stages, and failed runs, are handled as before.
async fn handle_spec_completion(
    result: &Result<crate::agent::AgentRunResult, AppError>,
    spec_id: &str,
    sse: &Arc<SSEEmitter>,
    db: &Option<Database>,
) {
    match result {
        Ok(res) if res.success => {
            info!(spec_id = %spec_id, "Spec agent completed successfully");
            if spec_stage(db, spec_id).await == Some(SpecStage::Refine) {
                handle_refine_success(res, spec_id, sse, db).await;
                return;
            }

            let spec_content = res
                .summary
                .as_deref()
                .and_then(extract_spec_from_output)
                .or_else(|| res.summary.clone());

            if !record_spec_outcome(db, spec_id, SpecStatus::Ready, spec_content, None).await {
                return;
            }

            sse.emit_status(spec_id, "ready").await;
            sse.emit_complete(spec_id, None, res.summary.as_deref()).await;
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

/// The stage of a spec, or `None` when there is no database or the spec
/// cannot be read (e.g. it was deleted mid-run; the default path then finds
/// no row to update and emits nothing).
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

/// The text a refine turn's block is parsed from: the agent's whole final
/// text, or the summary when the runner gave none (the summary can be cut to
/// the last lines, which may drop the block's markers).
fn refine_output(res: &crate::agent::AgentRunResult) -> Option<&str> {
    res.final_text.as_deref().or(res.summary.as_deref())
}

/// Finishes one refine turn: stores the agent's question or proposed brief
/// and sets `ready`, or marks the run `failed` with a readable reason when
/// the output has no valid `REFINE_STATE` block, so the user can retry.
async fn handle_refine_success(
    res: &crate::agent::AgentRunResult,
    spec_id: &str,
    sse: &Arc<SSEEmitter>,
    db: &Option<Database>,
) {
    match refine_outcome(refine_output(res)) {
        Ok(outcome) => {
            if !record_refine_result(db, spec_id, outcome).await {
                return;
            }
            sse.emit_status(spec_id, "ready").await;
            sse.emit_complete(spec_id, None, res.summary.as_deref()).await;
        }
        Err(reason) => {
            let err = format!("Refine output was invalid: {reason}");
            if !record_spec_outcome(db, spec_id, SpecStatus::Failed, None, Some(err.clone())).await {
                return;
            }
            warn!(spec_id = %spec_id, error = %err, "Refine run failed");

            sse.emit_error(spec_id, &err).await;
            sse.emit_status(spec_id, "failed").await;
        }
    }
}

/// Stores a refine turn's result. Like [`record_spec_outcome`], returns
/// `false` when the user cancelled (or deleted) the spec first, so the caller
/// emits nothing, and `true` when the write fails, so the events still go out.
async fn record_refine_result(db: &Option<Database>, spec_id: &str, outcome: RefineResult) -> bool {
    let Some(db) = db else { return true };
    let id = spec_id.to_string();
    match db
        .call(move |conn| spec_service::apply_refine_result(conn, &id, &outcome))
        .await
    {
        Ok(spec) if spec.status == SpecStatus::Cancelled => {
            info!(spec_id = %spec_id, "Spec was cancelled, ignoring refine result");
            false
        }
        Ok(_) => true,
        Err(AppError::NotFound(_)) => {
            info!(spec_id = %spec_id, "Spec was deleted, ignoring refine result");
            false
        }
        Err(e) => {
            error!(spec_id = %spec_id, error = %e, "Failed to store the refine result");
            true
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

/// Extracts the markdown spec from the prompt-mandated delimiters.
fn extract_spec_from_output(output: &str) -> Option<String> {
    let start_marker = "---SPEC_START---";
    let end_marker = "---SPEC_END---";
    let start_idx = output.find(start_marker)?;
    let content_start = start_idx + start_marker.len();
    let end_idx = output[content_start..].find(end_marker)?;
    let spec = output[content_start..content_start + end_idx].trim();
    if spec.is_empty() {
        None
    } else {
        Some(spec.to_string())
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
    fn refine_output_prefers_the_final_text_over_the_summary() {
        let mut res = success("last lines only").unwrap();
        assert_eq!(refine_output(&res), Some("last lines only"));
        res.final_text = Some(QUESTION_OUTPUT.to_string());
        assert_eq!(refine_output(&res), Some(QUESTION_OUTPUT));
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

    #[tokio::test]
    async fn completion_outside_refine_keeps_writing_the_draft() {
        let (db, spec_id) = db_with_generating_spec(SpecStage::Generate).await;
        let sse = Arc::new(SSEEmitter::new());

        handle_spec_completion(
            &success("---SPEC_START---\n# Spec\n---SPEC_END---"),
            &spec_id,
            &sse,
            &Some(db.clone()),
        )
        .await;

        let spec = load(&db, &spec_id).await;
        assert_eq!(spec.status, SpecStatus::Ready);
        assert_eq!(spec.draft_spec.as_deref(), Some("# Spec"));
        assert!(spec.refine_messages.is_empty());
    }
}
