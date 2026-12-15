use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

use crate::error::AppError;
use crate::utils::SSEEmitter;

use super::agent_job;
use super::parsers;
use super::types::{AgentRunResult, AgentType, CLICommand, CLIRunnerOptions};

/// Silence timeout: warn if no stdout output after this duration.
const SILENCE_TIMEOUT: Duration = Duration::from_secs(30);

/// Maximum silence before considering the agent stuck (5 minutes): no line
/// on stdout or stderr for this long kills the process.
const MAX_SILENCE: Duration = Duration::from_secs(300);

/// Hard cap on the total runtime of one CLI run (60 minutes), even while the
/// agent keeps producing output.
const MAX_RUNTIME: Duration = Duration::from_secs(60 * 60);

/// When a CLI process last wrote a non-empty line to stdout or stderr.
/// Shared between the reader tasks and the silence timeout.
#[derive(Clone)]
struct ActivityTracker(Arc<std::sync::Mutex<tokio::time::Instant>>);

impl ActivityTracker {
    fn new() -> Self {
        Self(Arc::new(std::sync::Mutex::new(tokio::time::Instant::now())))
    }

    /// Records activity now.
    fn touch(&self) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = tokio::time::Instant::now();
    }

    fn last(&self) -> tokio::time::Instant {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Resolves once `max_silence` has passed with no recorded activity.
///
/// Sleeps until `last_activity + max_silence`, then re-checks: activity in the
/// meantime moves the deadline forward instead of firing.
async fn wait_for_silence(activity: &ActivityTracker, max_silence: Duration) {
    loop {
        let deadline = activity.last() + max_silence;
        if tokio::time::Instant::now() >= deadline {
            return;
        }
        tokio::time::sleep_until(deadline).await;
    }
}

/// Auth/subscription error rules keyed by agent type.
struct AuthErrorRule {
    pattern: regex_lite::Regex,
    message: &'static str,
    help_url: &'static str,
}

/// Returns the set of auth error rules for each agent type.
fn get_auth_error_rules() -> HashMap<&'static str, Vec<AuthErrorRule>> {
    let mut rules = HashMap::new();

    rules.insert(
        "copilot",
        vec![AuthErrorRule {
            pattern: regex_lite::Regex::new(
                r"(?i)Access denied by policy|subscription does not include|policies have not been enabled|organization has restricted",
            )
            .unwrap(),
            message: "Your GitHub Copilot subscription may have expired or the CLI feature is not enabled in your account/organization settings.",
            help_url: "https://github.com/settings/copilot",
        }],
    );

    rules.insert(
        "claude-code",
        vec![AuthErrorRule {
            pattern: regex_lite::Regex::new(
                r"(?i)invalid.{0,10}api.?key|authentication.{0,10}(failed|error)|unauthorized|credit balance is too low",
            )
            .unwrap(),
            message: "Your Anthropic API key may be invalid, expired, or your account may have insufficient credits.",
            help_url: "https://console.anthropic.com/settings/keys",
        }],
    );

    rules.insert(
        "codex",
        vec![AuthErrorRule {
            pattern: regex_lite::Regex::new(
                r"(?i)invalid.{0,10}api.?key|authentication.{0,10}(failed|error)|unauthorized|exceeded.{0,10}quota",
            )
            .unwrap(),
            message: "Your OpenAI API key may be invalid or your subscription may have expired.",
            help_url: "https://platform.openai.com/api-keys",
        }],
    );

    // "gemini" runs Antigravity CLI (agy).
    rules.insert(
        "gemini",
        vec![
            AuthErrorRule {
                pattern: regex_lite::Regex::new(
                    r"(?i)not (signed|logged) in|agy login|authentication.{0,10}(failed|error|required)|unauthorized",
                )
                .unwrap(),
                message: "Antigravity CLI is not signed in. Run `agy login` (or set GEMINI_API_KEY) and try again.",
                help_url: "https://antigravity.google/docs/cli/",
            },
            AuthErrorRule {
                pattern: regex_lite::Regex::new(
                    r"(?i)api.?key.{0,10}not valid|PERMISSION_DENIED|RESOURCE_EXHAUSTED|exhausted your quota|usage limit reached",
                )
                .unwrap(),
                message: "Antigravity CLI was refused: the Gemini API key may be invalid or the model quota is used up. Check `agy usage`.",
                help_url: "https://antigravity.google/docs/cli/",
            },
        ],
    );

    rules
}

/// Checks accumulated stderr lines for known auth/subscription error patterns.
fn detect_auth_error(agent_type: &str, stderr_lines: &[String]) -> Option<(String, String)> {
    let rules = get_auth_error_rules();
    let Some(agent_rules) = rules.get(agent_type) else {
        return None;
    };

    let full_stderr = stderr_lines.join("\n");
    for rule in agent_rules {
        if rule.pattern.is_match(&full_stderr) {
            return Some((
                rule.message.to_string(),
                rule.help_url.to_string(),
            ));
        }
    }

    None
}

