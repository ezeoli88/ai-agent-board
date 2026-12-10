use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::process::Command;
use tokio::sync::RwLock;
use tracing::{debug, info, warn};

use crate::agent::api_client::{
    list_minimax_models, minimax_display_name, minimax_effort_levels, MINIMAX_FALLBACK_MODELS,
};

/// Cache TTL for agent detection results (5 minutes).
const CACHE_TTL: Duration = Duration::from_secs(300);

/// Timeout for individual CLI detection commands.
const DETECTION_TIMEOUT: Duration = Duration::from_secs(5);

/// Reasoning-effort vocabulary shared by every provider, ordered low → high.
/// Levels outside this list (read from caches or CLI help) are dropped.
const EFFORT_VOCABULARY: &[&str] = &["minimal", "low", "medium", "high", "xhigh", "max", "ultra"];

/// A model available for a detected agent.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AgentModel {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Reasoning-effort levels this model supports with this provider, ordered
    /// low → high. Empty means the UI offers no effort choice.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effort_levels: Vec<String>,
    /// Effort the provider uses when none is passed (informational).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
}

impl AgentModel {
    fn new(id: &str, name: &str, description: Option<&str>) -> Self {
        Self {
            id: id.to_string(),
            name: name.to_string(),
            description: description.map(str::to_string),
            ..Default::default()
        }
    }

    /// Sets the effort levels (filtered to the vocabulary, ordered low → high) and
    /// the default, which is kept only when it is one of those levels.
    fn with_effort<S: AsRef<str>>(mut self, levels: &[S], default: Option<&str>) -> Self {
        self.effort_levels = normalize_effort_levels(levels.iter().map(|l| l.as_ref()));
        self.default_effort = default
            .and_then(normalize_effort)
            .filter(|d| self.effort_levels.contains(d));
        self
    }
}

/// A detected CLI agent with installation and authentication status.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DetectedAgent {
    /// Agent type identifier (e.g., "claude-code", "codex").
    pub id: String,
    /// Human-friendly display name.
    pub name: String,
    /// Version string from `--version`, if available.
    pub version: Option<String>,
    /// Whether the CLI binary was found on PATH.
    pub installed: bool,
    /// Whether the agent appears to be authenticated.
    pub authenticated: bool,
    /// Available models for this agent.
    pub models: Vec<AgentModel>,
    /// Warning the UI shows when this agent is selected.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

/// Configuration for a single CLI agent detection.
struct CLIConfig {
    id: &'static str,
    name: &'static str,
    command: &'static str,
    version_args: &'static [&'static str],
    /// Static model list. Agents with dynamic detection (Codex, Copilot) override it
    /// in [`detect_agent_extras`].
    models: Vec<AgentModel>,
    /// Primary login file relative to home directory.
    login_file: Option<&'static str>,
    /// Fallback indicator files relative to home directory.
    install_indicator_files: &'static [&'static str],
    /// Environment variables that indicate authentication.
    auth_env_vars: &'static [&'static str],
}

// ============================================================================
// Effort helpers
// ============================================================================

/// Lower-cases a level and returns it only when it is in [`EFFORT_VOCABULARY`].
fn normalize_effort(level: &str) -> Option<String> {
    let level = level.trim().to_ascii_lowercase();
    EFFORT_VOCABULARY.contains(&level.as_str()).then_some(level)
}

/// Filters levels to the vocabulary, removes duplicates and orders them low → high.
fn normalize_effort_levels<'a>(levels: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = levels.into_iter().filter_map(normalize_effort).collect();
    out.sort_by_key(|l| EFFORT_VOCABULARY.iter().position(|v| v == l));
    out.dedup();
    out
}

/// Strips `//` and `/* */` comments (outside strings) and a leading BOM, so
/// JSON-with-comments config files parse with `serde_json`.
fn strip_json_comments(text: &str) -> String {
    let text = text.trim_start_matches('\u{feff}');
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;

    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            if c == '\\' {
                if let Some(escaped) = chars.next() {
                    out.push(escaped);
                }
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => {
                in_string = true;
                out.push(c);
            }
            '/' if chars.peek() == Some(&'/') => {
                while let Some(&next) = chars.peek() {
                    if next == '\n' {
                        break;
                    }
                    chars.next();
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut prev = '\0';
                for next in chars.by_ref() {
                    if prev == '*' && next == '/' {
                        break;
                    }
                    prev = next;
                }
            }
            _ => out.push(c),
        }
    }
    out
}

// ============================================================================
// Claude Code
// ============================================================================

/// Claude Code models, as CLI aliases that always resolve to the latest model of
/// each family. Descriptions intentionally name no versions.
fn claude_code_models() -> Vec<AgentModel> {
    const LEVELS: &[&str] = &["low", "medium", "high", "xhigh", "max"];
    [
        ("opus", "Opus", "For complex coding and agentic tasks"),
        ("sonnet", "Sonnet", "Balanced speed and intelligence"),
        ("fable", "Fable", "Uses plan limits much faster than other models"),
        ("haiku", "Haiku", "Fastest and lowest cost"),
    ]
    .into_iter()
    .map(|(id, name, desc)| AgentModel::new(id, name, Some(desc)).with_effort(LEVELS, Some("medium")))
    .collect()
}

// ============================================================================
// Codex
// ============================================================================

/// One entry of `models_cache.json`. Parsed per entry so a single malformed
/// model does not discard the whole catalog.
#[derive(Debug, Deserialize)]
struct CodexCachedModel {
    slug: String,
    display_name: Option<String>,
    description: Option<String>,
    visibility: Option<String>,
    priority: Option<i64>,
    /// Items are either strings (`"high"`) or objects (`{"effort": "high", ...}`).
    supported_reasoning_levels: Option<Vec<Value>>,
    default_reasoning_level: Option<Value>,
}

/// The parts of `config.toml` that affect model selection.
#[derive(Debug, Default, Deserialize)]
struct CodexConfig {
    model: Option<String>,
    model_reasoning_effort: Option<String>,
}

/// A parsed catalog entry plus whether Codex shows it in its model picker.
struct CodexCatalogEntry {
    model: AgentModel,
    listed: bool,
}

/// Codex home: `$CODEX_HOME` when set and non-empty, else `~/.codex`.
fn codex_home_dir() -> Option<PathBuf> {
    codex_home_from(std::env::var_os("CODEX_HOME"), dirs_home())
}

fn codex_home_from(codex_home_env: Option<OsString>, home: Option<PathBuf>) -> Option<PathBuf> {
    match codex_home_env {
        Some(dir) if !dir.is_empty() => Some(PathBuf::from(dir)),
        _ => home.map(|h| h.join(".codex")),
    }
}

fn parse_codex_config(text: &str) -> CodexConfig {
    let mut config: CodexConfig = toml::from_str(text).unwrap_or_default();
    config.model = config.model.filter(|m| !m.trim().is_empty());
    config
}

/// Reads a reasoning level given as a string or as an object with an `effort` key.
fn codex_reasoning_level(value: &Value) -> Option<&str> {
    match value {
        Value::String(s) => Some(s),
        Value::Object(obj) => obj.get("effort").and_then(Value::as_str),
        _ => None,
    }
}

