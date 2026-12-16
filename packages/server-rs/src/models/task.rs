use serde::{Deserialize, Serialize};

/// All valid task statuses representing the lifecycle of a task in the two-agent system.
///
/// Primary workflow:
///   draft -> refining -> pending_approval -> approved -> coding -> plan_review -> review -> done
///
/// Legacy statuses are kept for backward compatibility.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskStatus {
    // New two-agent workflow statuses
    #[serde(rename = "draft")]
    Draft,
    #[serde(rename = "refining")]
    Refining,
    #[serde(rename = "pending_approval")]
    PendingApproval,
    #[serde(rename = "approved")]
    Approved,
    #[serde(rename = "coding")]
    Coding,
    #[serde(rename = "plan_review")]
    PlanReview,
    #[serde(rename = "review")]
    Review,
    #[serde(rename = "merge_conflicts")]
    MergeConflicts,
    #[serde(rename = "changes_requested")]
    ChangesRequested,
    #[serde(rename = "done")]
    Done,
    #[serde(rename = "failed")]
    Failed,
    #[serde(rename = "canceled")]
    Canceled,
    // Legacy statuses (backward compatibility)
    #[serde(rename = "backlog")]
    Backlog,
    #[serde(rename = "planning")]
    Planning,
    #[serde(rename = "in_progress")]
    InProgress,
    #[serde(rename = "awaiting_review")]
    AwaitingReview,
    #[serde(rename = "pr_created")]
    PrCreated,
}

impl TaskStatus {
    /// Returns the string representation matching the database/API value.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Refining => "refining",
            Self::PendingApproval => "pending_approval",
            Self::Approved => "approved",
            Self::Coding => "coding",
            Self::PlanReview => "plan_review",
            Self::Review => "review",
            Self::MergeConflicts => "merge_conflicts",
            Self::ChangesRequested => "changes_requested",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Canceled => "canceled",
            Self::Backlog => "backlog",
            Self::Planning => "planning",
            Self::InProgress => "in_progress",
            Self::AwaitingReview => "awaiting_review",
            Self::PrCreated => "pr_created",
        }
    }
}

impl std::fmt::Display for TaskStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for TaskStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "draft" => Ok(Self::Draft),
            "refining" => Ok(Self::Refining),
            "pending_approval" => Ok(Self::PendingApproval),
            "approved" => Ok(Self::Approved),
            "coding" => Ok(Self::Coding),
            "plan_review" => Ok(Self::PlanReview),
            "review" => Ok(Self::Review),
            "merge_conflicts" => Ok(Self::MergeConflicts),
            "changes_requested" => Ok(Self::ChangesRequested),
            "done" => Ok(Self::Done),
            "failed" => Ok(Self::Failed),
            "canceled" => Ok(Self::Canceled),
            "backlog" => Ok(Self::Backlog),
            "planning" => Ok(Self::Planning),
            "in_progress" => Ok(Self::InProgress),
            "awaiting_review" => Ok(Self::AwaitingReview),
            "pr_created" => Ok(Self::PrCreated),
            other => Err(format!("unknown task status: '{other}'")),
        }
    }
}

/// What a task is for. Standard tasks are the original single-agent flow; the
/// other two belong to a spec's implement chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TaskKind {
    #[default]
    #[serde(rename = "standard")]
    Standard,
    #[serde(rename = "spec_task")]
    SpecTask,
    #[serde(rename = "spec_pr")]
    SpecPr,
}

impl TaskKind {
    /// The database/API string.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::SpecTask => "spec_task",
            Self::SpecPr => "spec_pr",
        }
    }
}

impl std::fmt::Display for TaskKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for TaskKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "standard" => Ok(Self::Standard),
            "spec_task" => Ok(Self::SpecTask),
            "spec_pr" => Ok(Self::SpecPr),
            other => Err(format!("unknown task kind: '{other}'")),
        }
    }
}

/// What the agent reported when it verified a spec's PR card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpecPrVerification {
    pub result: String,
    pub tests: String,
    pub notes: String,
    pub dirty_files: Vec<String>,
    /// The commit the checks ran on, or were about to. `None` when it is not
    /// known, as in checks stored before it was.
    #[serde(default)]
    pub commit_sha: Option<String>,
}