/// Builds the spawn command for a specific CLI agent type.
///
/// Each agent type has its own command-line interface and flags.
/// `model` and `effort` must already be validated
/// (see `utils::agent_validation`); `None` means "don't pass the flag".
///
/// `plan_only` runs (spec stages) must not change the repository, and each
/// CLI enforces that through its own flags, not only through the prompt.
/// `read_dirs` are extra directories such a run may read (e.g. the spec's
/// attachments); they are ignored when `plan_only` is false, so task runs
/// build exactly the command they always did.
pub fn build_cli_command(
    agent_type: &AgentType,
    prompt: &str,
    model: Option<&str>,
    effort: Option<&str>,
    plan_only: bool,
    read_dirs: &[String],
) -> CLICommand {
    match agent_type {
        AgentType::ClaudeCode => {
            // Claude Code: prompt is sent via stdin to avoid Windows command-line issues
            let allowed_tools = if plan_only {
                "Read,Grep,Glob"
            } else {
                // PowerShell is its other shell tool on Windows: without it here, a
                // compound command waits for an approval that nobody can give.
                "Read,Edit,Bash,PowerShell,Write"
            };
            let mut args = vec![
                "-p".to_string(),
                "--output-format".to_string(),
                "stream-json".to_string(),
                "--verbose".to_string(),
                "--allowedTools".to_string(),
                allowed_tools.to_string(),
            ];
            if plan_only {
                // Deny the tools that write or run commands (PowerShell is the
                // shell tool on Windows). Deny rules win over allow rules and
                // permission modes from the user's own settings.
                args.push("--disallowedTools".to_string());
                args.push("Bash,PowerShell,Edit,Write,NotebookEdit".to_string());
                // Only these built-in tools exist in the session (no other
                // code-running tool), and no MCP server from the user's config
                // loads, so a permissive default mode can't reach anything else.
                args.push("--tools".to_string());
                args.push("Read,Grep,Glob".to_string());
                args.push("--strict-mcp-config".to_string());
                // `--add-dir` takes a list: one flag per directory, and the next
                // flag (never a bare value) ends it.
                for dir in read_dirs {
                    args.push("--add-dir".to_string());
                    args.push(dir.clone());
                }
            }
            if let Some(m) = model {
                args.push("--model".to_string());
                args.push(m.to_string());
            }
            if let Some(e) = effort {
                args.push("--effort".to_string());
                args.push(e.to_string());
            }
            CLICommand {
                command: "claude".to_string(),
                args,
                use_stdin: true,
                // Claude Code's `-p` reads stdin until EOF as the entire prompt.
                // We must close stdin so the agent sees EOF and starts processing.
                close_stdin_after_prompt: true,
                stdin_payload: None,
            }
        }

        AgentType::Codex => {
            // Codex: exec subcommand; read-only sandbox for plan-only runs,
            // danger-full-access for task runs. `read_dirs` is not used: codex's
            // `--add-dir` makes a directory writable, which a read-only run must
            // not get, and it has no read-only equivalent.
            let mut args = vec![
                "exec".to_string(),
                "--json".to_string(),
                "--sandbox".to_string(),
                codex_sandbox_mode(plan_only).to_string(),
            ];
            if let Some(m) = model {
                args.push("-m".to_string());
                args.push(m.to_string());
            }
            if let Some(e) = effort {
                // `-c` values are parsed as TOML; a bare word falls back to a
                // literal string, so no quoting is needed.
                args.push("-c".to_string());
                args.push(format!("model_reasoning_effort={e}"));
            }
            args.push(prompt.to_string());
            CLICommand {
                command: "codex".to_string(),
                args,
                use_stdin: false,
                close_stdin_after_prompt: false,
                stdin_payload: None,
            }
        }

        AgentType::Gemini => {
            // "Gemini" runs Antigravity CLI (`agy`, a native binary). agy's `-p`
            // does not read stdin and a long prompt may not fit on a Windows
            // command line, so the prompt goes in as one stream-json message on
            // stdin. Closing stdin ends the session after that turn.
            //
            // agy encodes effort in the model slug (`gemini-4-neon-high`); with
            // no model, agy uses its own configured model and effort.
            let mut args = vec![
                "--input-format".to_string(),
                "stream-json".to_string(),
                "--output-format".to_string(),
                "stream-json".to_string(),
            ];
            if plan_only {
                // Extra directories a read-only run may read, added to agy's
                // workspace (edits stay soft-denied, see below).
                for dir in read_dirs {
                    args.push("--add-dir".to_string());
                    args.push(dir.clone());
                }
            } else {
                // Without it, headless agy soft-denies edits and risky commands,
                // which is what the read-only (plan_only) runs want.
                args.push("--dangerously-skip-permissions".to_string());
            }
            if let Some(m) = model {
                args.push("--model".to_string());
                args.push(super::agy::agy_model_slug(m, effort));
            }
            CLICommand {
                command: "agy".to_string(),
                args,
                use_stdin: true,
                close_stdin_after_prompt: true,
                stdin_payload: Some(super::agy::agy_stdin_message(prompt)),
            }
        }

        AgentType::Copilot => {
            // Copilot: prompt via stdin with empty -p flag
            let mut args = vec!["-p".to_string(), String::new()];
            if plan_only {
                // No --yolo: it also allows every path and URL. Non-interactive
                // mode needs --allow-all-tools, and deny rules take precedence
                // over it, so no shell command and no file-writing tool runs.
                // The built-in GitHub MCP server is off so its tools are not
                // auto-approved either.
                args.extend([
                    "--allow-all-tools".to_string(),
                    "--deny-tool".to_string(),
                    "shell".to_string(),
                    "--deny-tool".to_string(),
                    "write".to_string(),
                    "--disable-builtin-mcps".to_string(),
                ]);
                for dir in read_dirs {
                    args.push("--add-dir".to_string());
                    args.push(dir.clone());
                }
            } else {
                args.push("--yolo".to_string());
            }
            args.push("--no-ask-user".to_string());
            if let Some(m) = model {
                args.push("--model".to_string());
                args.push(m.to_string());
            }
            if let Some(e) = effort {
                args.push("--effort".to_string());
                args.push(e.to_string());
            }
            CLICommand {
                command: "copilot".to_string(),
                args,
                use_stdin: true,
                // Copilot uses `-p ""` as a placeholder; stdin stays open for
                // interactive feedback.
                close_stdin_after_prompt: false,
                stdin_payload: None,
            }
        }

        // MiniMax is API-based — it uses APIAgentRunner, not CLI commands.
        AgentType::MiniMax => unreachable!("MiniMax is API-based, not CLI"),
    }
}

/// Codex sandbox policy: `read-only` for plan-only runs (spec stages),
/// `danger-full-access` for task runs. Both the direct arguments and the
/// Windows PowerShell command line use it.
fn codex_sandbox_mode(plan_only: bool) -> &'static str {
    if plan_only {
        "read-only"
    } else {
        "danger-full-access"
    }
}

/// The PowerShell pipeline that runs Codex on Windows, with the prompt in `$p`.
/// Values are validated, but `'` is still escaped to `''` so they can never
/// break out of the PowerShell single-quoted strings.
#[cfg_attr(not(windows), allow(dead_code))]
fn codex_windows_inner_cmd(plan_only: bool, model: Option<&str>, effort: Option<&str>) -> String {
    let sandbox = codex_sandbox_mode(plan_only);
    let model_arg = model
        .map(|m| format!("-m '{}' ", m.replace('\'', "''")))
        .unwrap_or_default();
    let effort_arg = effort
        .map(|e| format!("-c 'model_reasoning_effort={}' ", e.replace('\'', "''")))
        .unwrap_or_default();
    format!("$p | & codex exec --json --sandbox {sandbox} {model_arg}{effort_arg}-")
}

/// The `cmd /C` line that runs Copilot on Windows (its npm shim is a `.cmd`),
/// plus the `--add-dir` values left out of it.
///
/// The whole line goes to cmd.exe as one argument, so Rust escapes the inner
/// quotes as `\"` and the shim's Node process reads them literally: a quoted
/// path with a space arrives split in two. A dir whose path has a space, a
/// quote or a cmd.exe special character is therefore left out (flag and
/// value) instead of being passed broken. Every other argument is joined
/// exactly as before, so task runs (which have no `--add-dir`) get the same
/// line, `-p ""` included.
#[cfg_attr(not(windows), allow(dead_code))]
fn copilot_windows_cmd_line(command: &str, args: &[String]) -> (String, Vec<String>) {
    fn safe_for_cmd_line(value: &str) -> bool {
        !value.contains([' ', '"', '&', '|', '<', '>', '^', '%'])
    }

    let mut kept: Vec<String> = Vec::with_capacity(args.len());
    let mut skipped = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--add-dir" {
            if let Some(dir) = args.get(i + 1).filter(|d| !safe_for_cmd_line(d)) {
                skipped.push(dir.clone());
                i += 2;
                continue;
            }
        }
        let a = &args[i];
        kept.push(if a.is_empty() || a.contains(' ') {
            format!("\"{}\"", a)
        } else {
            a.clone()
        });
        i += 1;
    }
    (format!("{} {}", command, kept.join(" ")), skipped)
}

/// Kills a process and all its children.
///
/// On Windows, uses `taskkill /F /T /PID`. On Unix, sends SIGKILL to the
/// process group.
pub fn kill_process_tree(pid: u32) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }

    #[cfg(unix)]
    {
        // Send SIGKILL to the entire process group
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
}

/// CLI-based agent runner that spawns coding CLIs (Claude Code, Codex, Gemini, Copilot)
/// as child processes, parses their output, and manages their lifecycle.
pub struct CLIAgentRunner {
    options: CLIRunnerOptions,
    feedback_tx: mpsc::Sender<String>,
    feedback_rx: Option<mpsc::Receiver<String>>,
    cancel_token: CancellationToken,
    is_running: Arc<AtomicBool>,
    /// Accumulated raw output for summary extraction.
    output: Arc<tokio::sync::Mutex<String>>,
}

impl CLIAgentRunner {
    /// Creates a new CLI agent runner.
    pub fn new(options: CLIRunnerOptions) -> Self {
        let (feedback_tx, feedback_rx) = mpsc::channel(32);

        info!(
            task_id = %options.entity_id,
            agent_type = %options.agent_type,
            cwd = %options.cwd.display(),
            "CLIAgentRunner initialized"
        );

        Self {
            options,
            feedback_tx,
            feedback_rx: Some(feedback_rx),
            cancel_token: CancellationToken::new(),
            is_running: Arc::new(AtomicBool::new(false)),
            output: Arc::new(tokio::sync::Mutex::new(String::new())),
        }
    }

    /// Returns a clone of the cancellation token for external cancellation.
    pub fn cancel_token(&self) -> CancellationToken {
        self.cancel_token.clone()
    }