/// Parses `models_cache.json` into catalog entries sorted by `priority`
/// (hidden entries included, flagged with `listed: false`).
fn parse_codex_models_cache(text: &str) -> Vec<CodexCatalogEntry> {
    #[derive(Deserialize)]
    struct CacheFile {
        models: Vec<Value>,
    }

    let file: CacheFile = match serde_json::from_str(text) {
        Ok(file) => file,
        Err(e) => {
            debug!(error = %e, "Codex models cache is not in the expected format");
            return Vec::new();
        }
    };

    let mut entries: Vec<(i64, CodexCatalogEntry)> = file
        .models
        .into_iter()
        .filter_map(|raw| serde_json::from_value::<CodexCachedModel>(raw).ok())
        .filter(|m| !m.slug.trim().is_empty())
        .map(|m| {
            let levels: Vec<&str> = m
                .supported_reasoning_levels
                .iter()
                .flatten()
                .filter_map(codex_reasoning_level)
                .collect();
            let default = m.default_reasoning_level.as_ref().and_then(codex_reasoning_level);
            let name = m
                .display_name
                .as_deref()
                .filter(|n| !n.trim().is_empty())
                .unwrap_or(&m.slug);
            let model = AgentModel::new(&m.slug, name, m.description.as_deref())
                .with_effort(&levels, default);
            let listed = m.visibility.as_deref().map_or(true, |v| v == "list");
            (m.priority.unwrap_or(i64::MAX), CodexCatalogEntry { model, listed })
        })
        .collect();

    // Stable sort keeps file order for equal priorities.
    entries.sort_by_key(|(priority, _)| *priority);
    entries.into_iter().map(|(_, entry)| entry).collect()
}

/// Used when the local catalog cache is missing or unreadable.
/// Source: OpenAI's Codex models page (learn.chatgpt.com/docs/models, checked 2026-12-10).
fn fallback_codex_models() -> Vec<AgentModel> {
    const LEVELS: &[&str] = &["low", "medium", "high"];
    [
        ("gpt-6.2-astra", "GPT-6.2 Astra", "For demanding work, like tracing a bug across services", "medium"),
        ("gpt-6.2-sol", "GPT-6.2 Sol", "Everyday coding, writing and multi-source work", "medium"),
        ("gpt-6-astra", "GPT-6 Astra", "Reasoning plus computer use for complex work", "low"),
        ("gpt-6.1-sol", "GPT-6.1 Sol", "Close to GPT-6 Astra on complex work, at lower cost", "medium"),
        ("gpt-6.1-terra", "GPT-6.1 Terra", "Fast and efficient (needs Codex CLI 0.159.0 or later)", "medium"),
        ("gpt-6-luna", "GPT-6 Luna", "Most efficient, for focused high-volume tasks", "high"),
    ]
    .into_iter()
    .map(|(id, name, desc, default)| AgentModel::new(id, name, Some(desc)).with_effort(LEVELS, Some(default)))
    .collect()
}

/// `model_reasoning_effort` in config.toml is what Codex uses when no effort is
/// passed, so it becomes the default of every model that supports it.
fn apply_configured_effort(model: &mut AgentModel, effort: &str) {
    if let Some(effort) = normalize_effort(effort) {
        if model.effort_levels.contains(&effort) {
            model.default_effort = Some(effort);
        }
    }
}

/// Builds the Codex model list from the contents of `models_cache.json` and
/// `config.toml` (either may be missing).
///
/// Listed catalog models in priority order (fallback list when the catalog has
/// none), with the model configured in config.toml moved or inserted first. A
/// configured model the catalog does not know gets no effort levels.
fn build_codex_models(cache_text: Option<&str>, config_text: Option<&str>) -> Vec<AgentModel> {
    let config = config_text.map(parse_codex_config).unwrap_or_default();
    let catalog = cache_text.map(parse_codex_models_cache).unwrap_or_default();

    let mut models: Vec<AgentModel> = catalog
        .iter()
        .filter(|e| e.listed)
        .map(|e| e.model.clone())
        .collect();
    if models.is_empty() {
        models = fallback_codex_models();
    }

    if let Some(preferred) = config.model.as_deref() {
        let configured = match models.iter().position(|m| m.id == preferred) {
            Some(idx) => models.remove(idx),
            // Hidden in the picker but known to the catalog: keep its effort info.
            None => catalog
                .into_iter()
                .find(|e| e.model.id == preferred)
                .map(|e| e.model)
                .unwrap_or_else(|| {
                    // Unknown to the local catalog: effort support is unknown, so
                    // none is offered. Borrow the display name from the official list.
                    let name = fallback_codex_models()
                        .into_iter()
                        .find(|m| m.id == preferred)
                        .map_or_else(|| preferred.to_string(), |m| m.name);
                    AgentModel::new(
                        preferred,
                        &name,
                        Some("Configured in Codex config.toml (not in the local model catalog)"),
                    )
                }),
        };
        models.insert(0, configured);
    }

    if let Some(effort) = config.model_reasoning_effort.as_deref() {
        for model in &mut models {
            apply_configured_effort(model, effort);
        }
    }

    models
}

fn load_codex_models(codex_home: &Path) -> Vec<AgentModel> {
    let cache = std::fs::read_to_string(codex_home.join("models_cache.json")).ok();
    let config = std::fs::read_to_string(codex_home.join("config.toml")).ok();
    build_codex_models(cache.as_deref(), config.as_deref())
}

/// Reads the Codex catalog off the async runtime (the cache is ~200 KB of JSON).
async fn detect_codex_models() -> Vec<AgentModel> {
    let Some(dir) = codex_home_dir() else {
        return fallback_codex_models();
    };
    match tokio::task::spawn_blocking(move || load_codex_models(&dir)).await {
        Ok(models) => models,
        Err(e) => {
            warn!(error = %e, "Codex model detection task failed");
            fallback_codex_models()
        }
    }
}

/// Covers `$CODEX_HOME/auth.json` (the generic check only looks in `~/.codex`).
/// Checks existence only; the file is never read.
async fn codex_home_has_auth() -> bool {
    match codex_home_dir() {
        Some(dir) => tokio::fs::try_exists(dir.join("auth.json")).await.unwrap_or(false),
        None => false,
    }
}

// ============================================================================
// Gemini CLI
// ============================================================================

const GEMINI_PERSONAL_ACCOUNT_NOTICE: &str = "Gemini CLI stopped supporting personal Google accounts in June 2026. Use a Gemini API key or a Code Assist Standard/Enterprise license, or switch to Antigravity CLI.";

/// Gemini CLI model aliases. Gemini CLI has no reasoning-effort flag.
fn gemini_models() -> Vec<AgentModel> {
    vec![
        AgentModel::new("auto", "Auto", Some("Recommended: Gemini CLI picks the model for each request")),
        AgentModel::new("pro", "Pro", Some("Latest Pro model, for complex reasoning")),
        AgentModel::new("flash", "Flash", Some("Latest Flash model, fast and balanced")),
        AgentModel::new("flash-lite", "Flash Lite", Some("Latest Flash Lite model, fastest and lightest")),
    ]
}

/// Auth type from Gemini CLI `settings.json`: `security.auth.selectedType`
/// (newer) or top-level `selectedAuthType` (older).
fn gemini_selected_auth_type(settings_text: &str) -> Option<String> {
    let settings: Value = serde_json::from_str(&strip_json_comments(settings_text)).ok()?;
    settings
        .pointer("/security/auth/selectedType")
        .and_then(Value::as_str)
        .or_else(|| settings.get("selectedAuthType").and_then(Value::as_str))
        .map(str::to_string)
}

fn gemini_notice_from_settings(settings_text: &str) -> Option<String> {
    (gemini_selected_auth_type(settings_text).as_deref() == Some("oauth-personal"))
        .then(|| GEMINI_PERSONAL_ACCOUNT_NOTICE.to_string())
}

