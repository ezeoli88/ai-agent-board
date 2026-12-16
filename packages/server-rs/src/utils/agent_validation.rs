//! Validation and run-time sanitization of per-entity agent configuration
//! (`agent_model`, `agent_effort`) for tasks and specs, and of the agent a
//! task runs with ([`task_agent_type`], [`task_agent`]).
//!
//! Two layers:
//! - **Input validation** (`validate_agent_config`): enforced on REST/MCP
//!   create/update and again right before spawning any agent process. The
//!   model ID whitelist is a security boundary: on Windows the model string is
//!   embedded in a PowerShell `-Command` string (Codex) and a `cmd /C` string
//!   (Copilot), so shell metacharacters must never reach it.
//! - **Catalog sanitization** (`sanitize_against_catalog`): at run time, a
//!   stored model/effort that the detected agent no longer offers is dropped
//!   (with a warning) so the CLI falls back to its own defaults instead of
//!   failing.

use crate::agent::types::AgentType;
use crate::error::AppError;
use crate::models::task::Task;
use crate::services::agent_detection_service::{self, DetectedAgent};
use crate::services::settings_service;
use crate::AppState;

/// The only accepted reasoning-effort values. `None`/absent means "Default":
/// no effort flag is passed and the CLI uses its own configuration.
pub const EFFORT_LEVELS: &[&str] = &["minimal", "low", "medium", "high", "xhigh", "max", "ultra"];

/// Maximum accepted length of a model ID.
pub const MAX_MODEL_ID_LEN: usize = 128;

/// Returns true if `model` matches `^[A-Za-z0-9._:/\[\]-]{1,128}$` and does not
/// start with `-` (a leading dash could be parsed by a CLI as a flag).
pub fn is_valid_model_id(model: &str) -> bool {
    // All allowed characters are ASCII, so byte length == char length.
    !model.is_empty()
        && model.len() <= MAX_MODEL_ID_LEN
        && !model.starts_with('-')
        && model.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b'.' | b'_' | b':' | b'/' | b'[' | b']' | b'-')
        })
}

/// Returns true if `effort` is one of [`EFFORT_LEVELS`].
pub fn is_valid_effort(effort: &str) -> bool {
    EFFORT_LEVELS.contains(&effort)
}

/// Validates an optional model ID. `None` is always valid.
pub fn validate_agent_model(model: Option<&str>) -> Result<(), AppError> {
    match model {
        Some(m) if !is_valid_model_id(m) => Err(AppError::Validation(format!(
            "Invalid agent_model: must be 1-{MAX_MODEL_ID_LEN} characters of letters, digits \
             or . _ : / [ ] - (and must not start with '-'); got {:?}",
            truncate_for_message(m)
        ))),
        _ => Ok(()),
    }
}

/// Validates an optional effort level. `None` is always valid.
pub fn validate_agent_effort(effort: Option<&str>) -> Result<(), AppError> {
    match effort {
        Some(e) if !is_valid_effort(e) => Err(AppError::Validation(format!(
            "Invalid agent_effort: must be one of {} or null; got {:?}",
            EFFORT_LEVELS.join(", "),
            truncate_for_message(e)
        ))),
        _ => Ok(()),
    }
}

/// Validates both `agent_model` and `agent_effort`.
pub fn validate_agent_config(model: Option<&str>, effort: Option<&str>) -> Result<(), AppError> {
    validate_agent_model(model)?;
    validate_agent_effort(effort)
}

/// The agents a task can run with: one runner each, see [`AgentType`].
const TASK_AGENTS: &str = "Pick Claude Code, Codex, Copilot, Gemini or MiniMax.";