impl SpecPrVerification {
    /// Whether these checks did not see the last commits of their PR `card`:
    /// it has a commit of its own (a change request's, a merge, the user's) and
    /// they ran on another one. Same rule as the dashboard's.
    pub fn is_stale(&self, card: &Task) -> bool {
        card.commit_sha.is_some() && card.commit_sha != self.commit_sha
    }
}

/// Severity of one finding reported by an adversarial code review.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewSeverity {
    Blocker,
    Warning,
    Nit,
}

/// One concrete issue found during an adversarial code review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdversarialFinding {
    pub id: String,
    pub severity: ReviewSeverity,
    pub title: String,
    pub file: String,
    #[serde(default)]
    pub line: Option<u32>,
    pub detail: String,
    pub suggestion: String,
    #[serde(default)]
    pub resolved: bool,
}

/// Persisted state and findings of an adversarial code review on a spec PR card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdversarialReview {
    /// `"running"`, `"completed"`, `"failed"`, or `"canceled"`.
    pub status: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub findings: Vec<AdversarialFinding>,
    #[serde(default)]
    pub agent_type: Option<String>,
    #[serde(default)]
    pub agent_model: Option<String>,
    #[serde(default)]
    pub commit_sha: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub reviewed_at: Option<String>,
}

impl AdversarialReview {
    /// True while a read-only adversarial review run holds the card.
    pub fn is_running(&self) -> bool {
        self.status == "running"
    }
}

/// Complete Task entity with all fields from the two-agent workflow.
///
/// Maps 1:1 to the `tasks` SQLite table. JSON fields (context_files,
/// changes_data, conflict_files) are stored as TEXT in the database.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    /// Unique identifier (UUID).
    pub id: String,

    // -- Legacy fields (still supported) --
    /// Short feature name.
    pub title: String,
    /// Detailed description (prompt for agent).
    pub description: String,
    /// Repository URL (e.g., https://github.com/user/repo).
    pub repo_url: String,
    /// Base branch for the task (default: "main").
    pub target_branch: String,
    /// Files the agent should review first (JSON array in DB).
    pub context_files: Vec<String>,
    /// Build command to verify changes.
    pub build_command: Option<String>,

    // -- Two-agent workflow fields --
    /// Link to the repositories table.
    pub repository_id: Option<String>,
    /// Raw user idea/request (Step 1 - Draft).
    pub user_input: Option<String>,
    /// Spec generated by PM Agent (Step 2 - Spec Generation, markdown).
    pub generated_spec: Option<String>,
    /// ISO timestamp when the spec was generated.
    pub generated_spec_at: Option<String>,
    /// Final approved spec, may be edited by user (Step 3 - Approval).
    pub final_spec: Option<String>,
    /// ISO timestamp when the spec was approved.
    pub spec_approved_at: Option<String>,
    /// True if the user modified the generated spec before approving.
    pub was_spec_edited: bool,
    /// Branch name created by Dev Agent (Step 4 - Coding).
    pub branch_name: Option<String>,
    /// PR number on GitHub.
    pub pr_number: Option<i64>,

    /// CLI agent type override for this task.
    pub agent_type: Option<String>,
    /// CLI agent model override for this task.
    pub agent_model: Option<String>,
    /// Reasoning effort override for this task (`None` = CLI default).
    pub agent_effort: Option<String>,
    /// Persisted changes/diff data (JSON) so diffs survive worktree cleanup.
    pub changes_data: Option<String>,
    /// JSON array of file paths with merge conflicts.
    pub conflict_files: Option<String>,
    /// Commit hash captured when agent execution starts, used as diff base.
    pub base_commit: Option<String>,
    /// Link to the spec that generated this task.
    pub spec_id: Option<String>,

    // -- Implement chain fields (spec tasks and spec PR cards) --
    /// Standard task, spec task or spec PR card. Old rows are `standard`.
    pub kind: TaskKind,
    /// Position of a spec task in its spec's chain.
    pub spec_order: Option<i64>,
    /// Files the task is expected to touch (JSON array in DB).
    pub touches: Vec<String>,
    /// Commit the task's run produced.
    pub commit_sha: Option<String>,
    /// Files the run changed beyond `touches` (JSON array in DB).
    pub extra_files: Vec<String>,
    /// Verification result of a spec PR card (JSON object in DB).
    pub verification: Option<SpecPrVerification>,
    /// Adversarial code review result or running state of a spec PR card (JSON object in DB).
    pub adversarial_review: Option<AdversarialReview>,
    /// Note about the last run (why it stopped, what the agent said).
    pub run_note: Option<String>,

    // -- Status and metadata --
    /// Current status of the task.
    pub status: TaskStatus,
    /// URL of the created PR.
    pub pr_url: Option<String>,
    /// Error message if the task failed.
    pub error: Option<String>,

    /// ISO timestamp when the task was created.
    pub created_at: String,
    /// ISO timestamp when the task was last updated.
    pub updated_at: String,
}