/// Reads only `~/.gemini/settings.json`; credential files are never opened.
async fn gemini_notice_in(home: &Path) -> Option<String> {
    let text = tokio::fs::read_to_string(home.join(".gemini").join("settings.json"))
        .await
        .ok()?;
    gemini_notice_from_settings(&text)
}

async fn detect_gemini_notice() -> Option<String> {
    gemini_notice_in(&dirs_home()?).await
}

// ============================================================================
// GitHub Copilot CLI
// ============================================================================

/// Levels offered when `copilot --help` has `--effort` but lists no choices.
const COPILOT_EFFORT_LEVELS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

/// Models whose GitHub docs confirm configurable reasoning in Copilot CLI
/// (docs.github.com supported-models, checked 2026-12-10). Others get no effort.
const COPILOT_REASONING_MODELS: &[&str] =
    &["gpt-5.3-codex", "claude-sonnet-4.6", "claude-opus-5.5", "gpt-6-astra"];

fn copilot_models() -> Vec<AgentModel> {
    [
        ("auto", "Auto", "Copilot picks the model for each request"),
        ("gpt-5.3-codex", "GPT-5.3-Codex", "OpenAI coding model"),
        ("claude-sonnet-4.6", "Claude Sonnet 4.6", "Anthropic, balanced speed and intelligence"),
        ("claude-haiku-4.5", "Claude Haiku 4.5", "Anthropic, fastest"),
        ("claude-opus-5.5", "Claude Opus 5.5", "Anthropic, for complex tasks"),
        ("gpt-6-astra", "GPT-6 Astra", "OpenAI reasoning model for complex work"),
    ]
    .into_iter()
    .map(|(id, name, desc)| AgentModel::new(id, name, Some(desc)))
    .collect()
}

/// True when `flag` appears in `text` as a whole token (so `--effort` does not
/// match `--effort-x` or `x--effort`).
fn contains_flag_token(text: &str, flag: &str) -> bool {
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    text.match_indices(flag).any(|(idx, _)| {
        let before_ok = text[..idx].chars().next_back().map_or(true, |c| !is_word(c));
        let after_ok = text[idx + flag.len()..].chars().next().map_or(true, |c| !is_word(c));
        before_ok && after_ok
    })
}

/// Extracts the `(choices: "a", "b", ...)` list that the CLI help prints for
/// `flag`, following wrapped continuation lines. `None` when the option is
/// missing or lists no choices.
fn parse_flag_choices(help: &str, flag: &str) -> Option<Vec<String>> {
    let lines: Vec<&str> = help.lines().collect();
    let start = lines.iter().position(|line| {
        let trimmed = line.trim_start();
        // The option signature is the part before the column gap.
        let signature = trimmed.split("  ").next().unwrap_or(trimmed);
        trimmed.starts_with('-') && contains_flag_token(signature, flag)
    })?;

    let mut block = lines[start].to_string();
    for line in &lines[start + 1..] {
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('-') {
            break;
        }
        block.push(' ');
        block.push_str(trimmed);
    }

    let after = &block[block.find("choices:")? + "choices:".len()..];
    let list = after.split(')').next().unwrap_or(after);
    let choices: Vec<String> = list
        .split(',')
        .map(|c| c.trim().trim_matches('"').trim().to_string())
        .filter(|c| !c.is_empty())
        .collect();
    (!choices.is_empty()).then_some(choices)
}

/// Applies what `copilot --help` reveals about the installed CLI:
/// - effort levels, only when it has an `--effort` flag, on the models in
///   [`COPILOT_REASONING_MODELS`];
/// - when `--model` lists choices, hides models this version rejects and
///   returns a notice suggesting `copilot update`.
fn apply_copilot_help(models: Vec<AgentModel>, help: Option<&str>) -> (Vec<AgentModel>, Option<String>) {
    let Some(help) = help else {
        return (models, None);
    };
    let mut models = models;

    if contains_flag_token(help, "--effort") {
        let levels = parse_flag_choices(help, "--effort")
            .map(|choices| normalize_effort_levels(choices.iter().map(String::as_str)))
            .filter(|levels| !levels.is_empty())
            .unwrap_or_else(|| normalize_effort_levels(COPILOT_EFFORT_LEVELS.iter().copied()));
        for model in models
            .iter_mut()
            .filter(|m| COPILOT_REASONING_MODELS.contains(&m.id.as_str()))
        {
            model.effort_levels = levels.clone();
            model.default_effort = None;
        }
    }

    let mut notice = None;
    if let Some(choices) = parse_flag_choices(help, "--model") {
        let (supported, unsupported): (Vec<AgentModel>, Vec<AgentModel>) = models
            .into_iter()
            .partition(|m| choices.iter().any(|c| c == &m.id));
        if unsupported.is_empty() {
            models = supported;
        } else {
            let ids: Vec<&str> = unsupported.iter().map(|m| m.id.as_str()).collect();
            if supported.is_empty() {
                // Nothing matches: keep the catalog rather than offering no models.
                notice = Some(format!(
                    "This Copilot CLI version may not accept these models ({}). Run `copilot update` to get the latest models.",
                    ids.join(", ")
                ));
                models = unsupported;
            } else {
                notice = Some(format!(
                    "This Copilot CLI version does not accept some models ({}), so they are hidden. Run `copilot update` to get the latest models.",
                    ids.join(", ")
                ));
                models = supported;
            }
        }
    }

    (models, notice)
}

/// Copilot CLI records signed-in accounts (host and login only) in
/// `~/.copilot/config.json` as `loggedInUsers` / `lastLoggedInUser`
/// (snake_case in older versions). Only these keys are checked; no values are logged.
fn copilot_config_has_login(config_text: &str) -> bool {
    let Ok(config) = serde_json::from_str::<Value>(&strip_json_comments(config_text)) else {
        return false;
    };
    ["loggedInUsers", "logged_in_users", "lastLoggedInUser", "last_logged_in_user"]
        .iter()
        .any(|key| match config.get(*key) {
            Some(Value::Array(a)) => !a.is_empty(),
            Some(Value::Object(o)) => !o.is_empty(),
            Some(Value::String(s)) => !s.is_empty(),
            _ => false,
        })
}

async fn copilot_login_in(home: &Path) -> bool {
    match tokio::fs::read_to_string(home.join(".copilot").join("config.json")).await {
        Ok(text) => copilot_config_has_login(&text),
        Err(_) => false,
    }
}

async fn detect_copilot_login() -> bool {
    match dirs_home() {
        Some(home) => copilot_login_in(&home).await,
        None => false,
    }
}

// ============================================================================
// CLI configs
// ============================================================================

/// Returns the detection configurations for all supported agents.
fn get_cli_configs() -> Vec<CLIConfig> {
    vec![
        CLIConfig {
            id: "claude-code",
            name: "Claude Code",
            command: "claude",
            version_args: &["--version"],
            models: claude_code_models(),
            login_file: Some(".claude.json"),
            install_indicator_files: &[".claude/.credentials.json", ".claude/credentials.json"],
            auth_env_vars: &["ANTHROPIC_API_KEY"],
        },
        CLIConfig {
            id: "codex",
            name: "Codex",
            command: "codex",
            version_args: &["--version"],
            // Replaced by the local catalog in `detect_agent_extras`.
            models: fallback_codex_models(),
            login_file: Some(".codex/auth.json"),
            install_indicator_files: &[".codex/version.json", ".codex/config.toml"],
            auth_env_vars: &["OPENAI_API_KEY"],
        },
        CLIConfig {
            id: "gemini",
            name: "Gemini",
            command: "gemini",
            version_args: &["--version"],
            models: gemini_models(),
            login_file: Some(".gemini/oauth_creds.json"),
            install_indicator_files: &[".gemini/settings.json", ".gemini/installation_id"],
            auth_env_vars: &["GOOGLE_API_KEY", "GEMINI_API_KEY"],
        },
        CLIConfig {
            id: "copilot",
            name: "GitHub Copilot",
            command: "copilot",
            version_args: &["--version"],
            // Filtered and given effort levels in `detect_agent_extras`.
            models: copilot_models(),
            login_file: None,
            install_indicator_files: &[],
            // Token env vars Copilot CLI accepts, in its order of precedence.
            auth_env_vars: &["COPILOT_GITHUB_TOKEN", "GH_TOKEN", "GITHUB_TOKEN"],
        },
    ]
}