/// The agent a task's `agent_type` names, Claude Code for none (a task with
/// none runs with the default agent of Settings when one can run tasks: see
/// [`task_agent`]). A name the server has no runner for (OpenRouter, which is
/// only set up and detected, or any unknown one) is a validation error, never
/// a silent switch to Claude Code. Checked when a task is created or edited
/// (REST and MCP) and again before each run of its agent ([`task_agent`]), for
/// rows stored before the check existed.
pub fn task_agent_type(agent_type: Option<&str>) -> Result<AgentType, AppError> {
    let Some(agent) = agent_type else {
        return Ok(AgentType::ClaudeCode);
    };
    agent.parse().map_err(|_| {
        AppError::Validation(match agent {
            "openrouter" => format!("OpenRouter can't run tasks. {TASK_AGENTS}"),
            other => format!("Unknown agent {:?}. {TASK_AGENTS}", truncate_for_message(other)),
        })
    })
}

/// The agent a standard task runs with, and that agent's model and effort
/// (`None`: the agent's own default). They are validated and checked against
/// the detected catalog later, by [`resolve_agent_config_for_run`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskAgent {
    pub agent_type: AgentType,
    pub model: Option<String>,
    pub effort: Option<String>,
}

/// The default agent and model chosen in Settings (`default_agent_type` and
/// `default_agent_model` in `user_settings`). Settings has no effort.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DefaultAgent {
    pub agent_type: Option<String>,
    pub model: Option<String>,
}

/// What a standard task stored with `agent_type`, `model` and `effort` runs with.
///
/// - With its own agent: that agent ([`task_agent_type`], an error for one that
///   can't run tasks) with the task's own model and effort.
/// - With none ("Default" in the dashboard): the `default` agent of Settings,
///   with the task's own model and effort if it has them, else the default's
///   model. A default model that is no model ID ([`is_valid_model_id`]) is left
///   out: Settings stores any text.
/// - With none and no default that can run tasks (none set, OpenRouter, an
///   unknown name): Claude Code with the task's own model and effort, never the
///   default's model, which is another agent's.
pub fn task_agent(
    agent_type: Option<&str>,
    model: Option<&str>,
    effort: Option<&str>,
    default: &DefaultAgent,
) -> Result<TaskAgent, AppError> {
    let own = |agent_type| TaskAgent {
        agent_type,
        model: model.map(str::to_string),
        effort: effort.map(str::to_string),
    };
    if agent_type.is_some() {
        return task_agent_type(agent_type).map(own);
    }
    let Some(default_agent) = default.agent_type.as_deref().and_then(|a| a.parse::<AgentType>().ok()) else {
        return Ok(own(AgentType::ClaudeCode));
    };
    let mut agent = own(default_agent);
    if agent.model.is_none() {
        agent.model = default.model.clone().filter(|m| {
            let valid = is_valid_model_id(m);
            if !valid {
                tracing::warn!(model = %truncate_for_message(m), "Default model of Settings is no model ID; left out");
            }
            valid
        });
    }
    Ok(agent)
}

/// [`task_agent`] for `task`, with the default agent stored in Settings.
pub async fn task_agent_for_run(state: &AppState, task: &Task) -> Result<TaskAgent, AppError> {
    let (agent_type, model) = state.db.call(|conn| settings_service::get_default_agent(conn)).await?;
    task_agent(
        task.agent_type.as_deref(),
        task.agent_model.as_deref(),
        task.agent_effort.as_deref(),
        &DefaultAgent { agent_type, model },
    )
}

/// Caps user-provided values echoed back in error messages.
fn truncate_for_message(value: &str) -> String {
    const MAX: usize = 64;
    if value.chars().count() > MAX {
        let mut s: String = value.chars().take(MAX).collect();
        s.push('…');
        s
    } else {
        value.to_string()
    }
}

/// Model/effort to actually run with after checking the detected catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SanitizedAgentConfig {
    pub model: Option<String>,
    pub effort: Option<String>,
    /// Human-readable warnings for every value that was dropped.
    pub warnings: Vec<String>,
}

