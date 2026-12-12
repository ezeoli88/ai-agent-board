use serde::{Deserialize, Serialize};

use crate::error::AppError;
use crate::models::sdd::{
    BriefState, GeneratedTask, RefineMessage, SpecStage, Validation, ValidationOverride,
};

/// Agents that may run spec stages: the CLIs that can be made read-only by
/// their own flags (see `agent::cli_runner::build_cli_command`). MiniMax has
/// no read-only mode, so it is left out.
pub const SPEC_AGENT_TYPES: [&str; 4] = ["claude-code", "codex", "copilot", "gemini"];

/// Checks that a spec's agent can run spec stages read-only. `None` is fine:
/// a spec with no agent runs with Claude Code.
pub fn ensure_spec_agent(agent_type: Option<&str>) -> Result<(), AppError> {
    match agent_type {
        Some(agent) if !SPEC_AGENT_TYPES.contains(&agent) => Err(AppError::Validation(format!(
            "{agent} can't run specs read-only. Pick Claude Code, Codex, Copilot or Gemini."
        ))),
        _ => Ok(()),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpecStatus {
    #[serde(rename = "draft")]
    Draft,
    #[serde(rename = "generating")]
    Generating,
    #[serde(rename = "ready")]
    Ready,
    #[serde(rename = "failed")]
    Failed,
    #[serde(rename = "cancelled")]
    Cancelled,
}

impl SpecStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Generating => "generating",
            Self::Ready => "ready",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

impl std::fmt::Display for SpecStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for SpecStatus {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "draft" => Ok(Self::Draft),
            "generating" => Ok(Self::Generating),
            "ready" => Ok(Self::Ready),
            "failed" => Ok(Self::Failed),
            "cancelled" => Ok(Self::Cancelled),
            other => Err(format!("unknown spec status: '{other}'")),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Spec {
    pub id: String,
    pub repository_id: String,
    pub title: String,
    pub user_input: String,
    pub draft_spec: Option<String>,
    pub final_spec: Option<String>,
    pub agent_type: Option<String>,
    pub agent_model: Option<String>,
    /// Reasoning effort override for this spec (`None` = CLI default).
    pub agent_effort: Option<String>,
    pub status: SpecStatus,
    pub task_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub approved_at: Option<String>,
    pub stage: SpecStage,
    pub brief: Option<String>,
    pub brief_state: Option<BriefState>,
    pub brief_confirmed_at: Option<String>,
    pub refine_messages: Vec<RefineMessage>,
    pub generated_tasks: Vec<GeneratedTask>,
    pub generate_messages: Vec<RefineMessage>,
    pub validation: Option<Validation>,
    pub validation_override: Option<ValidationOverride>,
    /// Branch the implement chain commits to (`spec/<slug>-<id8>`).
    pub branch_name: Option<String>,
    /// Branch the chain was started from.
    pub base_branch: Option<String>,
    /// Commit the chain was started from.
    pub base_commit: Option<String>,
    /// The spec's PR card task.
    pub pr_task_id: Option<String>,
}

impl Spec {
    /// The spec as the dashboard shows it: the user's edit (`final_spec`) when
    /// there is one, otherwise the agent's draft. The agent must work from this
    /// same text, or it refines a version the user already changed. `None` when
    /// that text is blank.
    pub fn current_spec(&self) -> Option<&str> {
        let text = self.final_spec.as_deref().or(self.draft_spec.as_deref())?;
        (!text.trim().is_empty()).then_some(text)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateSpecInput {
    pub repository_id: String,
    pub user_input: String,
    pub title: Option<String>,
    pub agent_type: Option<String>,
    pub agent_model: Option<String>,
    #[serde(default)]
    pub agent_effort: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UpdateSpecInput {
    pub title: Option<String>,
    /// The agent's draft: set only by server code (run results), never by a
    /// client body, which could otherwise bypass the stale mark `final_spec`
    /// edits get (see `routes::specs::update_spec`).
    #[serde(skip_deserializing)]
    pub draft_spec: Option<Option<String>>,
    pub final_spec: Option<Option<String>>,
    /// The run state: set only by server code (run claims and results),
    /// never by a client body, which could otherwise fake or clear a run.
    #[serde(skip_deserializing)]
    pub status: Option<SpecStatus>,
    pub task_id: Option<Option<String>>,
    pub approved_at: Option<Option<String>>,
    /// JSON `null` = explicitly set to NULL ("Default"); absent = unchanged.
    #[serde(default, deserialize_with = "crate::models::task::deserialize_nullable")]
    pub agent_type: Option<Option<String>>,
    /// JSON `null` = explicitly set to NULL ("Default"); absent = unchanged.
    #[serde(default, deserialize_with = "crate::models::task::deserialize_nullable")]
    pub agent_model: Option<Option<String>>,
    /// JSON `null` = explicitly set to NULL ("Default"); absent = unchanged.
    #[serde(default, deserialize_with = "crate::models::task::deserialize_nullable")]
    pub agent_effort: Option<Option<String>>,
    // The SDD fields below move only through the refine flow
    // (`spec_service::apply_refine_result`, `confirm_brief`, `reopen_brief`,
    // `append_refine_message`): server code sets them, while a client body
    // (`PATCH /api/specs/:id`) cannot.
    #[serde(skip_deserializing)]
    pub stage: Option<SpecStage>,
    #[serde(skip_deserializing)]
    pub brief: Option<Option<String>>,
    #[serde(skip_deserializing)]
    pub brief_state: Option<Option<BriefState>>,
    #[serde(skip_deserializing)]
    pub brief_confirmed_at: Option<Option<String>>,
    #[serde(skip_deserializing)]
    pub refine_messages: Option<Vec<RefineMessage>>,
    #[serde(skip_deserializing)]
    pub generated_tasks: Option<Vec<GeneratedTask>>,
    #[serde(skip_deserializing)]
    pub generate_messages: Option<Vec<RefineMessage>>,
    #[serde(skip_deserializing)]
    pub validation: Option<Option<Validation>>,
    #[serde(skip_deserializing)]
    pub validation_override: Option<Option<ValidationOverride>>,
    // The implement-chain fields below are set only by the chain's server code.
    #[serde(skip_deserializing)]
    pub branch_name: Option<Option<String>>,
    #[serde(skip_deserializing)]
    pub base_branch: Option<Option<String>>,
    #[serde(skip_deserializing)]
    pub base_commit: Option<Option<String>>,
    #[serde(skip_deserializing)]
    pub pr_task_id: Option<Option<String>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ensure_spec_agent_rejects_agents_that_cannot_run_read_only() {
        for agent in ["minimax", "openrouter"] {
            match ensure_spec_agent(Some(agent)) {
                Err(AppError::Validation(msg)) => assert_eq!(
                    msg,
                    format!("{agent} can't run specs read-only. Pick Claude Code, Codex, Copilot or Gemini.")
                ),
                other => panic!("{agent}: expected a validation error, got {other:?}"),
            }
        }
    }

    #[test]
    fn update_input_ignores_fields_only_the_server_sets() {
        let input: UpdateSpecInput = serde_json::from_str(
            r##"{"title":"T","draft_spec":"# Agent draft","status":"generating",
                "stage":"sent","brief":"# B","brief_confirmed_at":"2026-12-11T00:00:00Z",
                "brief_state":{"categories":{"problem":"clear","user":"clear","done_criteria":"clear",
                "out_of_scope":"clear","constraints":"clear","ui_flow":"clear"}},
                "refine_messages":[{"role":"user","content":"x","at":"t"}],
                "generated_tasks":[{"id":"T001","title":"t","user_story":null,"touches":["a"]}],
                "generate_messages":[{"role":"user","content":"x","at":"t"}],
                "validation":{"iteration":1,"coverage":1,"gaps":[],"created_at":"t"},
                "validation_override":{"iteration":1,"at":"t"},
                "branch_name":"b","base_branch":"main","base_commit":"abc","pr_task_id":"t1"}"##,
        )
        .unwrap();
        assert_eq!(input.title.as_deref(), Some("T"));
        assert_eq!(input.draft_spec, None);
        assert_eq!(input.status, None);
        assert_eq!(input.stage, None);
        assert_eq!(input.brief, None);
        assert_eq!(input.brief_state, None);
        assert_eq!(input.brief_confirmed_at, None);
        assert_eq!(input.refine_messages, None);
        assert_eq!(input.generated_tasks, None);
        assert_eq!(input.generate_messages, None);
        assert_eq!(input.validation, None);
        assert_eq!(input.validation_override, None);
        assert_eq!(input.branch_name, None);
        assert_eq!(input.base_branch, None);
        assert_eq!(input.base_commit, None);
        assert_eq!(input.pr_task_id, None);
    }

    #[test]
    fn ensure_spec_agent_accepts_the_allowlist_and_no_agent() {
        assert!(ensure_spec_agent(None).is_ok());
        for agent in SPEC_AGENT_TYPES {
            assert!(ensure_spec_agent(Some(agent)).is_ok(), "{agent}");
        }
    }
}