/// Picks the executable from `where`/`which` output. On Windows, npm-installed
/// CLIs have an extensionless shell script listed before the runnable `.cmd`,
/// so the first entry with a runnable extension wins.
fn pick_executable(lookup_output: &str, windows: bool) -> Option<String> {
    let candidates: Vec<&str> = lookup_output
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if windows {
        const RUNNABLE: &[&str] = &["exe", "cmd", "bat", "com"];
        let runnable = candidates.iter().find(|c| {
            Path::new(c)
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| RUNNABLE.iter().any(|r| r.eq_ignore_ascii_case(e)))
        });
        if let Some(found) = runnable {
            return Some(found.to_string());
        }
    }
    candidates.first().map(|c| c.to_string())
}

/// Finds the executable path for a given command.
///
/// Uses `where` on Windows, `which` on Unix.
async fn find_executable(command: &str) -> Option<String> {
    let lookup = if cfg!(windows) { "where" } else { "which" };
    let output = run_capture(lookup, &[command]).await?;

    if !output.status.success() {
        return None;
    }

    pick_executable(&String::from_utf8_lossy(&output.stdout), cfg!(windows))
}

/// Runs a command with [`DETECTION_TIMEOUT`], capturing its output. The child is
/// killed if the timeout elapses.
async fn run_capture(program: &str, args: &[&str]) -> Option<std::process::Output> {
    let mut cmd = Command::new(program);
    cmd.args(args).kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000_u32); // CREATE_NO_WINDOW
    tokio::time::timeout(DETECTION_TIMEOUT, cmd.output())
        .await
        .ok()?
        .ok()
}

/// Gets the version string from a CLI tool.
async fn get_version(exec_path: &str, args: &[&str]) -> Option<String> {
    let output = run_capture(exec_path, args).await?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .lines()
        .next()
        .map(|l| l.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Gets `--help` output (stdout and stderr). Never sends a prompt.
async fn get_help_output(exec_path: &str) -> Option<String> {
    let output = run_capture(exec_path, &["--help"]).await?;
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    (!text.trim().is_empty()).then_some(text)
}

/// Resolves a credential path relative to the home directory.
fn resolve_home_path(rel_path: &str) -> Option<PathBuf> {
    dirs_home().map(|home| home.join(rel_path))
}

/// Returns the user's home directory.
fn dirs_home() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var("USERPROFILE")
            .ok()
            .map(PathBuf::from)
            .or_else(|| std::env::var("HOME").ok().map(PathBuf::from))
    }
    #[cfg(not(windows))]
    {
        std::env::var("HOME").ok().map(PathBuf::from)
    }
}

/// Checks if a file exists.
fn file_exists(path: &PathBuf) -> bool {
    path.exists() && path.is_file()
}

/// Fast auth check: looks for login files, install indicators, or env vars.
///
/// Mirrors the TypeScript detection strategy:
/// 1. Check env vars (instant)
/// 2. Check primary login file (e.g., ~/.claude.json)
/// 3. Fall back to install indicator files
fn check_auth_fast(config: &CLIConfig) -> bool {
    // 1. Check environment variables first (instant)
    for env_var in config.auth_env_vars {
        if std::env::var(env_var).ok().filter(|v| !v.is_empty()).is_some() {
            debug!(agent = config.id, env_var, "Auth detected via env var");
            return true;
        }
    }

    // 2. Check primary login file
    if let Some(login_file) = config.login_file {
        if let Some(path) = resolve_home_path(login_file) {
            if file_exists(&path) {
                debug!(agent = config.id, path = %path.display(), "Auth detected via login file");
                return true;
            }
        }
    }

    // 3. Check install indicator files
    for indicator in config.install_indicator_files {
        if let Some(path) = resolve_home_path(indicator) {
            if file_exists(&path) {
                debug!(agent = config.id, path = %path.display(), "Auth detected via install indicator");
                return true;
            }
        }
    }

    false
}

/// Agent-specific detection results that override or extend the static config.
#[derive(Default)]
struct AgentExtras {
    /// Replaces `CLIConfig::models` when set.
    models: Option<Vec<AgentModel>>,
    notice: Option<String>,
    /// Extra auth signal, OR-ed with [`check_auth_fast`].
    authenticated: bool,
}

/// Per-agent detection. Each arm is self-contained (CLI isolation rule).
async fn detect_agent_extras(config: &CLIConfig, exec_path: &str) -> AgentExtras {
    match config.id {
        "codex" => {
            let (models, authenticated) = tokio::join!(detect_codex_models(), codex_home_has_auth());
            AgentExtras {
                models: Some(models),
                notice: None,
                authenticated,
            }
        }
        "gemini" => AgentExtras {
            notice: detect_gemini_notice().await,
            ..Default::default()
        },
        "copilot" => {
            let (help, authenticated) = tokio::join!(get_help_output(exec_path), detect_copilot_login());
            let (models, notice) = apply_copilot_help(config.models.clone(), help.as_deref());
            AgentExtras {
                models: Some(models),
                notice,
                authenticated,
            }
        }
        _ => AgentExtras::default(),
    }
}

/// Detects a single agent by its configuration.
async fn detect_single_agent(config: &CLIConfig) -> DetectedAgent {
    debug!(agent = config.id, command = config.command, "Detecting agent");

    let exec_path = match find_executable(config.command).await {
        Some(path) => path,
        None => {
            debug!(agent = config.id, "Agent not found on PATH");
            return DetectedAgent {
                id: config.id.to_string(),
                name: config.name.to_string(),
                version: None,
                installed: false,
                authenticated: false,
                models: vec![],
                notice: None,
            };
        }
    };

    debug!(agent = config.id, exec_path = %exec_path, "Agent found");

    // Version check and agent-specific detection run in parallel.
    let (version, extras) = tokio::join!(
        get_version(&exec_path, config.version_args),
        detect_agent_extras(config, &exec_path),
    );
    let authenticated = extras.authenticated || check_auth_fast(config);
    let models = extras.models.unwrap_or_else(|| config.models.clone());

    debug!(
        agent = config.id,
        ?version,
        authenticated,
        model_count = models.len(),
        has_notice = extras.notice.is_some(),
        "Agent detection complete"
    );

    DetectedAgent {
        id: config.id.to_string(),
        name: config.name.to_string(),
        version,
        installed: true,
        authenticated,
        models,
        notice: extras.notice,
    }
}

/// Global cache for agent detection results.
static CACHE: std::sync::LazyLock<RwLock<Option<(Vec<DetectedAgent>, Instant)>>> =
    std::sync::LazyLock::new(|| RwLock::new(None));