    /// Returns a clone of the feedback sender channel.
    pub fn feedback_sender(&self) -> mpsc::Sender<String> {
        self.feedback_tx.clone()
    }

    /// Runs the CLI agent to completion.
    ///
    /// Spawns the child process, monitors stdout/stderr, handles feedback delivery,
    /// and returns the result when the process exits or is cancelled.
    pub async fn run(&mut self, sse_emitter: &SSEEmitter) -> Result<AgentRunResult, AppError> {
        if self.is_running.load(Ordering::SeqCst) {
            return Ok(AgentRunResult {
                success: false,
                pr_url: None,
                error: Some("Agent is already running".to_string()),
                summary: None,
                changes_data: None,
                final_text: None,
            });
        }

        self.is_running.store(true, Ordering::SeqCst);

        let result = self.spawn_and_monitor(sse_emitter).await;

        self.is_running.store(false, Ordering::SeqCst);

        result
    }

    /// Sends feedback to the running CLI process via the feedback channel.
    pub fn send_feedback(&self, message: String) {
        let tx = self.feedback_tx.clone();
        tokio::spawn(async move {
            if let Err(e) = tx.send(message).await {
                warn!("Failed to send feedback: {e}");
            }
        });
    }

    /// Cancels the agent execution.
    pub fn cancel(&self) {
        self.cancel_token.cancel();
        info!(task_id = %self.options.entity_id, "Agent cancellation requested");
    }

    /// Returns whether the agent is currently running.
    pub fn is_running(&self) -> bool {
        self.is_running.load(Ordering::SeqCst)
    }

