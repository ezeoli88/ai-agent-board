//! Types for the spec-driven (SDD) flow: stage, refine history and brief state.

use serde::{Deserialize, Serialize};

/// Where a spec is in the SDD flow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpecStage {
    #[default]
    Refine,
    Generate,
    Validate,
    Sent,
    Closed,
}

impl SpecStage {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Refine => "refine",
            Self::Generate => "generate",
            Self::Validate => "validate",
            Self::Sent => "sent",
            Self::Closed => "closed",
        }
    }
}

impl std::fmt::Display for SpecStage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for SpecStage {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "refine" => Ok(Self::Refine),
            "generate" => Ok(Self::Generate),
            "validate" => Ok(Self::Validate),
            "sent" => Ok(Self::Sent),
            "closed" => Ok(Self::Closed),
            other => Err(format!("unknown spec stage: '{other}'")),
        }
    }
}

/// How well a brief category is covered by the conversation so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CategoryState {
    Clear,
    Ambiguous,
    Missing,
}

/// The six brief categories the refine agent tracks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct BriefCategories {
    pub problem: CategoryState,
    pub user: CategoryState,
    pub done_criteria: CategoryState,
    pub out_of_scope: CategoryState,
    pub constraints: CategoryState,
    pub ui_flow: CategoryState,
}

impl BriefCategories {
    /// True when every category is `Clear`.
    pub fn all_clear(&self) -> bool {
        [
            self.problem,
            self.user,
            self.done_criteria,
            self.out_of_scope,
            self.constraints,
            self.ui_flow,
        ]
        .iter()
        .all(|c| *c == CategoryState::Clear)
    }
}

/// A security concern found in an attachment. `kind` is one of
/// `injection | secret | dependency`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct SecurityFinding {
    pub file: String,
    pub kind: String,
    pub excerpt: String,
    pub action: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct BriefState {
    pub categories: BriefCategories,
    #[serde(default)]
    pub security_findings: Vec<SecurityFinding>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefineRole {
    Agent,
    User,
}

/// One turn of the refine Q&A history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct RefineMessage {
    pub role: RefineRole,
    pub content: String,
    pub at: String,
}

/// One task the generate stage proposes. `user_story` is `US-<n>` or `None`;
/// `touches` lists repo-relative paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct GeneratedTask {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub user_story: Option<String>,
    pub touches: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GapKind {
    Partial,
    Missing,
}

/// The artifact a validation gap points at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GapArtifact {
    Spec,
    Tasks,
    Brief,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ValidationGap {
    pub id: String,
    pub kind: GapKind,
    pub artifact: GapArtifact,
    pub description: String,
}

/// Result of one validation pass over the generated spec and tasks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct Validation {
    pub iteration: u32,
    pub coverage: u32,
    pub gaps: Vec<ValidationGap>,
    #[serde(default)]
    pub covered: Vec<String>,
    pub created_at: String,
    #[serde(default)]
    pub stale: bool,
}

/// The user chose to send the spec on despite open gaps ("send anyway").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ValidationOverride {
    pub iteration: u32,
    pub at: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn categories(state: CategoryState) -> BriefCategories {
        BriefCategories {
            problem: state,
            user: state,
            done_criteria: state,
            out_of_scope: state,
            constraints: state,
            ui_flow: state,
        }
    }

    #[test]
    fn stage_round_trips_through_str_and_serde() {
        for (stage, s) in [
            (SpecStage::Refine, "refine"),
            (SpecStage::Generate, "generate"),
            (SpecStage::Validate, "validate"),
            (SpecStage::Sent, "sent"),
            (SpecStage::Closed, "closed"),
        ] {
            assert_eq!(stage.as_str(), s);
            assert_eq!(s.parse::<SpecStage>().unwrap(), stage);
            assert_eq!(serde_json::to_string(&stage).unwrap(), format!("\"{s}\""));
        }
        assert!("nope".parse::<SpecStage>().is_err());
    }

    #[test]
    fn all_clear_requires_every_category_clear() {
        assert!(categories(CategoryState::Clear).all_clear());
        let mut c = categories(CategoryState::Clear);
        c.ui_flow = CategoryState::Ambiguous;
        assert!(!c.all_clear());
    }

    #[test]
    fn brief_state_defaults_missing_security_findings() {
        let json = r#"{"categories":{"problem":"clear","user":"clear","done_criteria":"missing",
            "out_of_scope":"ambiguous","constraints":"clear","ui_flow":"clear"}}"#;
        let state: BriefState = serde_json::from_str(json).unwrap();
        assert!(state.security_findings.is_empty());
        assert_eq!(state.categories.done_criteria, CategoryState::Missing);
    }

    #[test]
    fn validation_gap_uses_snake_case_values() {
        let gap = ValidationGap {
            id: "V001".into(),
            kind: GapKind::Partial,
            artifact: GapArtifact::Spec,
            description: "d".into(),
        };
        assert_eq!(
            serde_json::to_string(&gap).unwrap(),
            r#"{"id":"V001","kind":"partial","artifact":"spec","description":"d"}"#
        );
    }

    #[test]
    fn validation_defaults_covered_and_stale() {
        let v: Validation =
            serde_json::from_str(r#"{"iteration":1,"coverage":80,"gaps":[],"created_at":"t"}"#).unwrap();
        assert!(v.covered.is_empty());
        assert!(!v.stale);
    }
}

/// A file attached to a spec (stored outside the repo, under the data dir).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpecAttachment {
    pub id: String,
    pub spec_id: String,
    pub filename: String,
    pub mime_type: String,
    pub size_bytes: i64,
    pub created_at: String,
    /// Absolute path on disk. Never sent to clients; server code reads it.
    #[serde(skip_serializing)]
    pub stored_path: String,
}