/// Checks a stored model/effort against the detected agent catalog.
///
/// - Agent not present in `agents`, or its model list is empty: nothing is
///   dropped (we can't tell what's valid).
/// - `model` not in the agent's model list: dropped (CLI default model is used).
/// - `effort` set:
///   - with a known model: dropped unless that model's `effort_levels`
///     contains it (empty `effort_levels` = model doesn't support effort);
///   - with no model (CLI default): dropped unless at least one of the agent's
///     models supports it.
pub fn sanitize_against_catalog(
    agent_id: &str,
    model: Option<&str>,
    effort: Option<&str>,
    agents: &[DetectedAgent],
) -> SanitizedAgentConfig {
    let mut result = SanitizedAgentConfig {
        model: model.map(str::to_string),
        effort: effort.map(str::to_string),
        warnings: Vec::new(),
    };

    let Some(agent) = agents.iter().find(|a| a.id == agent_id) else {
        return result;
    };
    if agent.models.is_empty() {
        return result;
    }

    // Model check
    let resolved_model = match model {
        Some(m) => match agent.models.iter().find(|am| am.id == m) {
            Some(am) => Some(am),
            None => {
                result.warnings.push(format!(
                    "Model '{m}' is not available for {}; running with the agent's default model instead.",
                    agent.name
                ));
                result.model = None;
                None
            }
        },
        None => None,
    };

    // Effort check
    if let Some(e) = effort {
        let supported = match resolved_model {
            Some(am) => am.effort_levels.iter().any(|lvl| lvl == e),
            None => agent
                .models
                .iter()
                .any(|am| am.effort_levels.iter().any(|lvl| lvl == e)),
        };
        if !supported {
            let target = match resolved_model {
                Some(am) => format!("model '{}'", am.id),
                None => format!("{}'s default model", agent.name),
            };
            result.warnings.push(format!(
                "Reasoning effort '{e}' is not supported by {target}; running with the default effort instead."
            ));
            result.effort = None;
        }
    }

    result
}

/// Resolves the model/effort to use for an agent run (task or spec).
///
/// 1. Hard-validates both values (defense in depth: rejects anything that
///    could have reached the DB before validation existed).
/// 2. Sanitizes them against the currently detected agent catalog, emitting a
///    `warn` log on the entity's SSE stream for every dropped value.
///
/// Returns `(model, effort)` to put into the runner options.
pub async fn resolve_agent_config_for_run(
    state: &AppState,
    entity_id: &str,
    agent_type: &AgentType,
    model: Option<&str>,
    effort: Option<&str>,
) -> Result<(Option<String>, Option<String>), AppError> {
    let sanitized = resolve_agent_config(state, agent_type, model, effort).await?;

    for warning in &sanitized.warnings {
        tracing::warn!(entity_id = %entity_id, agent = %agent_type, "{warning}");
        state
            .sse_emitter
            .emit_log(entity_id, "warn", warning, None)
            .await;
    }

    Ok((sanitized.model, sanitized.effort))
}