/// Bumped by [`clear_agent_cache`] so a detection that started before the clear
/// does not store its (possibly stale) results.
static CACHE_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Detects all installed coding CLI agents plus API-based agents (OpenRouter).
///
/// Results are cached for 5 minutes. All agents are detected in parallel.
/// If `db` is provided, OpenRouter authentication and models are checked.
pub async fn detect_installed_agents(db: Option<&crate::db::Database>) -> Vec<DetectedAgent> {
    // Check cache
    {
        let cache = CACHE.read().await;
        if let Some((agents, timestamp)) = cache.as_ref() {
            if timestamp.elapsed() < CACHE_TTL {
                debug!("Returning cached agent detection results");
                return agents.clone();
            }
        }
    }

    info!("Detecting installed agents");
    let generation = CACHE_GENERATION.load(Ordering::SeqCst);

    let configs = get_cli_configs();

    // Detect CLI agents and API-based agents (always "installed") in parallel
    let cli_futures: Vec<_> = configs.iter().map(detect_single_agent).collect();
    let (mut agents, openrouter_agent, minimax_agent) = tokio::join!(
        futures::future::join_all(cli_futures),
        detect_openrouter(db),
        detect_minimax(db),
    );
    agents.push(openrouter_agent);
    agents.push(minimax_agent);

    // Update cache unless it was cleared while detecting
    {
        let mut cache = CACHE.write().await;
        if CACHE_GENERATION.load(Ordering::SeqCst) == generation {
            *cache = Some((agents.clone(), Instant::now()));
        } else {
            debug!("Agent cache cleared during detection; not caching these results");
        }
    }

    let installed: Vec<_> = agents.iter().filter(|a| a.installed).collect();
    info!(
        total = agents.len(),
        installed = installed.len(),
        names = ?installed.iter().map(|a| &a.name).collect::<Vec<_>>(),
        "Agent detection complete"
    );

    agents
}

/// Detects a single agent by its type identifier.
pub async fn detect_agent(agent_type: &str) -> DetectedAgent {
    let configs = get_cli_configs();
    if let Some(config) = configs.iter().find(|c| c.id == agent_type) {
        detect_single_agent(config).await
    } else {
        DetectedAgent {
            id: agent_type.to_string(),
            name: agent_type.to_string(),
            version: None,
            installed: false,
            authenticated: false,
            models: vec![],
            notice: None,
        }
    }
}

/// Clears the agent detection cache, forcing re-detection on next call.
pub async fn clear_agent_cache() {
    let mut cache = CACHE.write().await;
    CACHE_GENERATION.fetch_add(1, Ordering::SeqCst);
    *cache = None;
    debug!("Agent detection cache cleared");
}

// ============================================================================
// OpenRouter Detection
// ============================================================================

const OPENROUTER_BASE_URL: &str = "https://openrouter.ai/api/v1";

/// Detects OpenRouter as an API-based agent.
///
/// OpenRouter is always "installed" (it's API-based, not a CLI tool).
/// Authentication is determined by whether a stored API key exists.
/// Models are fetched from the OpenRouter API when credentials are available.
async fn detect_openrouter(db: Option<&crate::db::Database>) -> DetectedAgent {
    let mut authenticated = false;
    let mut models: Vec<AgentModel> = vec![];

    if let Some(db) = db {
        // Check if OpenRouter API key exists
        match db
            .call(|conn| {
                let has_key = crate::services::secrets_service::has_secret(
                    conn,
                    "ai_api_key",
                    Some("openrouter"),
                )?;
                if !has_key {
                    return Ok((false, None));
                }
                let api_key = crate::services::secrets_service::get_secret(
                    conn,
                    "ai_api_key",
                    Some("openrouter"),
                )?;
                Ok((true, api_key))
            })
            .await
        {
            Ok((has_key, api_key_opt)) => {
                authenticated = has_key;
                if let Some(api_key) = api_key_opt {
                    models = fetch_openrouter_agent_models(&api_key).await;
                }

                // Fallback: if API fetch returned no models, try to get model from secret metadata
                if models.is_empty() && authenticated {
                    if let Ok(fallback) = db
                        .call(|conn| get_openrouter_model_from_metadata(conn))
                        .await
                    {
                        models = fallback;
                    }
                }
            }
            Err(e) => {
                warn!(error = %e, "Failed to check OpenRouter credentials");
            }
        }
    }

    DetectedAgent {
        id: "openrouter".to_string(),
        name: "OpenRouter".to_string(),
        installed: true, // Always true — API based
        version: None,
        authenticated,
        models,
        notice: None,
    }
}

/// Fetches models from the OpenRouter API and maps them to AgentModel format.
async fn fetch_openrouter_agent_models(api_key: &str) -> Vec<AgentModel> {
    #[derive(serde::Deserialize)]
    struct OpenRouterAPIModel {
        id: String,
        name: String,
        pricing: Option<OpenRouterPricing>,
        supported_parameters: Option<Vec<String>>,
    }

    #[derive(serde::Deserialize)]
    struct OpenRouterPricing {
        prompt: String,
        completion: String,
    }

    #[derive(serde::Deserialize)]
    struct ModelsResponse {
        data: Vec<OpenRouterAPIModel>,
    }

    let client = reqwest::Client::new();
    let resp = match client
        .get(format!("{OPENROUTER_BASE_URL}/models?supported_parameters=tools"))
        .header("Authorization", format!("Bearer {api_key}"))
        .header("HTTP-Referer", "https://dash-agent.local")
        .header("X-Title", "dash-agent")
        .timeout(Duration::from_secs(10))
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            warn!(error = %e, "Failed to fetch OpenRouter models");
            return vec![];
        }
    };

    if !resp.status().is_success() {
        warn!(status = %resp.status(), "OpenRouter API returned non-success status");
        return vec![];
    }

    let data: ModelsResponse = match resp.json().await {
        Ok(d) => d,
        Err(e) => {
            warn!(error = %e, "Failed to parse OpenRouter models response");
            return vec![];
        }
    };

    data.data
        .into_iter()
        .filter(|m| {
            m.supported_parameters
                .as_ref()
                .map_or(true, |params| params.iter().any(|p| p == "tools"))
        })
        .map(|m| {
            let is_free = m.pricing.as_ref().map_or(false, |p| {
                p.prompt.parse::<f64>().unwrap_or(1.0) == 0.0
                    && p.completion.parse::<f64>().unwrap_or(1.0) == 0.0
            });
            AgentModel {
                id: m.id,
                name: m.name,
                description: if is_free {
                    Some("Free".to_string())
                } else {
                    None
                },
                ..Default::default()
            }
        })
        .collect()
}

// ============================================================================
// MiniMax Detection
// ============================================================================

/// Builds a MiniMax model with its display name and effort levels from `api_client`.
fn minimax_model(id: &str) -> AgentModel {
    let (levels, default) = minimax_effort_levels(id);
    AgentModel::new(id, &minimax_display_name(id), None).with_effort(&levels, default)
}

fn minimax_fallback_models() -> Vec<AgentModel> {
    MINIMAX_FALLBACK_MODELS.iter().map(|(id, _)| minimax_model(id)).collect()
}

/// Builds models from the live ID list (newest first), dropping duplicates.
/// Falls back to the known list when no IDs remain.
fn minimax_models_from_ids(ids: &[String]) -> Vec<AgentModel> {
    let mut models: Vec<AgentModel> = Vec::with_capacity(ids.len());
    for id in ids.iter().map(|id| id.trim()).filter(|id| !id.is_empty()) {
        if !models.iter().any(|m| m.id == id) {
            models.push(minimax_model(id));
        }
    }
    if models.is_empty() {
        minimax_fallback_models()
    } else {
        models
    }
}

