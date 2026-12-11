use serde::{Deserialize, Serialize};

use crate::models::sdd::{BriefState, RefineMessage, SpecStage};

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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateSpecInput {
    pub title: Option<String>,
    pub draft_spec: Option<Option<String>>,
    pub final_spec: Option<Option<String>>,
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
    pub stage: Option<SpecStage>,
    pub brief: Option<Option<String>>,
    pub brief_state: Option<Option<BriefState>>,
    pub brief_confirmed_at: Option<Option<String>>,
    pub refine_messages: Option<Vec<RefineMessage>>,
}