    /// Spawns the CLI process and monitors it until completion.
    async fn spawn_and_monitor(
        &mut self,
        sse_emitter: &SSEEmitter,
    ) -> Result<AgentRunResult, AppError> {
        // Defense in depth: model/effort end up inside shell command strings on
        // Windows (PowerShell for Codex, cmd /C for Copilot). Refuse to
        // spawn anything if they don't pass validation.
        if let Err(e) = crate::utils::agent_validation::validate_agent_config(
            self.options.model.as_deref(),
            self.options.effort.as_deref(),
        ) {
            error!(
                task_id = %self.options.entity_id,
                error = %e,
                "Refusing to spawn CLI agent with invalid model/effort"
            );
            return Err(e);
        }

        let read_dirs: Vec<String> = self
            .options
            .read_dirs
            .iter()
            .map(|d| d.to_string_lossy().into_owned())
            .collect();
        let cli_command = build_cli_command(
            &self.options.agent_type,
            &self.options.prompt,
            self.options.model.as_deref(),
            self.options.effort.as_deref(),
            self.options.plan_only,
            &read_dirs,
        );

        info!(
            task_id = %self.options.entity_id,
            command = %cli_command.command,
            args_count = cli_command.args.len(),
            prompt_length = self.options.prompt.len(),
            use_stdin = cli_command.use_stdin,
            "Spawning CLI process"
        );

        // On Windows, npm-installed CLIs (codex, copilot) are .cmd wrappers
        // that need special shell handling. Claude Code and agy are native .exe
        // files and work directly.
        //
        // For Codex on Windows, cmd.exe can't handle multi-line prompts as arguments.
        // Workaround (matching the TS server): write prompt to a temp file and use
        // PowerShell to read it and pipe it via stdin.
        let needs_powershell_workaround = cfg!(windows)
            && self.options.agent_type == AgentType::Codex;
        let needs_shell = cfg!(windows) && cli_command.command == "copilot";

        // Track temp file for cleanup
        let mut prompt_file_path: Option<std::path::PathBuf> = None;

        let mut cmd;

        if needs_powershell_workaround {
            #[cfg(windows)]
            {
                // Write prompt to temp file (avoids cmd.exe arg length/escaping issues)
                let temp_dir = std::env::temp_dir();
                let file_name = format!("agent-prompt-{}.txt", uuid::Uuid::new_v4());
                let prompt_path = temp_dir.join(&file_name);
                if let Err(e) = std::fs::write(&prompt_path, &self.options.prompt) {
                    return Ok(AgentRunResult {
                        success: false,
                        pr_url: None,
                        error: Some(format!("Failed to write prompt temp file: {e}")),
                        summary: None,
                        changes_data: None,
                        final_text: None,
                    });
                }
                prompt_file_path = Some(prompt_path.clone());

                let escaped_path = prompt_path.to_string_lossy().replace('\'', "''");

                // Build inner command: pipe prompt via stdin to codex.
                let inner_cmd = codex_windows_inner_cmd(
                    self.options.plan_only,
                    self.options.model.as_deref(),
                    self.options.effort.as_deref(),
                );
                let ps_command = format!(
                    "$p = [IO.File]::ReadAllText('{}'); {}; exit $LASTEXITCODE",
                    escaped_path, inner_cmd
                );

                cmd = Command::new("powershell.exe");
                cmd.args(["-NoProfile", "-NonInteractive", "-Command", &ps_command])
                    .current_dir(&self.options.cwd)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                // Inherit parent env + overlay custom vars
                cmd.envs(std::env::vars());
                for (key, val) in &self.options.env {
                    cmd.env(key, val);
                }
                cmd.creation_flags(0x0800_0000_u32); // CREATE_NO_WINDOW

                info!(
                    task_id = %self.options.entity_id,
                    "Using PowerShell workaround for Codex on Windows"
                );
            }
            #[cfg(not(windows))]
            {
                // On non-Windows, codex is spawned directly
                cmd = Command::new(&cli_command.command);
                cmd.args(&cli_command.args)
                    .current_dir(&self.options.cwd)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                cmd.envs(std::env::vars());
                for (key, val) in &self.options.env {
                    cmd.env(key, val);
                }
            }
        } else if needs_shell {
            // Copilot: use shell: true equivalent (cmd /C on Windows)
            #[cfg(windows)]
            {
                let (full_cmd, skipped_dirs) =
                    copilot_windows_cmd_line(&cli_command.command, &cli_command.args);
                for dir in &skipped_dirs {
                    warn!(
                        task_id = %self.options.entity_id,
                        dir = %dir,
                        "Not giving Copilot read access to this directory: its path has a space, a quote or a cmd.exe special character, which cmd /C would split or change"
                    );
                }
                cmd = Command::new("cmd");
                cmd.args(["/C", &full_cmd])
                    .current_dir(&self.options.cwd)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                cmd.envs(std::env::vars());
                for (key, val) in &self.options.env {
                    cmd.env(key, val);
                }
                cmd.creation_flags(0x0800_0000_u32); // CREATE_NO_WINDOW
            }
            #[cfg(not(windows))]
            {
                cmd = Command::new(&cli_command.command);
                cmd.args(&cli_command.args)
                    .current_dir(&self.options.cwd)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                cmd.envs(std::env::vars());
                for (key, val) in &self.options.env {
                    cmd.env(key, val);
                }
            }
        } else {
            // Claude Code and agy (native .exe) — direct spawn, no shell wrapper needed
            cmd = Command::new(&cli_command.command);
            cmd.args(&cli_command.args)
                .current_dir(&self.options.cwd)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            // Inherit parent process environment so PATH, API keys, etc. are available
            cmd.envs(std::env::vars());
            for (key, val) in &self.options.env {
                cmd.env(key, val);
            }
            #[cfg(windows)]
            cmd.creation_flags(0x0800_0000_u32); // CREATE_NO_WINDOW
        }

        // Remove CLAUDECODE env var to prevent nested-session detection when
        // the server itself runs inside a Claude Code session (e.g. during dev/testing).
        cmd.env_remove("CLAUDECODE");

        // A normal shutdown of the server drops the run: the CLI goes with it.
        cmd.kill_on_drop(true);

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                error!(
                    task_id = %self.options.entity_id,
                    error = %e,
                    "Failed to spawn CLI process"
                );
                return Ok(AgentRunResult {
                    success: false,
                    pr_url: None,
                    error: Some(format!("Failed to start CLI agent: {e}")),
                    summary: None,
                    changes_data: None,
                    final_text: None,
                });
            }
        };

        agent_job::end_with_server(&child);

        let child_pid = child.id().unwrap_or(0);
        info!(
            task_id = %self.options.entity_id,
            pid = child_pid,
            "CLI process spawned"
        );

        // Write prompt to stdin if needed.
        // For agents that need EOF to start processing (e.g. Claude Code, agy), close stdin.
        // For agents that accept interactive input (Copilot), keep stdin open
        // so the feedback handler can write to it later.
        let stdin_handle: Option<Arc<tokio::sync::Mutex<tokio::process::ChildStdin>>> =
            if cli_command.use_stdin {
                if let Some(mut stdin) = child.stdin.take() {
                    let task_id_stdin = self.options.entity_id.clone();

                    // Write prompt (or the CLI-specific wrapped prompt) followed by newline
                    let payload = cli_command
                        .stdin_payload
                        .as_deref()
                        .unwrap_or(&self.options.prompt);
                    if let Err(e) = stdin.write_all(payload.as_bytes()).await {
                        warn!(task_id = %task_id_stdin, "Failed to write prompt to stdin: {e}");
                    }
                    if let Err(e) = stdin.write_all(b"\n").await {
                        warn!(task_id = %task_id_stdin, "Failed to write newline to stdin: {e}");
                    }
                    if let Err(e) = stdin.flush().await {
                        warn!(task_id = %task_id_stdin, "Failed to flush stdin: {e}");
                    }

                    if cli_command.close_stdin_after_prompt {
                        // Agent reads until EOF (e.g. Claude Code) -- close stdin now
                        if let Err(e) = stdin.shutdown().await {
                            warn!(task_id = %task_id_stdin, "Failed to close stdin: {e}");
                        }
                        None
                    } else {
                        // Keep stdin open for interactive feedback (Copilot)
                        Some(Arc::new(tokio::sync::Mutex::new(stdin)))
                    }
                } else {
                    None
                }
            } else {
                // For agents that don't use stdin (Codex), take and drop it
                let _ = child.stdin.take();
                None
            };

        // Take stdout/stderr handles
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        // Shared state
        let task_id = self.options.entity_id.clone();
        let agent_type = self.options.agent_type.clone();
        let output_buf = Arc::clone(&self.output);
        let cancel = self.cancel_token.clone();

        // Take feedback receiver
        let mut feedback_rx = self.feedback_rx.take();

        // Every non-empty stdout/stderr line counts as activity for the silence
        // timeout, including heartbeat lines (they mean the CLI is alive).
        let activity = ActivityTracker::new();

        // Spawn stdout reader task
        let sse_stdout = sse_emitter.clone();
        let task_id_stdout = task_id.clone();
        let agent_type_stdout = agent_type.clone();
        let output_stdout = Arc::clone(&output_buf);
        let activity_stdout = activity.clone();
        let stdout_handle = tokio::spawn(async move {
            let Some(stdout) = stdout else { return };
            let reader = BufReader::new(stdout);
            let mut lines = reader.lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim().to_string();
                if trimmed.is_empty() {
                    continue;
                }
                activity_stdout.touch();
                {
                    let mut buf = output_stdout.lock().await;
                    buf.push_str(&line);
                    buf.push('\n');
                }
                parsers::parse_output_line(&agent_type_stdout, &trimmed, &sse_stdout, &task_id_stdout).await;
            }
        });

        // Spawn stderr reader task
        let sse_stderr = sse_emitter.clone();
        let task_id_stderr = task_id.clone();
        let activity_stderr = activity.clone();
        let stderr_handle = tokio::spawn(async move {
            let mut collected_lines = Vec::new();
            let Some(stderr) = stderr else {
                return collected_lines;
            };
            let reader = BufReader::new(stderr);
            let mut lines = reader.lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim().to_string();
                if !trimmed.is_empty() {
                    activity_stderr.touch();
                    sse_stderr
                        .emit_log(&task_id_stderr, "warn", &format!("CLI stderr: {trimmed}"), None)
                        .await;
                    collected_lines.push(trimmed);
                }
            }
            collected_lines
        });

        // Spawn feedback writer task.
        // When stdin_handle is Some (Copilot), feedback messages are written
        // to the child's stdin. When None (Claude Code, Codex, agy), feedback is logged
        // but cannot be delivered to the process: the server refuses it before it gets
        // here (`AgentType::takes_messages`).
        let task_id_feedback = task_id.clone();
        let stdin_for_feedback = stdin_handle.clone();
        let feedback_handle = tokio::spawn(async move {
            let Some(ref mut rx) = feedback_rx else { return };
            while let Some(msg) = rx.recv().await {
                if let Some(ref stdin_mtx) = stdin_for_feedback {
                    info!(task_id = %task_id_feedback, "Writing feedback to agent stdin: {msg}");
                    let mut stdin = stdin_mtx.lock().await;
                    if let Err(e) = stdin.write_all(format!("{msg}\n").as_bytes()).await {
                        warn!(task_id = %task_id_feedback, "Failed to write feedback to stdin: {e}");
                    }
                    if let Err(e) = stdin.flush().await {
                        warn!(task_id = %task_id_feedback, "Failed to flush feedback to stdin: {e}");
                    }
                } else {
                    info!(task_id = %task_id_feedback, "Feedback received but stdin is closed (agent does not support interactive input): {msg}");
                }
            }
        });

        // Wait for process exit, cancellation, silence timeout, or runtime cap
        let result = tokio::select! {
            status = child.wait() => {
                match status {
                    Ok(exit_status) => {
                        let code = exit_status.code().unwrap_or(1);
                        info!(task_id = %task_id, exit_code = code, "CLI process exited");

                        // Wait for stdout/stderr readers to finish
                        let _ = stdout_handle.await;
                        let stderr_lines = stderr_handle.await.unwrap_or_default();

                        if cancel.is_cancelled() {
                            Ok(AgentRunResult {
                                success: false,
                                pr_url: None,
                                error: Some("Agent was cancelled".to_string()),
                                summary: None,
                                changes_data: None,
                                final_text: None,
                            })
                        } else if let Some(agy_error) = self.agy_failed_turn().await {
                            // agy can exit 0 even when its turn failed.
                            sse_emitter.emit_log(&task_id, "error", &agy_error, None).await;
                            Ok(AgentRunResult {
                                success: false,
                                pr_url: None,
                                error: Some(agy_error),
                                summary: None,
                                changes_data: None,
                                final_text: None,
                            })
                        } else if code == 0 {
                            let summary = self.extract_summary().await;
                            let final_text = self.extract_final_text().await;
                            Ok(AgentRunResult {
                                success: true,
                                pr_url: None,
                                error: None,
                                summary: Some(summary),
                                changes_data: None,
                                final_text,
                            })
                        } else {
                            // Check for auth errors
                            if let Some((auth_msg, _help_url)) = detect_auth_error(agent_type.as_str(), &stderr_lines) {
                                sse_emitter.emit_log(&task_id, "error", &auth_msg, None).await;
                                Ok(AgentRunResult {
                                    success: false,
                                    pr_url: None,
                                    error: Some(auth_msg),
                                    summary: None,
                                    changes_data: None,
                                    final_text: None,
                                })
                            } else {
                                let error_msg = format!("CLI process exited with code {code}");
                                Ok(AgentRunResult {
                                    success: false,
                                    pr_url: None,
                                    error: Some(error_msg),
                                    summary: None,
                                    changes_data: None,
                                    final_text: None,
                                })
                            }
                        }
                    }
                    Err(e) => {
                        error!(task_id = %task_id, error = %e, "CLI process wait failed");
                        Ok(AgentRunResult {
                            success: false,
                            pr_url: None,
                            error: Some(format!("CLI process error: {e}")),
                            summary: None,
                            changes_data: None,
                            final_text: None,
                        })
                    }
                }
            }

            _ = cancel.cancelled() => {
                warn!(task_id = %task_id, "Agent cancelled, killing process tree");
                kill_process_tree(child_pid);
                let _ = child.kill().await;
                Ok(AgentRunResult {
                    success: false,
                    pr_url: None,
                    error: Some("Agent was cancelled".to_string()),
                    summary: None,
                    changes_data: None,
                    final_text: None,
                })
            }

            _ = wait_for_silence(&activity, MAX_SILENCE) => {
                let msg = format!(
                    "Agent timed out: no output for {} minutes",
                    MAX_SILENCE.as_secs() / 60
                );
                warn!(task_id = %task_id, "Agent silence timeout reached, killing process");
                sse_emitter.emit_log(&task_id, "error", &msg, None).await;
                kill_process_tree(child_pid);
                let _ = child.kill().await;
                Ok(AgentRunResult {
                    success: false,
                    pr_url: None,
                    error: Some(msg),
                    summary: None,
                    changes_data: None,
                    final_text: None,
                })
            }

            _ = tokio::time::sleep(MAX_RUNTIME) => {
                let msg = format!(
                    "Agent exceeded maximum runtime ({} minutes)",
                    MAX_RUNTIME.as_secs() / 60
                );
                warn!(task_id = %task_id, "Agent runtime cap reached, killing process");
                sse_emitter.emit_log(&task_id, "error", &msg, None).await;
                kill_process_tree(child_pid);
                let _ = child.kill().await;
                Ok(AgentRunResult {
                    success: false,
                    pr_url: None,
                    error: Some(msg),
                    summary: None,
                    changes_data: None,
                    final_text: None,
                })
            }
        };

        // Clean up feedback task
        feedback_handle.abort();

        // Clean up temp prompt file if created (Windows Codex workaround)
        if let Some(ref path) = prompt_file_path {
            if let Err(e) = std::fs::remove_file(path) {
                warn!(task_id = %task_id, "Failed to clean up prompt temp file: {e}");
            }
        }

        result
    }

    /// For agy ("Gemini"), the error of a turn its final `result` event reports as
    /// failed. `None` for other agents.
    async fn agy_failed_turn(&self) -> Option<String> {
        if self.options.agent_type != AgentType::Gemini {
            return None;
        }
        super::agy::agy_failed_result(&self.output.lock().await)
    }

    /// Extracts a summary from the accumulated output (see [`summary_from_output`]).
    async fn extract_summary(&self) -> String {
        summary_from_output(&self.options.agent_type, &self.output.lock().await)
    }

    /// Extracts the agent's final assistant text from the accumulated output
    /// (see [`final_text_from_output`]).
    async fn extract_final_text(&self) -> Option<String> {
        final_text_from_output(&self.options.agent_type, &self.output.lock().await)
    }
}