/// Detects MiniMax as an API-based agent.
///
/// MiniMax is always "installed" (it's API-based, not a CLI tool).
/// Authentication is determined by whether a stored API key exists. With a key,
/// the model list comes from the MiniMax API; otherwise (or on error) the known
/// list is used. The key is never logged.
async fn detect_minimax(db: Option<&crate::db::Database>) -> DetectedAgent {
    let mut authenticated = false;
    let mut api_key: Option<String> = None;

    if let Some(db) = db {
        match db
            .call(|conn| {
                let has_key = crate::services::secrets_service::has_secret(
                    conn,
                    "ai_api_key",
                    Some("minimax"),
                )?;
                if !has_key {
                    return Ok((false, None));
                }
                let key = crate::services::secrets_service::get_secret(
                    conn,
                    "ai_api_key",
                    Some("minimax"),
                )?;
                Ok((true, key))
            })
            .await
        {
            Ok((has_key, key)) => {
                authenticated = has_key;
                api_key = key.filter(|k| !k.trim().is_empty());
            }
            Err(e) => {
                warn!(error = %e, "Failed to check MiniMax credentials");
            }
        }
    }

    let models = match api_key.as_deref() {
        Some(key) => match list_minimax_models(key).await {
            Ok(ids) => minimax_models_from_ids(&ids),
            Err(e) => {
                // api_client promises errors never contain the key; redact anyway.
                let reason = e.replace(key, "[redacted]");
                warn!(error = %reason, "Failed to list MiniMax models; using known models");
                minimax_fallback_models()
            }
        },
        None => minimax_fallback_models(),
    };

    DetectedAgent {
        id: "minimax".to_string(),
        name: "MiniMax".to_string(),
        installed: true, // Always true — API based
        version: None,
        authenticated,
        models,
        notice: None,
    }
}