/// Like [`resolve_agent_config_for_run`] but emits nothing: the caller shows
/// `warnings` itself, at the point of its choosing (a spec run shows them
/// after its run boundary, or the replay would hide them).
pub async fn resolve_agent_config(
    state: &AppState,
    agent_type: &AgentType,
    model: Option<&str>,
    effort: Option<&str>,
) -> Result<SanitizedAgentConfig, AppError> {
    validate_agent_config(model, effort)?;

    if model.is_none() && effort.is_none() {
        return Ok(SanitizedAgentConfig { model: None, effort: None, warnings: Vec::new() });
    }

    let agents = agent_detection_service::detect_installed_agents(Some(&state.db)).await;
    Ok(sanitize_against_catalog(agent_type.as_str(), model, effort, &agents))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::agent_detection_service::AgentModel;

    // ---- model ID validation ----

    #[test]
    fn valid_model_ids() {
        for id in [
            "opus",
            "opus[1m]",
            "claude-opus-4-6",
            "anthropic/claude-x:free",
            "gpt-5.2-codex",
            "MiniMax-M2",
            "gemini-2.5-pro",
            "a",
            "models/gemini_2.5",
        ] {
            assert!(is_valid_model_id(id), "expected valid: {id}");
            assert!(validate_agent_model(Some(id)).is_ok());
        }
        assert!(is_valid_model_id(&"a".repeat(MAX_MODEL_ID_LEN)));
    }

    #[test]
    fn invalid_model_ids() {
        for id in [
            "",
            "x' ; calc",
            "x'; calc",
            "x\"; calc",
            "x & calc",
            "x&calc",
            "x|calc",
            "x;calc",
            "$(calc)",
            "`calc`",
            "x%PATH%",
            "x^y",
            "x<y",
            "x>y",
            "x(y)",
            "x!y",
            "model name",
            "model\tname",
            "model\nname",
            "x$p",
            "x{y}",
            "x,y",
            "x\\y",
            "x'",
            "--dangerously-skip-permissions",
            "-m",
            "modèle",
        ] {
            assert!(!is_valid_model_id(id), "expected invalid: {id:?}");
            assert!(matches!(
                validate_agent_model(Some(id)),
                Err(AppError::Validation(_))
            ));
        }
        assert!(!is_valid_model_id(&"a".repeat(MAX_MODEL_ID_LEN + 1)));
    }

    #[test]
    fn none_model_is_valid() {
        assert!(validate_agent_model(None).is_ok());
    }

    // ---- effort vocabulary ----

    #[test]
    fn effort_vocabulary() {
        for e in ["minimal", "low", "medium", "high", "xhigh", "max", "ultra"] {
            assert!(is_valid_effort(e), "expected valid effort: {e}");
            assert!(validate_agent_effort(Some(e)).is_ok());
        }
        assert_eq!(EFFORT_LEVELS.len(), 7);
    }

    #[test]
    fn invalid_efforts() {
        for e in ["", "High", "HIGH", "none", "default", "extreme", "high ", " high", "x-high", "high;calc"] {
            assert!(!is_valid_effort(e), "expected invalid effort: {e:?}");
            assert!(matches!(
                validate_agent_effort(Some(e)),
                Err(AppError::Validation(_))
            ));
        }
        assert!(validate_agent_effort(None).is_ok());
    }

    #[test]
    fn validate_agent_config_checks_both() {
        assert!(validate_agent_config(Some("opus"), Some("high")).is_ok());
        assert!(validate_agent_config(None, None).is_ok());
        assert!(validate_agent_config(Some("x' ; calc"), Some("high")).is_err());
        assert!(validate_agent_config(Some("opus"), Some("turbo")).is_err());
    }

    // ---- task agent type ----

    #[test]
    fn task_agent_type_defaults_to_claude_code_and_parses_every_runnable_agent() {
        assert_eq!(task_agent_type(None).unwrap(), AgentType::ClaudeCode);
        for agent in [
            AgentType::ClaudeCode,
            AgentType::Codex,
            AgentType::Copilot,
            AgentType::Gemini,
            AgentType::MiniMax,
        ] {
            assert_eq!(task_agent_type(Some(agent.as_str())).unwrap(), agent);
        }
    }

    #[test]
    fn task_agent_type_rejects_openrouter_and_unknown_agents() {
        let pick = "Pick Claude Code, Codex, Copilot, Gemini or MiniMax.";
        let long = "x".repeat(500);
        for (agent, expected) in [
            ("openrouter", format!("OpenRouter can't run tasks. {pick}")),
            ("bogus", format!("Unknown agent \"bogus\". {pick}")),
            ("", format!("Unknown agent \"\". {pick}")),
            ("Claude-Code", format!("Unknown agent \"Claude-Code\". {pick}")),
            (long.as_str(), format!("Unknown agent \"{}…\". {pick}", "x".repeat(64))),
        ] {
            match task_agent_type(Some(agent)) {
                Err(AppError::Validation(msg)) => assert_eq!(msg, expected),
                other => panic!("{agent:?}: expected a validation error, got {other:?}"),
            }
        }
    }

    // ---- the agent, model and effort a task runs with ----

    fn default_agent(agent_type: Option<&str>, model: Option<&str>) -> DefaultAgent {
        DefaultAgent { agent_type: agent_type.map(String::from), model: model.map(String::from) }
    }

    fn runs(agent_type: AgentType, model: Option<&str>, effort: Option<&str>) -> TaskAgent {
        TaskAgent { agent_type, model: model.map(String::from), effort: effort.map(String::from) }
    }

    #[test]
    fn a_task_without_an_agent_runs_with_the_default_agent_and_its_model() {
        let codex = default_agent(Some("codex"), Some("gpt-5.2-codex"));
        assert_eq!(task_agent(None, None, None, &codex).unwrap(), runs(AgentType::Codex, Some("gpt-5.2-codex"), None));
        // A model or an effort of the task's own comes first.
        assert_eq!(
            task_agent(None, Some("gpt-5-mini"), Some("high"), &codex).unwrap(),
            runs(AgentType::Codex, Some("gpt-5-mini"), Some("high"))
        );
        // A default without a model: the agent's own default model.
        for agent in [
            AgentType::ClaudeCode,
            AgentType::Codex,
            AgentType::Copilot,
            AgentType::Gemini,
            AgentType::MiniMax,
        ] {
            let default = default_agent(Some(agent.as_str()), None);
            assert_eq!(task_agent(None, None, None, &default).unwrap(), runs(agent, None, None));
        }
    }

    #[test]
    fn a_task_with_its_own_agent_runs_with_it_whatever_the_default() {
        let codex = default_agent(Some("codex"), Some("gpt-5.2-codex"));
        assert_eq!(task_agent(Some("gemini"), None, None, &codex).unwrap(), runs(AgentType::Gemini, None, None));
        assert_eq!(
            task_agent(Some("claude-code"), Some("opus"), Some("max"), &codex).unwrap(),
            runs(AgentType::ClaudeCode, Some("opus"), Some("max"))
        );
        // Its own agent is the default's: still only its own model.
        assert_eq!(task_agent(Some("codex"), None, None, &codex).unwrap(), runs(AgentType::Codex, None, None));
    }

    #[test]
    fn a_task_without_an_agent_runs_claude_code_when_no_default_agent_can_run_tasks() {
        for default in [
            DefaultAgent::default(),
            default_agent(None, Some("opus")),
            default_agent(Some("openrouter"), Some("anthropic/claude-x:free")),
            default_agent(Some("bogus"), Some("gpt-5.2-codex")),
            default_agent(Some(""), None),
        ] {
            assert_eq!(task_agent(None, None, None, &default).unwrap(), runs(AgentType::ClaudeCode, None, None), "{default:?}");
            assert_eq!(
                task_agent(None, Some("opus"), Some("high"), &default).unwrap(),
                runs(AgentType::ClaudeCode, Some("opus"), Some("high")),
                "{default:?}"
            );
        }
    }

    /// Settings stores any text as the default model; one that is no model ID
    /// never reaches a command line, and is no reason to fail the task.
    #[test]
    fn a_default_model_that_is_no_model_id_is_left_out() {
        let default = default_agent(Some("codex"), Some("x' ; calc"));
        assert_eq!(task_agent(None, None, None, &default).unwrap(), runs(AgentType::Codex, None, None));
    }

    #[test]
    fn a_task_with_an_agent_that_cannot_run_tasks_fails_whatever_the_default() {
        let codex = default_agent(Some("codex"), Some("gpt-5.2-codex"));
        let pick = "Pick Claude Code, Codex, Copilot, Gemini or MiniMax.";
        for (agent, expected) in [
            ("openrouter", format!("OpenRouter can't run tasks. {pick}")),
            ("bogus", format!("Unknown agent \"bogus\". {pick}")),
        ] {
            match task_agent(Some(agent), None, None, &codex) {
                Err(AppError::Validation(msg)) => assert_eq!(msg, expected),
                other => panic!("{agent:?}: expected a validation error, got {other:?}"),
            }
        }
    }

    #[test]
    fn error_message_truncates_long_input() {
        let long = "'".repeat(500);
        let Err(AppError::Validation(msg)) = validate_agent_model(Some(&long)) else {
            panic!("expected validation error");
        };
        assert!(msg.len() < 400, "message too long: {}", msg.len());
    }

    // ---- catalog sanitization ----

    fn model(id: &str, efforts: &[&str]) -> AgentModel {
        AgentModel {
            id: id.to_string(),
            name: id.to_string(),
            description: None,
            effort_levels: efforts.iter().map(|s| s.to_string()).collect(),
            default_effort: None,
        }
    }

    fn agent(id: &str, models: Vec<AgentModel>) -> DetectedAgent {
        DetectedAgent {
            id: id.to_string(),
            name: id.to_string(),
            version: None,
            installed: true,
            authenticated: true,
            models,
            notice: None,
        }
    }

    fn catalog() -> Vec<DetectedAgent> {
        vec![
            agent(
                "codex",
                vec![
                    model("gpt-5.2-codex", &["low", "medium", "high", "xhigh"]),
                    model("gpt-5-mini", &["minimal", "low", "medium", "high"]),
                ],
            ),
            agent("gemini", vec![model("gemini-2.5-pro", &[])]),
            agent("copilot", vec![]),
        ]
    }

    #[test]
    fn keeps_valid_model_and_effort() {
        let r = sanitize_against_catalog("codex", Some("gpt-5.2-codex"), Some("xhigh"), &catalog());
        assert_eq!(r.model.as_deref(), Some("gpt-5.2-codex"));
        assert_eq!(r.effort.as_deref(), Some("xhigh"));
        assert!(r.warnings.is_empty());
    }

    #[test]
    fn drops_unknown_model() {
        let r = sanitize_against_catalog("codex", Some("gpt-4-old"), None, &catalog());
        assert_eq!(r.model, None);
        assert_eq!(r.warnings.len(), 1);
        assert!(r.warnings[0].contains("gpt-4-old"));
    }

    #[test]
    fn drops_effort_unsupported_by_model() {
        let r = sanitize_against_catalog("codex", Some("gpt-5-mini"), Some("xhigh"), &catalog());
        assert_eq!(r.model.as_deref(), Some("gpt-5-mini"));
        assert_eq!(r.effort, None);
        assert_eq!(r.warnings.len(), 1);
    }

    #[test]
    fn drops_effort_when_model_has_no_effort_levels() {
        let r = sanitize_against_catalog("gemini", Some("gemini-2.5-pro"), Some("high"), &catalog());
        assert_eq!(r.model.as_deref(), Some("gemini-2.5-pro"));
        assert_eq!(r.effort, None);
        assert_eq!(r.warnings.len(), 1);
    }

    #[test]
    fn effort_without_model_checks_any_model() {
        let r = sanitize_against_catalog("codex", None, Some("minimal"), &catalog());
        assert_eq!(r.effort.as_deref(), Some("minimal"));
        assert!(r.warnings.is_empty());

        let r = sanitize_against_catalog("codex", None, Some("ultra"), &catalog());
        assert_eq!(r.effort, None);
        assert_eq!(r.warnings.len(), 1);
    }

    #[test]
    fn dropped_model_then_effort_checked_against_any_model() {
        let r = sanitize_against_catalog("codex", Some("gone"), Some("high"), &catalog());
        assert_eq!(r.model, None);
        assert_eq!(r.effort.as_deref(), Some("high"));
        assert_eq!(r.warnings.len(), 1);

        let r = sanitize_against_catalog("codex", Some("gone"), Some("max"), &catalog());
        assert_eq!(r.model, None);
        assert_eq!(r.effort, None);
        assert_eq!(r.warnings.len(), 2);
    }

    #[test]
    fn unknown_agent_or_empty_catalog_keeps_everything() {
        let r = sanitize_against_catalog("claude-code", Some("opus"), Some("max"), &catalog());
        assert_eq!(r.model.as_deref(), Some("opus"));
        assert_eq!(r.effort.as_deref(), Some("max"));
        assert!(r.warnings.is_empty());

        let r = sanitize_against_catalog("copilot", Some("whatever"), Some("high"), &catalog());
        assert_eq!(r.model.as_deref(), Some("whatever"));
        assert_eq!(r.effort.as_deref(), Some("high"));
        assert!(r.warnings.is_empty());
    }
}