impl Task {
    /// True while this spec PR card is running a read-only adversarial review.
    pub fn is_adversarial_review_running(&self) -> bool {
        self.kind == TaskKind::SpecPr
            && self.status == TaskStatus::Coding
            && self
                .adversarial_review
                .as_ref()
                .is_some_and(AdversarialReview::is_running)
    }
}

/// Input for creating a new task in the two-agent workflow.
///
/// The user provides a repository and a simple idea/request. Legacy fields
/// are accepted for backward compatibility but are optional.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateTaskInput {
    /// Required: selected repository UUID.
    pub repository_id: String,
    /// Required: user's idea/request text.
    pub user_input: String,

    // Optional legacy fields for backward compatibility
    pub title: Option<String>,
    pub description: Option<String>,
    pub repo_url: Option<String>,
    #[serde(default = "default_branch")]
    pub target_branch: Option<String>,
    #[serde(default)]
    pub context_files: Option<Vec<String>>,
    pub build_command: Option<String>,
    pub agent_type: Option<String>,
    pub agent_model: Option<String>,
    #[serde(default)]
    pub agent_effort: Option<String>,
    pub spec_id: Option<String>,
}

fn default_branch() -> Option<String> {
    Some("main".to_string())
}

/// Deserializes a nullable PATCH field so that an explicit JSON `null` becomes
/// `Some(None)` ("set to NULL") while an absent field stays `None` ("unchanged").
/// Use with `#[serde(default, deserialize_with = "...")]`.
pub(crate) fn deserialize_nullable<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// Input for updating an existing task. All fields are optional.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateTaskInput {
    pub title: Option<String>,
    pub description: Option<String>,
    pub repo_url: Option<String>,
    pub target_branch: Option<String>,
    pub context_files: Option<Vec<String>>,
    /// Nullable: `Some(None)` means explicitly set to NULL.
    pub build_command: Option<Option<String>>,
    pub status: Option<TaskStatus>,
    /// Nullable: `Some(None)` means explicitly set to NULL.
    pub pr_url: Option<Option<String>>,
    /// Nullable: `Some(None)` means explicitly set to NULL.
    pub pr_number: Option<Option<i64>>,
    /// Nullable: `Some(None)` means explicitly set to NULL.
    pub branch_name: Option<Option<String>>,
    /// Nullable: `Some(None)` means explicitly set to NULL.
    pub error: Option<Option<String>>,

    // Two-agent workflow fields
    /// Nullable: `Some(None)` means explicitly set to NULL.
    pub user_input: Option<Option<String>>,
    /// Nullable: `Some(None)` means explicitly set to NULL.
    pub generated_spec: Option<Option<String>>,
    /// Nullable: `Some(None)` means explicitly set to NULL.
    pub generated_spec_at: Option<Option<String>>,
    /// Nullable: `Some(None)` means explicitly set to NULL.
    pub final_spec: Option<Option<String>>,
    /// Nullable: `Some(None)` means explicitly set to NULL.
    pub spec_approved_at: Option<Option<String>>,
    pub was_spec_edited: Option<bool>,
    /// Nullable: `Some(None)` means explicitly set to NULL.
    pub repository_id: Option<Option<String>>,
    /// Nullable: `Some(None)` means explicitly set to NULL (JSON `null` = "Default").
    #[serde(default, deserialize_with = "deserialize_nullable")]
    pub agent_type: Option<Option<String>>,
    /// Nullable: `Some(None)` means explicitly set to NULL (JSON `null` = "Default").
    #[serde(default, deserialize_with = "deserialize_nullable")]
    pub agent_model: Option<Option<String>>,
    /// Nullable: `Some(None)` means explicitly set to NULL (JSON `null` = "Default").
    #[serde(default, deserialize_with = "deserialize_nullable")]
    pub agent_effort: Option<Option<String>>,
    /// Nullable: `Some(None)` means explicitly set to NULL.
    pub changes_data: Option<Option<String>>,
    /// Nullable: `Some(None)` means explicitly set to NULL.
    pub conflict_files: Option<Option<String>>,
    /// Nullable: `Some(None)` means explicitly set to NULL.
    pub base_commit: Option<Option<String>>,

    // Implement chain fields: server-owned, never read from a client body.
    #[serde(skip_deserializing)]
    pub kind: Option<TaskKind>,
    /// Nullable: `Some(None)` means explicitly set to NULL.
    #[serde(skip_deserializing)]
    pub commit_sha: Option<Option<String>>,
    #[serde(skip_deserializing)]
    pub extra_files: Option<Vec<String>>,
    /// Nullable: `Some(None)` means explicitly set to NULL.
    #[serde(skip_deserializing)]
    pub verification: Option<Option<SpecPrVerification>>,
    /// Nullable: `Some(None)` means explicitly set to NULL.
    #[serde(skip_deserializing)]
    pub adversarial_review: Option<Option<AdversarialReview>>,
    /// Nullable: `Some(None)` means explicitly set to NULL.
    #[serde(skip_deserializing)]
    pub run_note: Option<Option<String>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_input_distinguishes_null_from_absent() {
        let absent: UpdateTaskInput = serde_json::from_str("{}").unwrap();
        assert_eq!(absent.agent_type, None);
        assert_eq!(absent.agent_model, None);
        assert_eq!(absent.agent_effort, None);

        let null: UpdateTaskInput = serde_json::from_str(
            r#"{"agent_type": null, "agent_model": null, "agent_effort": null}"#,
        )
        .unwrap();
        assert_eq!(null.agent_type, Some(None));
        assert_eq!(null.agent_model, Some(None));
        assert_eq!(null.agent_effort, Some(None));

        let set: UpdateTaskInput =
            serde_json::from_str(r#"{"agent_model": "opus", "agent_effort": "high"}"#).unwrap();
        assert_eq!(set.agent_model, Some(Some("opus".to_string())));
        assert_eq!(set.agent_effort, Some(Some("high".to_string())));
    }

    #[test]
    fn update_input_ignores_chain_fields_only_the_server_sets() {
        let input: UpdateTaskInput = serde_json::from_str(
            r#"{"title":"T","kind":"spec_pr","commit_sha":"abc","extra_files":["a"],
                "verification":{"result":"done","tests":"pass","notes":"","dirty_files":[]},
                "run_note":"n"}"#,
        )
        .unwrap();
        assert_eq!(input.title.as_deref(), Some("T"));
        assert_eq!(input.kind, None);
        assert_eq!(input.commit_sha, None);
        assert_eq!(input.extra_files, None);
        assert_eq!(input.verification, None);
        assert_eq!(input.run_note, None);
    }

    #[test]
    fn create_input_agent_effort_optional() {
        let input: CreateTaskInput =
            serde_json::from_str(r#"{"repository_id": "r", "user_input": "u"}"#).unwrap();
        assert_eq!(input.agent_effort, None);
        let input: CreateTaskInput = serde_json::from_str(
            r#"{"repository_id": "r", "user_input": "u", "agent_effort": "low"}"#,
        )
        .unwrap();
        assert_eq!(input.agent_effort.as_deref(), Some("low"));
    }
}