/// Fallback: reads the model from the OpenRouter secret metadata.
fn get_openrouter_model_from_metadata(conn: &Connection) -> Result<Vec<AgentModel>, crate::error::AppError> {
    let meta_str = crate::services::secrets_service::get_secret_metadata(
        conn,
        "ai_api_key",
        Some("openrouter"),
    )?;

    if let Some(meta_str) = meta_str {
        // metadata is stored as a JSON string
        if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&meta_str) {
            let metadata = parsed.as_object().or_else(|| {
                parsed.get("metadata").and_then(|m| m.as_object())
            });

            if let Some(metadata) = metadata {
                let model_id = metadata.get("model").and_then(|v| v.as_str());
                let model_name = metadata
                    .get("modelName")
                    .and_then(|v| v.as_str())
                    .or(model_id);
                let model_desc = metadata.get("modelDescription").and_then(|v| v.as_str());

                if let (Some(id), Some(name)) = (model_id, model_name) {
                    return Ok(vec![AgentModel::new(id, name, model_desc)]);
                }
            }
        }
    }

    Ok(vec![])
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// Temp directory removed on drop. Never touches the real home directory.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("agent-detect-test-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn write(&self, rel: &str, contents: &str) {
            let path = self.0.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn ids(models: &[AgentModel]) -> Vec<&str> {
        models.iter().map(|m| m.id.as_str()).collect()
    }

    fn find<'a>(models: &'a [AgentModel], id: &str) -> &'a AgentModel {
        models.iter().find(|m| m.id == id).unwrap_or_else(|| panic!("missing model {id}"))
    }

    fn strings(levels: &[&str]) -> Vec<String> {
        levels.iter().map(|s| s.to_string()).collect()
    }

    // ---- effort helpers ----

    #[test]
    fn effort_levels_are_filtered_deduped_and_ordered() {
        let levels = normalize_effort_levels(["max", "HIGH", "none", "low", "turbo", "high", "ultra", "minimal"]);
        assert_eq!(levels, strings(&["minimal", "low", "high", "max", "ultra"]));
    }

    #[test]
    fn default_effort_is_dropped_when_not_a_level() {
        let m = AgentModel::new("x", "X", None).with_effort(&["low", "high"], Some("medium"));
        assert_eq!(m.default_effort, None);
        let m = AgentModel::new("x", "X", None).with_effort(&["low", "high"], Some("High"));
        assert_eq!(m.default_effort.as_deref(), Some("high"));
    }

    #[test]
    fn empty_effort_and_notice_are_not_serialized() {
        let model = serde_json::to_value(AgentModel::new("a", "A", None)).unwrap();
        assert!(model.get("effort_levels").is_none());
        assert!(model.get("default_effort").is_none());

        let model = serde_json::to_value(
            AgentModel::new("a", "A", None).with_effort(&["low", "medium"], Some("medium")),
        )
        .unwrap();
        assert_eq!(model["effort_levels"], serde_json::json!(["low", "medium"]));
        assert_eq!(model["default_effort"], "medium");

        let agent = DetectedAgent {
            id: "x".into(),
            name: "X".into(),
            version: None,
            installed: true,
            authenticated: false,
            models: vec![],
            notice: None,
        };
        assert!(serde_json::to_value(agent).unwrap().get("notice").is_none());
    }

    #[test]
    fn json_comments_are_stripped_outside_strings() {
        let text = "\u{feff}// header\n{\n  \"url\": \"https://x//y\", /* block */ \"a\": 1 // trailing\n}";
        let v: Value = serde_json::from_str(&strip_json_comments(text)).unwrap();
        assert_eq!(v["url"], "https://x//y");
        assert_eq!(v["a"], 1);
    }

    // ---- Claude Code ----

    #[test]
    fn claude_code_uses_aliases_with_effort() {
        let models = claude_code_models();
        assert_eq!(ids(&models), vec!["opus", "sonnet", "fable", "haiku"]);
        for m in &models {
            assert_eq!(m.effort_levels, strings(&["low", "medium", "high", "xhigh", "max"]));
            assert_eq!(m.default_effort.as_deref(), Some("medium"));
            let desc = m.description.as_deref().unwrap();
            assert!(!desc.chars().any(|c| c.is_ascii_digit()), "description names a version: {desc}");
        }
        assert!(find(&models, "fable").description.as_deref().unwrap().contains("plan limits much faster"));
        assert!(!models.iter().any(|m| m.id.starts_with("claude-")));
    }

    // ---- Codex ----

    const CODEX_CACHE: &str = r#"{
        "fetched_at": "2026-12-10T00:00:00Z",
        "models": [
            { "slug": "hidden-model", "display_name": "Hidden", "visibility": "hide", "priority": 1,
              "default_reasoning_level": "medium",
              "supported_reasoning_levels": [{"effort": "low"}, {"effort": "medium"}, {"effort": "ultra"}] },
            { "slug": "model-b", "display_name": "Model B", "description": "Second", "visibility": "list", "priority": 4,
              "default_reasoning_level": "high",
              "supported_reasoning_levels": ["high", "low", "none", "medium", "turbo"] },
            { "slug": "model-a", "display_name": "Model A", "description": "First", "visibility": "list", "priority": 2,
              "default_reasoning_level": "medium",
              "supported_reasoning_levels": [
                  {"effort": "low", "description": "Fast"},
                  {"effort": "medium", "description": "Balanced"},
                  {"effort": "high", "description": "Deep"},
                  {"effort": "xhigh", "description": "Deeper"},
                  {"effort": "max", "description": "Deepest"}
              ] },
            { "slug": "no-effort", "visibility": "list", "priority": 9 },
            { "display_name": "malformed entry without slug", "visibility": "list", "priority": 0 }
        ]
    }"#;

    #[test]
    fn codex_cache_parses_effort_in_both_forms() {
        let models = build_codex_models(Some(CODEX_CACHE), None);
        assert_eq!(ids(&models), vec!["model-a", "model-b", "no-effort"]);

        let a = find(&models, "model-a");
        assert_eq!(a.name, "Model A");
        assert_eq!(a.description.as_deref(), Some("First"));
        assert_eq!(a.effort_levels, strings(&["low", "medium", "high", "xhigh", "max"]));
        assert_eq!(a.default_effort.as_deref(), Some("medium"));

        // String form, unknown levels dropped, reordered low → high.
        let b = find(&models, "model-b");
        assert_eq!(b.effort_levels, strings(&["low", "medium", "high"]));
        assert_eq!(b.default_effort.as_deref(), Some("high"));

        let none = find(&models, "no-effort");
        assert_eq!(none.name, "no-effort");
        assert!(none.effort_levels.is_empty());
        assert_eq!(none.default_effort, None);
    }

    #[test]
    fn codex_configured_model_missing_from_cache_goes_first_without_effort() {
        let config = "model = \"gpt-future\"\n";
        let models = build_codex_models(Some(CODEX_CACHE), Some(config));
        assert_eq!(ids(&models), vec!["gpt-future", "model-a", "model-b", "no-effort"]);
        assert_eq!(models[0].name, "gpt-future");
        assert!(models[0].effort_levels.is_empty());
        assert_eq!(models[0].default_effort, None);

        // Known from the official list: nicer name, but still no effort levels.
        let config = "model = \"gpt-6.2-astra\"\nmodel_reasoning_effort = \"high\"\n";
        let models = build_codex_models(Some(CODEX_CACHE), Some(config));
        assert_eq!(models[0].id, "gpt-6.2-astra");
        assert_eq!(models[0].name, "GPT-6.2 Astra");
        assert!(models[0].effort_levels.is_empty());
        assert_eq!(models[0].default_effort, None);
    }

    #[test]
    fn codex_configured_model_is_moved_first() {
        let models = build_codex_models(Some(CODEX_CACHE), Some("model = \"model-b\""));
        assert_eq!(ids(&models), vec!["model-b", "model-a", "no-effort"]);
    }

    #[test]
    fn codex_configured_hidden_model_keeps_catalog_effort() {
        let models = build_codex_models(Some(CODEX_CACHE), Some("model = \"hidden-model\""));
        assert_eq!(ids(&models), vec!["hidden-model", "model-a", "model-b", "no-effort"]);
        assert_eq!(models[0].name, "Hidden");
        assert_eq!(models[0].effort_levels, strings(&["low", "medium", "ultra"]));
    }

    #[test]
    fn codex_configured_effort_becomes_default_where_supported() {
        let config = "model = \"model-a\"\nmodel_reasoning_effort = \"max\"\n";
        let models = build_codex_models(Some(CODEX_CACHE), Some(config));
        assert_eq!(find(&models, "model-a").default_effort.as_deref(), Some("max"));
        // model-b does not support max: keeps its own default.
        assert_eq!(find(&models, "model-b").default_effort.as_deref(), Some("high"));
    }

    #[test]
    fn codex_falls_back_without_usable_cache() {
        for cache in [None, Some("not json"), Some(r#"{"models": []}"#)] {
            let models = build_codex_models(cache, None);
            assert_eq!(models[0].id, "gpt-6.2-astra");
            assert!(models.iter().any(|m| m.id == "gpt-6-luna"));
            for m in &models {
                assert_eq!(m.effort_levels, strings(&["low", "medium", "high"]));
                assert!(m.default_effort.is_some());
                assert!(!m.description.as_deref().unwrap().contains("catalog"));
            }
        }
        // Configured model in the fallback list is moved first.
        let models = build_codex_models(None, Some("model = \"gpt-6-luna\""));
        assert_eq!(models[0].id, "gpt-6-luna");
        assert_eq!(models[0].default_effort.as_deref(), Some("high"));
    }

    #[test]
    fn codex_reads_files_from_codex_home() {
        let dir = TempDir::new();
        dir.write("models_cache.json", CODEX_CACHE);
        dir.write("config.toml", "model = \"model-b\"\n[profiles.x]\nmodel = \"ignored\"\n");
        let models = load_codex_models(&dir.0);
        assert_eq!(ids(&models), vec!["model-b", "model-a", "no-effort"]);

        let empty = TempDir::new();
        assert_eq!(load_codex_models(&empty.0)[0].id, "gpt-6.2-astra");
    }

    #[test]
    fn codex_home_respects_env_override() {
        let home = PathBuf::from("home");
        assert_eq!(
            codex_home_from(Some(OsString::from("custom")), Some(home.clone())),
            Some(PathBuf::from("custom"))
        );
        assert_eq!(codex_home_from(Some(OsString::new()), Some(home.clone())), Some(home.join(".codex")));
        assert_eq!(codex_home_from(None, Some(home.clone())), Some(home.join(".codex")));
        assert_eq!(codex_home_from(None, None), None);
    }

    // ---- Gemini ----

    #[test]
    fn gemini_lists_aliases_without_effort() {
        let models = gemini_models();
        assert_eq!(ids(&models), vec!["auto", "pro", "flash", "flash-lite"]);
        assert!(models.iter().all(|m| m.effort_levels.is_empty() && m.default_effort.is_none()));
    }

    #[test]
    fn gemini_notice_for_personal_oauth_in_both_shapes() {
        let legacy = r#"{ "theme": "Default", "selectedAuthType": "oauth-personal" }"#;
        let nested = r#"{ "security": { "auth": { "selectedType": "oauth-personal" } } }"#;
        assert_eq!(gemini_notice_from_settings(legacy).as_deref(), Some(GEMINI_PERSONAL_ACCOUNT_NOTICE));
        assert_eq!(gemini_notice_from_settings(nested).as_deref(), Some(GEMINI_PERSONAL_ACCOUNT_NOTICE));

        // JSON with comments, as Gemini CLI allows.
        let commented = "{\n // auth\n \"selectedAuthType\": \"oauth-personal\"\n}";
        assert!(gemini_notice_from_settings(commented).is_some());
    }

    #[test]
    fn gemini_no_notice_for_other_auth() {
        assert_eq!(gemini_notice_from_settings(r#"{ "selectedAuthType": "gemini-api-key" }"#), None);
        assert_eq!(gemini_notice_from_settings(r#"{ "security": { "auth": { "selectedType": "vertex-ai" } } }"#), None);
        assert_eq!(gemini_notice_from_settings("{}"), None);
        assert_eq!(gemini_notice_from_settings("not json"), None);
        // Newer key wins over a stale legacy key.
        let both = r#"{ "selectedAuthType": "oauth-personal", "security": { "auth": { "selectedType": "gemini-api-key" } } }"#;
        assert_eq!(gemini_notice_from_settings(both), None);
    }

    #[tokio::test]
    async fn gemini_notice_reads_settings_file() {
        let home = TempDir::new();
        assert_eq!(gemini_notice_in(&home.0).await, None);
        home.write(".gemini/settings.json", r#"{ "security": { "auth": { "selectedType": "oauth-personal" } } }"#);
        assert!(gemini_notice_in(&home.0).await.is_some());
    }

    // ---- Copilot ----

    /// Excerpt of `copilot --help` from Copilot CLI 0.0.411 (no `--effort` flag).
    const COPILOT_HELP_0_0_411: &str = r#"Usage: copilot [options] [command]

Options:
  --max-autopilot-continues <count>   Maximum number of continuation messages in
                                      autopilot mode (default: unlimited)
  --model <model>                     Set the AI model to use (choices:
                                      "claude-sonnet-4.6", "claude-sonnet-4.5",
                                      "claude-haiku-4.5", "claude-opus-4.6",
                                      "gpt-5.3-codex", "gpt-5.2-codex",
                                      "gpt-5.1-codex-mini", "gpt-5-mini",
                                      "gpt-4.1")
  --no-alt-screen                     Disable the terminal alternate screen
                                      buffer
"#;

    const COPILOT_HELP_WITH_EFFORT: &str = r#"Options:
  --effort <level>                    Set the reasoning effort
  --model <model>                     Set the AI model to use
"#;

    const COPILOT_HELP_WITH_EFFORT_CHOICES: &str = r#"Options:
  --effort <level>                    Set the reasoning effort (choices: "low",
                                      "medium", "high", "turbo")
  --model <model>                     Set the AI model to use
"#;

    #[test]
    fn copilot_lists_expected_models() {
        let models = copilot_models();
        assert_eq!(
            ids(&models),
            vec!["auto", "gpt-5.3-codex", "claude-sonnet-4.6", "claude-haiku-4.5", "claude-opus-5.5", "gpt-6-astra"]
        );
        assert!(models.iter().all(|m| m.effort_levels.is_empty()));
    }

    #[test]
    fn copilot_without_effort_flag_offers_no_effort() {
        let (models, _) = apply_copilot_help(copilot_models(), Some(COPILOT_HELP_0_0_411));
        assert!(models.iter().all(|m| m.effort_levels.is_empty()));

        let (models, notice) = apply_copilot_help(copilot_models(), None);
        assert_eq!(models.len(), 6);
        assert!(models.iter().all(|m| m.effort_levels.is_empty()));
        assert_eq!(notice, None);

        // A differently named flag does not count.
        let help = "  --reasoning-effort <level>   Effort\n  --effort-mode <m>   Other";
        let (models, _) = apply_copilot_help(copilot_models(), Some(help));
        assert!(models.iter().all(|m| m.effort_levels.is_empty()));
    }

    #[test]
    fn copilot_effort_flag_enables_levels_on_reasoning_models_only() {
        let (models, notice) = apply_copilot_help(copilot_models(), Some(COPILOT_HELP_WITH_EFFORT));
        assert_eq!(notice, None);
        assert_eq!(models.len(), 6);
        for id in COPILOT_REASONING_MODELS {
            assert_eq!(find(&models, id).effort_levels, strings(COPILOT_EFFORT_LEVELS));
        }
        assert!(find(&models, "auto").effort_levels.is_empty());
        assert!(find(&models, "claude-haiku-4.5").effort_levels.is_empty());
    }

    #[test]
    fn copilot_effort_choices_from_help_are_used_and_filtered() {
        let (models, _) = apply_copilot_help(copilot_models(), Some(COPILOT_HELP_WITH_EFFORT_CHOICES));
        assert_eq!(find(&models, "gpt-6-astra").effort_levels, strings(&["low", "medium", "high"]));
        assert!(find(&models, "auto").effort_levels.is_empty());
    }

    #[test]
    fn copilot_hides_models_the_installed_cli_rejects() {
        let (models, notice) = apply_copilot_help(copilot_models(), Some(COPILOT_HELP_0_0_411));
        assert_eq!(ids(&models), vec!["gpt-5.3-codex", "claude-sonnet-4.6", "claude-haiku-4.5"]);
        let notice = notice.expect("notice expected");
        assert!(notice.contains("auto") && notice.contains("claude-opus-5.5") && notice.contains("gpt-6-astra"));
        assert!(notice.contains("copilot update"));
    }

    #[test]
    fn copilot_keeps_catalog_when_no_choice_matches() {
        let help = "  --model <model>   Model (choices: \"other-1\", \"other-2\")\n";
        let (models, notice) = apply_copilot_help(copilot_models(), Some(help));
        assert_eq!(models.len(), 6);
        assert!(notice.is_some());
    }

    #[test]
    fn flag_choices_parse_wrapped_help() {
        let choices = parse_flag_choices(COPILOT_HELP_0_0_411, "--model").unwrap();
        assert_eq!(choices.first().map(String::as_str), Some("claude-sonnet-4.6"));
        assert_eq!(choices.last().map(String::as_str), Some("gpt-4.1"));
        assert_eq!(choices.len(), 9);
        assert_eq!(parse_flag_choices(COPILOT_HELP_WITH_EFFORT, "--model"), None);
        assert_eq!(parse_flag_choices(COPILOT_HELP_0_0_411, "--effort"), None);
    }

    #[test]
    fn copilot_login_detected_from_config_keys() {
        let camel = "// User settings belong in settings.json.\n{ \"loggedInUsers\": [{\"host\": \"https://github.com\", \"login\": \"someone\"}] }";
        let snake = r#"{ "last_logged_in_user": {"host": "https://github.com", "login": "someone"} }"#;
        assert!(copilot_config_has_login(camel));
        assert!(copilot_config_has_login(snake));
        assert!(!copilot_config_has_login(r#"{ "loggedInUsers": [], "trustedFolders": [] }"#));
        assert!(!copilot_config_has_login(r#"{ "trustedFolders": ["C:\\x"] }"#));
        assert!(!copilot_config_has_login("garbage"));
    }

    #[tokio::test]
    async fn copilot_login_reads_config_file() {
        let home = TempDir::new();
        assert!(!copilot_login_in(&home.0).await);
        home.write(".copilot/config.json", r#"{ "lastLoggedInUser": {"host": "https://github.com", "login": "x"} }"#);
        assert!(copilot_login_in(&home.0).await);
    }

    // ---- executable lookup ----

    #[test]
    fn windows_prefers_runnable_extension() {
        let out = "C:\\nodejs\\copilot\r\nC:\\nodejs\\copilot.cmd\r\nC:\\other\\copilot.exe\r\n";
        assert_eq!(pick_executable(out, true).as_deref(), Some("C:\\nodejs\\copilot.cmd"));
        assert_eq!(pick_executable(out, false).as_deref(), Some("C:\\nodejs\\copilot"));
        assert_eq!(pick_executable("C:\\x\\tool\n", true).as_deref(), Some("C:\\x\\tool"));
        assert_eq!(pick_executable("\n", true), None);
    }

    // ---- MiniMax ----

    #[test]
    fn minimax_fallback_uses_api_client_catalog() {
        let models = minimax_fallback_models();
        assert_eq!(models.len(), MINIMAX_FALLBACK_MODELS.len());
        for (model, (id, name)) in models.iter().zip(MINIMAX_FALLBACK_MODELS) {
            assert_eq!(model.id, *id);
            assert_eq!(model.name, *name);
            let (levels, _) = minimax_effort_levels(id);
            assert_eq!(model.effort_levels, normalize_effort_levels(levels));
        }
    }

    #[test]
    fn minimax_live_ids_are_deduped_and_fall_back_when_empty() {
        let first = MINIMAX_FALLBACK_MODELS[0].0.to_string();
        let models = minimax_models_from_ids(&[first.clone(), "MiniMax-Unknown".into(), first.clone()]);
        assert_eq!(ids(&models), vec![first.as_str(), "MiniMax-Unknown"]);
        assert!(models[1].effort_levels.is_empty());
        assert_eq!(minimax_models_from_ids(&[]).len(), MINIMAX_FALLBACK_MODELS.len());
    }
}