/// Most bytes the last-lines fallback summary keeps.
const MAX_FALLBACK_SUMMARY_BYTES: usize = 2000;

/// The summary of a successful run (stored and shown).
///
/// For agy ("Gemini"), the final response of the turn. For Claude Code, the
/// text of the `result` JSON event. Otherwise, or when those are missing, the
/// last 5 non-empty lines, cut to [`MAX_FALLBACK_SUMMARY_BYTES`] on a char
/// boundary (a cut inside a multi-byte character would panic).
fn summary_from_output(agent_type: &AgentType, output: &str) -> String {
    // agy ("Gemini"): the final response of the turn.
    if *agent_type == AgentType::Gemini {
        if let Some(response) = super::agy::agy_final_response(output) {
            return response;
        }
    }

    // For Claude Code, try to find the result message in JSON output
    if *agent_type == AgentType::ClaudeCode {
        if let Some(result) = claude_result_text(output) {
            return result;
        }
    }

    // Fall back to the last non-empty lines
    let lines: Vec<&str> = output
        .lines()
        .filter(|l| !l.trim().is_empty())
        .collect();
    let last_lines: String = lines
        .iter()
        .rev()
        .take(5)
        .rev()
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");

    let mut len = last_lines.len().min(MAX_FALLBACK_SUMMARY_BYTES);
    while !last_lines.is_char_boundary(len) {
        len -= 1;
    }
    if len == 0 {
        "CLI agent completed".to_string()
    } else {
        last_lines[..len].to_string()
    }
}

/// Claude Code (`--output-format stream-json`): the `result` text of the last
/// `{"type":"result"}` event that has one.
fn claude_result_text(output: &str) -> Option<String> {
    output.lines().rev().find_map(|line| {
        let parsed: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
        if parsed.get("type").and_then(|t| t.as_str()) != Some("result") {
            return None;
        }
        parsed.get("result").and_then(|r| r.as_str()).map(str::to_string)
    })
}

/// The agent's final assistant text, whole, read from each CLI's own output
/// format (one arm per CLI). Spec stages parse their machine-readable block
/// from it; unlike the summary it is never cut to the last lines.
fn final_text_from_output(agent_type: &AgentType, output: &str) -> Option<String> {
    match agent_type {
        // The same `result` event the summary uses.
        AgentType::ClaudeCode => claude_result_text(output),
        // The final response of the turn.
        AgentType::Gemini => super::agy::agy_final_response(output),
        // `exec --json` NDJSON: the text of the last agent message event,
        // unescaped from its JSON string.
        AgentType::Codex => parsers::codex::final_agent_message(output),
        // Plain-text stdout: all of it (blank lines are not recorded).
        AgentType::Copilot => {
            let text = output.trim();
            (!text.is_empty()).then(|| text.to_string())
        }
        // API-based; never runs through the CLI runner.
        AgentType::MiniMax => None,
    }
}

// Suppress the unused SILENCE_TIMEOUT warning -- it documents the design intent
// and will be used when we add the silence-warning feature.
const _: Duration = SILENCE_TIMEOUT;

#[cfg(test)]
mod tests {
    use super::*;

    fn args_of(agent: AgentType, model: Option<&str>, effort: Option<&str>) -> Vec<String> {
        build_cli_command(&agent, "do it", model, effort, false, &[]).args
    }

    /// Returns the value following `flag` in `args`, if present.
    fn flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .map(String::as_str)
    }

    /// Returns the value following every occurrence of `flag` in `args`.
    fn flag_values<'a>(args: &'a [String], flag: &str) -> Vec<&'a str> {
        args.windows(2)
            .filter(|w| w[0] == flag)
            .map(|w| w[1].as_str())
            .collect()
    }

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|v| v.to_string()).collect()
    }

    /// A spec's attachments directory, as a read-only run receives it.
    fn read_dirs() -> Vec<String> {
        vec!["C:/att/s1".to_string()]
    }

    #[test]
    fn claude_code_effort_flag() {
        let args = args_of(AgentType::ClaudeCode, Some("opus[1m]"), Some("high"));
        assert_eq!(flag_value(&args, "--model"), Some("opus[1m]"));
        assert_eq!(flag_value(&args, "--effort"), Some("high"));

        let args = args_of(AgentType::ClaudeCode, Some("opus"), None);
        assert!(!args.iter().any(|a| a == "--effort"));
        assert_eq!(flag_value(&args, "--model"), Some("opus"));

        let args = args_of(AgentType::ClaudeCode, None, None);
        assert!(!args.iter().any(|a| a == "--effort" || a == "--model"));
    }

    #[test]
    fn codex_effort_config_override() {
        let cmd = build_cli_command(&AgentType::Codex, "do it", Some("gpt-5.2-codex"), Some("xhigh"), false, &[]);
        assert_eq!(cmd.command, "codex");
        assert_eq!(flag_value(&cmd.args, "-m"), Some("gpt-5.2-codex"));
        assert_eq!(flag_value(&cmd.args, "-c"), Some("model_reasoning_effort=xhigh"));
        // Prompt stays the last positional argument.
        assert_eq!(cmd.args.last().map(String::as_str), Some("do it"));

        let args = args_of(AgentType::Codex, None, None);
        assert!(!args.iter().any(|a| a == "-c" || a == "-m"));
        assert!(!args.iter().any(|a| a.starts_with("model_reasoning_effort")));
    }

    #[test]
    fn copilot_effort_flag() {
        let args = args_of(AgentType::Copilot, Some("gpt-5"), Some("low"));
        assert_eq!(flag_value(&args, "--model"), Some("gpt-5"));
        assert_eq!(flag_value(&args, "--effort"), Some("low"));

        let args = args_of(AgentType::Copilot, Some("gpt-5"), None);
        assert!(!args.iter().any(|a| a == "--effort"));
    }

    #[test]
    fn gemini_runs_agy_with_stream_json_stdin() {
        let cmd = build_cli_command(&AgentType::Gemini, "fix\nthe \"bug\"", Some("gemini-4-neon"), Some("xhigh"), false, &[]);
        assert_eq!(cmd.command, "agy");
        assert_eq!(flag_value(&cmd.args, "--input-format"), Some("stream-json"));
        assert_eq!(flag_value(&cmd.args, "--output-format"), Some("stream-json"));
        assert!(cmd.args.iter().any(|a| a == "--dangerously-skip-permissions"));
        // Effort goes into the model slug; agy's --effort flag is not used.
        assert_eq!(flag_value(&cmd.args, "--model"), Some("gemini-4-neon-xhigh"));
        assert!(!cmd.args.iter().any(|a| a == "--effort"));
        // The prompt never appears in the arguments; it goes in as one JSON line.
        assert!(!cmd.args.iter().any(|a| a.contains("fix")));
        assert!(cmd.use_stdin && cmd.close_stdin_after_prompt);
        let payload: serde_json::Value = serde_json::from_str(cmd.stdin_payload.as_deref().unwrap()).unwrap();
        assert_eq!(payload["event"], "user");
        assert_eq!(payload["message"]["content"], "fix\nthe \"bug\"");
    }

    #[test]
    fn gemini_model_and_effort_defaults() {
        // No effort: family default.
        let args = args_of(AgentType::Gemini, Some("gemini-4-hydrogen"), None);
        assert_eq!(flag_value(&args, "--model"), Some("gemini-4-hydrogen-high"));
        // No model: agy's own default, and no effort either.
        let args = args_of(AgentType::Gemini, None, Some("low"));
        assert!(!args.iter().any(|a| a == "--model" || a == "--effort" || a.contains("low")));
    }

    #[test]
    fn gemini_plan_only_keeps_permission_prompts() {
        let cmd = build_cli_command(&AgentType::Gemini, "plan it", None, None, true, &[]);
        assert!(!cmd.args.iter().any(|a| a == "--dangerously-skip-permissions"));
    }

    #[test]
    fn only_gemini_wraps_stdin() {
        for agent in [AgentType::ClaudeCode, AgentType::Codex, AgentType::Copilot] {
            assert!(build_cli_command(&agent, "do it", None, None, false, &[]).stdin_payload.is_none());
        }
    }

    /// What the server tells the user is what each command really does.
    #[test]
    fn an_agent_takes_messages_when_its_stdin_stays_open() {
        for agent in [AgentType::ClaudeCode, AgentType::Codex, AgentType::Gemini, AgentType::Copilot] {
            for plan_only in [false, true] {
                let cmd = build_cli_command(&agent, "do it", None, None, plan_only, &[]);
                let stays_open = cmd.use_stdin && !cmd.close_stdin_after_prompt;
                assert_eq!(agent.takes_messages(), stays_open, "{agent}, plan_only: {plan_only}");
            }
        }
        // It has no command: its runner reads them between turns.
        assert!(AgentType::MiniMax.takes_messages());
    }

    // ---- Read-only (plan_only) runs: spec stages ----

    #[test]
    fn claude_plan_only_has_no_write_or_shell_tools_and_adds_read_dirs() {
        let cmd = build_cli_command(&AgentType::ClaudeCode, "p", None, None, true, &["C:/att/s1".into()]);
        assert_eq!(flag_value(&cmd.args, "--allowedTools"), Some("Read,Grep,Glob"));
        // PowerShell is Claude Code's shell tool on Windows, next to Bash.
        assert_eq!(
            flag_value(&cmd.args, "--disallowedTools"),
            Some("Bash,PowerShell,Edit,Write,NotebookEdit")
        );
        // Only these built-in tools exist in the session, and only MCP servers
        // from --mcp-config (none) load, so a permission mode or allow rule
        // in the user's settings can't hand the run anything else.
        assert_eq!(flag_value(&cmd.args, "--tools"), Some("Read,Grep,Glob"));
        assert!(cmd.args.iter().any(|a| a == "--strict-mcp-config"));
        assert_eq!(flag_value(&cmd.args, "--add-dir"), Some("C:/att/s1"));
    }

    #[test]
    fn claude_plan_only_adds_one_add_dir_per_read_dir() {
        let dirs = vec!["C:/att/s1".to_string(), "C:/att dir/s2".to_string()];
        let cmd = build_cli_command(&AgentType::ClaudeCode, "p", Some("opus"), None, true, &dirs);
        assert_eq!(flag_values(&cmd.args, "--add-dir"), vec!["C:/att/s1", "C:/att dir/s2"]);
        assert_eq!(flag_value(&cmd.args, "--model"), Some("opus"));
    }

    #[test]
    fn claude_task_run_may_edit_and_use_both_shells() {
        let cmd = build_cli_command(&AgentType::ClaudeCode, "p", None, None, false, &["C:/x".into()]);
        assert_eq!(flag_value(&cmd.args, "--allowedTools"), Some("Read,Edit,Bash,PowerShell,Write"));
        assert!(!cmd.args.iter().any(|a| {
            a == "--add-dir" || a == "--disallowedTools" || a == "--tools" || a == "--strict-mcp-config"
        }));

        // Nothing of a read-only spec run is passed.
        let cmd = build_cli_command(&AgentType::ClaudeCode, "do it", Some("opus"), Some("high"), false, &read_dirs());
        assert_eq!(
            cmd.args,
            strings(&[
                "-p", "--output-format", "stream-json", "--verbose",
                "--allowedTools", "Read,Edit,Bash,PowerShell,Write", "--model", "opus", "--effort", "high",
            ])
        );
    }

    #[test]
    fn codex_plan_only_uses_read_only_sandbox() {
        let cmd = build_cli_command(&AgentType::Codex, "p", None, None, true, &[]);
        assert_eq!(flag_value(&cmd.args, "--sandbox"), Some("read-only"));
        assert_eq!(codex_sandbox_mode(true), "read-only");
        assert_eq!(codex_sandbox_mode(false), "danger-full-access");
    }

    #[test]
    fn codex_windows_command_uses_the_read_only_sandbox_for_plan_only() {
        assert_eq!(
            codex_windows_inner_cmd(true, Some("gpt-5.2-codex"), None),
            "$p | & codex exec --json --sandbox read-only -m 'gpt-5.2-codex' -"
        );
    }

    #[test]
    fn codex_plan_only_does_not_pass_read_dirs() {
        // codex's --add-dir makes a directory writable: a read-only run must not use it.
        let cmd = build_cli_command(&AgentType::Codex, "p", None, None, true, &read_dirs());
        assert!(!cmd.args.iter().any(|a| a == "--add-dir" || a == "C:/att/s1"));
        assert_eq!(cmd.args.last().map(String::as_str), Some("p"));
    }

    #[test]
    fn codex_task_run_is_unchanged() {
        let cmd = build_cli_command(&AgentType::Codex, "do it", Some("gpt-5.2-codex"), Some("high"), false, &read_dirs());
        assert_eq!(
            cmd.args,
            strings(&[
                "exec", "--json", "--sandbox", "danger-full-access",
                "-m", "gpt-5.2-codex", "-c", "model_reasoning_effort=high", "do it",
            ])
        );
        // The Windows PowerShell command line, byte for byte.
        assert_eq!(
            codex_windows_inner_cmd(false, Some("gpt-5.2-codex"), Some("high")),
            "$p | & codex exec --json --sandbox danger-full-access -m 'gpt-5.2-codex' -c 'model_reasoning_effort=high' -"
        );
        assert_eq!(
            codex_windows_inner_cmd(false, None, None),
            "$p | & codex exec --json --sandbox danger-full-access -"
        );
    }

    #[test]
    fn copilot_plan_only_drops_yolo() {
        let cmd = build_cli_command(&AgentType::Copilot, "p", None, None, true, &[]);
        assert!(!cmd.args.iter().any(|a| a == "--yolo"));
    }

    #[test]
    fn copilot_plan_only_denies_shell_and_write_tools_and_adds_read_dirs() {
        let cmd = build_cli_command(&AgentType::Copilot, "p", Some("gpt-5"), None, true, &read_dirs());
        // Deny rules win over --allow-all-tools (copilot's permissions help).
        assert!(cmd.args.iter().any(|a| a == "--allow-all-tools"));
        assert_eq!(flag_values(&cmd.args, "--deny-tool"), vec!["shell", "write"]);
        assert!(cmd.args.iter().any(|a| a == "--disable-builtin-mcps"));
        // --yolo's other halves stay off too.
        assert!(!cmd.args.iter().any(|a| a == "--allow-all" || a == "--allow-all-paths" || a == "--allow-all-urls"));
        assert_eq!(flag_values(&cmd.args, "--add-dir"), vec!["C:/att/s1"]);
        // The prompt still goes in through stdin behind `-p ""`.
        assert_eq!(flag_value(&cmd.args, "-p"), Some(""));
        assert_eq!(flag_value(&cmd.args, "--model"), Some("gpt-5"));
        assert!(cmd.args.iter().any(|a| a == "--no-ask-user"));
    }

    #[test]
    fn copilot_task_run_keeps_yolo() {
        assert!(build_cli_command(&AgentType::Copilot, "p", None, None, false, &[]).args.iter().any(|a| a == "--yolo"));

        // Byte for byte what a task run passed before read-only spec runs existed.
        let cmd = build_cli_command(&AgentType::Copilot, "do it", Some("gpt-5"), Some("high"), false, &read_dirs());
        assert_eq!(
            cmd.args,
            strings(&["-p", "", "--yolo", "--no-ask-user", "--model", "gpt-5", "--effort", "high"])
        );
    }

    #[test]
    fn copilot_passes_every_read_dir_to_the_cli() {
        // Outside Windows the args are spawned as they are, so every dir goes in;
        // only the Windows `cmd /C` line has to leave some out.
        let dirs = vec!["C:/att/s1".to_string(), "C:/att dir/s2".to_string()];
        let cmd = build_cli_command(&AgentType::Copilot, "p", None, None, true, &dirs);
        assert_eq!(flag_values(&cmd.args, "--add-dir"), vec!["C:/att/s1", "C:/att dir/s2"]);
    }

    #[test]
    fn copilot_windows_cmd_line_is_unchanged_for_task_runs() {
        let cmd = build_cli_command(&AgentType::Copilot, "do it", Some("gpt-5"), Some("high"), false, &read_dirs());
        let (line, skipped) = copilot_windows_cmd_line(&cmd.command, &cmd.args);
        // Byte for byte the line the old inline join built, `-p ""` included.
        assert_eq!(line, r#"copilot -p "" --yolo --no-ask-user --model gpt-5 --effort high"#);
        assert!(skipped.is_empty());
    }

    #[test]
    fn copilot_windows_cmd_line_skips_read_dirs_cmd_would_break() {
        let dirs = strings(&["C:/att/s1", "C:/att dir/s2", "C:/q\"x/s3", "C:/a&b/s4", "C:/p%USERNAME%/s5"]);
        let cmd = build_cli_command(&AgentType::Copilot, "p", None, None, true, &dirs);
        let (line, skipped) = copilot_windows_cmd_line(&cmd.command, &cmd.args);
        // The plain path is passed; the others are left out whole: no flag
        // without its value and no half of a split path.
        assert_eq!(
            line,
            r#"copilot -p "" --allow-all-tools --deny-tool shell --deny-tool write --disable-builtin-mcps --add-dir C:/att/s1 --no-ask-user"#
        );
        assert_eq!(skipped, strings(&["C:/att dir/s2", "C:/q\"x/s3", "C:/a&b/s4", "C:/p%USERNAME%/s5"]));
    }

    #[test]
    fn gemini_plan_only_adds_read_dirs() {
        let cmd = build_cli_command(&AgentType::Gemini, "p", None, None, true, &read_dirs());
        assert_eq!(flag_values(&cmd.args, "--add-dir"), vec!["C:/att/s1"]);
        assert!(!cmd.args.iter().any(|a| a == "--dangerously-skip-permissions"));
    }

    #[test]
    fn gemini_task_run_is_unchanged() {
        let cmd = build_cli_command(&AgentType::Gemini, "do it", Some("gemini-4-neon"), Some("high"), false, &read_dirs());
        assert_eq!(
            cmd.args,
            strings(&[
                "--input-format", "stream-json", "--output-format", "stream-json",
                "--dangerously-skip-permissions", "--model", "gemini-4-neon-high",
            ])
        );
    }

    #[test]
    fn read_only_flags_do_not_leak_across_agents() {
        // Each arm only uses its own CLI's read-only flags.
        let dirs = read_dirs();
        let claude = build_cli_command(&AgentType::ClaudeCode, "p", None, None, true, &dirs).args;
        assert!(!claude.iter().any(|a| a == "--sandbox" || a == "--deny-tool" || a == "--allow-all-tools"));
        let claude_only = |a: &String| {
            a == "--allowedTools" || a == "--disallowedTools" || a == "--tools" || a == "--strict-mcp-config"
        };
        let codex = build_cli_command(&AgentType::Codex, "p", None, None, true, &dirs).args;
        assert!(!codex.iter().any(|a| claude_only(a) || a == "--deny-tool"));
        let copilot = build_cli_command(&AgentType::Copilot, "p", None, None, true, &dirs).args;
        assert!(!copilot.iter().any(|a| claude_only(a) || a == "--sandbox"));
        let gemini = build_cli_command(&AgentType::Gemini, "p", None, None, true, &dirs).args;
        assert!(!gemini.iter().any(|a| claude_only(a) || a == "--sandbox" || a == "--deny-tool"));
    }

    #[test]
    fn effort_does_not_leak_across_agents() {
        // Each agent arm is self-contained: only its own flag format appears.
        let claude = args_of(AgentType::ClaudeCode, None, Some("max"));
        assert!(!claude.iter().any(|a| a == "-c"));
        let codex = args_of(AgentType::Codex, None, Some("high"));
        assert!(!codex.iter().any(|a| a == "--effort"));
        let copilot = args_of(AgentType::Copilot, None, Some("high"));
        assert!(!copilot.iter().any(|a| a == "-c"));
        let gemini = args_of(AgentType::Gemini, Some("gemini-4-neon"), Some("low"));
        assert!(!gemini.iter().any(|a| a == "-c" || a == "--effort"));
    }

    // tokio's `test-util` feature (time::pause) is not enabled, so these use
    // short real durations. `sleep_until` never fires early, so the lower
    // bounds are exact.

    #[tokio::test]
    async fn silence_timeout_fires_without_activity() {
        let max_silence = Duration::from_millis(100);
        let activity = ActivityTracker::new();
        let started = activity.last();

        tokio::time::timeout(Duration::from_secs(5), wait_for_silence(&activity, max_silence))
            .await
            .expect("silence timeout should fire");
        assert!(tokio::time::Instant::now() >= started + max_silence);
    }

    #[tokio::test]
    async fn activity_before_deadline_postpones_silence_timeout() {
        let max_silence = Duration::from_millis(500);
        let activity = ActivityTracker::new();
        let started = activity.last();

        let waiter = tokio::spawn({
            let activity = activity.clone();
            async move {
                wait_for_silence(&activity, max_silence).await;
                tokio::time::Instant::now()
            }
        });

        // Output arrives before the original deadline.
        tokio::time::sleep(Duration::from_millis(100)).await;
        activity.touch();
        let touched_at = activity.last();
        assert!(touched_at < started + max_silence);

        let fired_at = tokio::time::timeout(Duration::from_secs(5), waiter)
            .await
            .expect("silence timeout should still fire")
            .unwrap();
        // It waited a full `max_silence` after the last activity, not after start.
        assert!(fired_at >= touched_at + max_silence);
        assert!(fired_at > started + max_silence);
    }

    // ------------------------------------------------------------------------
    // Summary and final text
    // ------------------------------------------------------------------------

    use crate::agent::sdd_output::parse_refine_result;

    /// A real-shaped `codex exec --json` stream whose last agent message ends
    /// with a REFINE_STATE block. In the NDJSON the block's quotes and line
    /// breaks are escaped inside the event's `text` string.
    const CODEX_REFINE_OUTPUT: &str = concat!(
        r#"{"type":"thread.started","thread_id":"0199a213-81c0-7800-8aa1-bbab2a035a53"}"#, "\n",
        r#"{"type":"turn.started"}"#, "\n",
        r#"{"type":"item.completed","item":{"id":"item_0","type":"reasoning","text":"**Reading the README**"}}"#, "\n",
        r#"{"type":"item.started","item":{"id":"item_1","type":"command_execution","command":"bash -lc 'rg --files'","aggregated_output":"","exit_code":null,"status":"in_progress"}}"#, "\n",
        r#"{"type":"item.completed","item":{"id":"item_1","type":"command_execution","command":"bash -lc 'rg --files'","aggregated_output":"README.md\n","exit_code":0,"status":"completed"}}"#, "\n",
        r#"{"type":"item.completed","item":{"id":"item_2","type":"agent_message","text":"Looking at the request first."}}"#, "\n",
        r#"{"type":"item.completed","item":{"id":"item_3","type":"agent_message","text":"Revisé el repo.\n---REFINE_STATE_START---\n{\"categories\":{\"problem\":\"clear\",\"user\":\"clear\",\"done_criteria\":\"ambiguous\",\"out_of_scope\":\"missing\",\"constraints\":\"clear\",\"ui_flow\":\"clear\"},\n \"security_findings\":[],\n \"question\":\"¿Qué proveedor de email usamos?\",\n \"brief\":null}\n---REFINE_STATE_END---"}}"#, "\n",
        r#"{"type":"turn.completed","usage":{"input_tokens":24763,"cached_input_tokens":24448,"output_tokens":122}}"#, "\n",
    );

    #[test]
    fn codex_final_text_is_the_last_agent_message_unescaped() {
        // The block arrives escaped inside the event string.
        assert!(CODEX_REFINE_OUTPUT.contains(r#"{\"categories\":"#));

        let text = final_text_from_output(&AgentType::Codex, CODEX_REFINE_OUTPUT).unwrap();

        assert!(text.starts_with("Revisé el repo.\n---REFINE_STATE_START---\n{\"categories\":"));
        assert!(text.ends_with("---REFINE_STATE_END---"));
        let refine = parse_refine_result(&text).unwrap();
        assert_eq!(refine.question.as_deref(), Some("¿Qué proveedor de email usamos?"));
        // The summary (last raw NDJSON lines) can't be parsed: why final_text exists.
        assert!(parse_refine_result(&summary_from_output(&AgentType::Codex, CODEX_REFINE_OUTPUT)).is_err());
    }

    #[test]
    fn codex_final_text_reads_content_blocks_and_skips_non_messages() {
        let out = concat!(
            r#"{"type":"item.completed","item":{"id":"item_0","type":"message","content":[{"type":"output_text","text":"part 1, "},{"type":"output_text","text":"part 2"}]}}"#, "\n",
            // Not agent messages: ignored even though they come later.
            r#"{"type":"item.started","item":{"id":"item_1","type":"agent_message","text":"   "}}"#, "\n",
            r#"{"type":"item.completed","item":{"id":"item_2","type":"reasoning","text":"thinking"}}"#, "\n",
            r#"{"type":"error","message":"stream disconnected"}"#, "\n",
            "not json\n",
        );
        assert_eq!(final_text_from_output(&AgentType::Codex, out).as_deref(), Some("part 1, part 2"));
        assert_eq!(
            final_text_from_output(&AgentType::Codex, r#"{"type":"turn.completed","usage":{}}"#),
            None
        );
    }

    #[test]
    fn copilot_final_text_is_the_whole_stdout() {
        let out = concat!(
            "● Read README.md\n",
            "  └ 42 lines read\n",
            "Revisé el repo.\n",
            "---REFINE_STATE_START---\n",
            r#"{"categories":{"problem":"clear","user":"clear","done_criteria":"ambiguous","#, "\n",
            r#" "out_of_scope":"missing","constraints":"clear","ui_flow":"clear"},"#, "\n",
            r#" "security_findings":[],"#, "\n",
            r#" "question":"¿Qué proveedor?","brief":null}"#, "\n",
            "---REFINE_STATE_END---\n",
            "Total usage est:       1 Premium request\n",
        );

        let text = final_text_from_output(&AgentType::Copilot, out).unwrap();

        assert_eq!(text, out.trim());
        assert_eq!(parse_refine_result(&text).unwrap().question.as_deref(), Some("¿Qué proveedor?"));
        // The 5-line summary loses the START marker.
        assert!(parse_refine_result(&summary_from_output(&AgentType::Copilot, out)).is_err());
        assert_eq!(final_text_from_output(&AgentType::Copilot, " \n"), None);
    }

    #[test]
    fn claude_and_agy_final_text_match_their_summary_sources() {
        let claude = concat!(
            r#"{"type":"system","subtype":"init","session_id":"s1"}"#, "\n",
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Q?"}]}}"#, "\n",
            r#"{"type":"result","subtype":"success","is_error":false,"result":"Notes.\nQ?"}"#, "\n",
        );
        assert_eq!(final_text_from_output(&AgentType::ClaudeCode, claude).as_deref(), Some("Notes.\nQ?"));
        assert_eq!(summary_from_output(&AgentType::ClaudeCode, claude), "Notes.\nQ?");
        assert_eq!(final_text_from_output(&AgentType::ClaudeCode, "plain text"), None);

        let agy = r#"{"event":"result","result":{"status":"SUCCESS","response":"DONE\n"}}"#;
        assert_eq!(final_text_from_output(&AgentType::Gemini, agy).as_deref(), Some("DONE"));
        assert_eq!(summary_from_output(&AgentType::Gemini, agy), "DONE");

        assert_eq!(final_text_from_output(&AgentType::MiniMax, "anything"), None);
    }

    #[test]
    fn fallback_summary_cuts_on_a_char_boundary() {
        // "ñ" takes bytes 1999..2001: a cut at byte 2000 would split it.
        let spanish = format!("{}ñandú", "a".repeat(1999));
        assert_eq!(summary_from_output(&AgentType::Codex, &spanish), "a".repeat(1999));

        // A 4-byte emoji over bytes 1998..2002.
        let emoji = format!("{}😀 fin", "b".repeat(1998));
        assert_eq!(summary_from_output(&AgentType::Copilot, &emoji), "b".repeat(1998));

        // ASCII is cut at exactly 2000 bytes, as before.
        let ascii = "c".repeat(2500);
        assert_eq!(summary_from_output(&AgentType::Codex, &ascii), "c".repeat(2000));
        assert_eq!(summary_from_output(&AgentType::Codex, ""), "CLI agent completed");
    }
}
