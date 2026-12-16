//! Parsers for the machine-readable blocks spec-stage agents end their output with.

use serde::de::{DeserializeOwned, Error as _, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value};

use crate::models::sdd::{BriefCategories, GeneratedTask, SecurityFinding, ValidationGap};
use crate::models::task::{AdversarialFinding, ReviewSeverity};

/// Text between the **last** `---{name}_START---` and the `---{name}_END---`
/// that follows it, trimmed. `None` if either marker is missing or the block
/// is empty.
pub fn extract_block<'a>(output: &'a str, name: &str) -> Option<&'a str> {
    let start = format!("---{name}_START---");
    let end = format!("---{name}_END---");
    let begin = output.rfind(&start)? + start.len();
    let len = output[begin..].find(&end)?;
    let block = output[begin..begin + len].trim();
    (!block.is_empty()).then_some(block)
}

/// What one refine turn returns: the updated category state, the security
/// findings that still apply, and either the next question or the full brief.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct RefineResult {
    pub categories: BriefCategories,
    #[serde(default)]
    pub security_findings: Vec<SecurityFinding>,
    pub question: Option<String>,
    pub brief: Option<String>,
}

/// Parses the `REFINE_STATE` block a refine run ends with. Errors are shown to
/// the user as the detail of why the run failed.
///
/// Exactly one of `question` / `brief` must be non-blank (both are returned
/// trimmed), and a brief is only accepted when every category is clear.
pub fn parse_refine_result(output: &str) -> Result<RefineResult, String> {
    let block = extract_block(output, "REFINE_STATE").ok_or("missing REFINE_STATE block")?;
    let mut result: RefineResult = parse_block_json(block, "REFINE_STATE")?;
    result.question = non_blank(result.question.take());
    result.brief = non_blank(result.brief.take());

    match (&result.question, &result.brief) {
        (None, None) => Err("REFINE_STATE has neither a question nor a brief".into()),
        (Some(_), Some(_)) => Err("REFINE_STATE has both a question and a brief".into()),
        (None, Some(_)) if !result.categories.all_clear() => {
            Err("brief proposed while categories are not all clear".into())
        }
        _ => Ok(result),
    }
}

/// Most tasks one generate run may return.
pub const MAX_GENERATED_TASKS: usize = 40;

/// What a generate run returns: the spec document and its task list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenerateResult {
    pub spec: String,
    pub tasks: Vec<GeneratedTask>,
    pub notes: Option<String>,
}

#[derive(Deserialize)]
struct GeneratedTasksJson {
    tasks: Vec<GeneratedTask>,
    notes: Option<String>,
}

/// Parses the `GENERATED_SPEC` and `GENERATED_TASKS` blocks a generate run ends
/// with. Errors are shown to the user as the detail of why the run failed.
pub fn parse_generate_result(output: &str) -> Result<GenerateResult, String> {
    let spec = extract_block(output, "GENERATED_SPEC")
        .map(strip_spec_fence)
        .ok_or("missing GENERATED_SPEC block")?;
    let tasks_block =
        extract_block(output, "GENERATED_TASKS").ok_or("missing GENERATED_TASKS block")?;
    let parsed: GeneratedTasksJson = parse_block_json(tasks_block, "GENERATED_TASKS")?;

    if !spec.lines().any(|l| l.trim_end() == "## Out of scope (v1)") {
        return Err("the spec has no `## Out of scope (v1)` section".into());
    }
    project_commands(spec)?;

    let mut tasks = parsed.tasks;
    if tasks.is_empty() {
        return Err("the task list is empty".into());
    }
    if tasks.len() > MAX_GENERATED_TASKS {
        return Err(format!(
            "the task list has {} tasks; the limit is {MAX_GENERATED_TASKS}",
            tasks.len()
        ));
    }
    for (i, task) in tasks.iter_mut().enumerate() {
        let n = i + 1;
        let expected = format!("T{n:03}");
        if task.id != expected {
            return Err(format!("task {n} has id `{}`; expected `{expected}`", task.id));
        }
        task.title = task.title.trim().to_string();
        task.description = task.description.trim().to_string();
        task.user_story = non_blank(task.user_story.take());
        if task.title.is_empty() {
            return Err(format!("{} has no title", task.id));
        }
        if let Some(story) = &task.user_story {
            if !is_user_story_ref(story) {
                return Err(format!(
                    "{} has user story `{story}`; use `US-<n>` or null",
                    task.id
                ));
            }
        }
        if task.touches.is_empty() {
            return Err(format!("{} has no touches", task.id));
        }
        if let Some(bad) = task.touches.iter().find(|p| !is_repo_relative_path(p)) {
            return Err(format!(
                "{} touches `{bad}`: use a repo-relative path with `/` and no globs",
                task.id
            ));
        }
    }

    Ok(GenerateResult {
        spec: spec.to_string(),
        tasks,
        notes: non_blank(parsed.notes),
    })
}

/// `US-<n>` with at least one digit.
fn is_user_story_ref(s: &str) -> bool {
    s.strip_prefix("US-")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn is_repo_relative_path(p: &str) -> bool {
    !p.trim().is_empty()
        && !p.starts_with('/')
        && !p.contains(['\\', ':', '*', '?', '[', ']', '{', '}'])
        && !p.contains("//")
        && !p.split('/').any(|seg| seg == "..")
}

/// The commands the `## Project commands` section of a spec declares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectCommands {
    pub install: String,
    pub test: String,
    pub lint: String,
    pub build: String,
}

/// Reads `- <key>: <value>` lines from the `## Project commands` section, which
/// runs from its heading to the next `## ` heading. Values are returned trimmed.
pub fn project_commands(spec: &str) -> Result<ProjectCommands, String> {
    let mut lines = spec.lines().skip_while(|l| l.trim_end() != "## Project commands");
    if lines.next().is_none() {
        return Err("the spec has no `## Project commands` section".into());
    }
    let section: Vec<&str> = lines.take_while(|l| !l.starts_with("## ")).collect();
    let find = |key: &str| -> Result<String, String> {
        let prefix = format!("- {key}:");
        section
            .iter()
            .filter_map(|l| l.trim().strip_prefix(&prefix))
            .map(str::trim)
            .find(|v| !v.is_empty())
            .map(str::to_string)
            .ok_or_else(|| format!("`## Project commands` has no `{key}` line"))
    };
    Ok(ProjectCommands {
        install: find("install")?,
        test: find("test")?,
        lint: find("lint")?,
        build: find("build")?,
    })
}

/// What a validate run returns: how much of the brief the spec and tasks cover,
/// the gaps found and what is already covered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidateResult {
    pub coverage: u32,
    pub gaps: Vec<ValidationGap>,
    pub covered: Vec<String>,
}

#[derive(Deserialize)]
struct ValidationJson {
    coverage: u32,
    gap_count: usize,
    gaps: Vec<ValidationGap>,
    #[serde(default)]
    covered: Vec<String>,
}

/// Parses the `VALIDATION` block a validate run ends with.
pub fn parse_validate_result(output: &str) -> Result<ValidateResult, String> {
    let block = extract_block(output, "VALIDATION").ok_or("missing VALIDATION block")?;
    let parsed: ValidationJson = parse_block_json(block, "VALIDATION")?;
    if parsed.coverage > 100 {
        return Err(format!("coverage {} is not between 0 and 100", parsed.coverage));
    }
    if parsed.gap_count != parsed.gaps.len() {
        return Err(format!(
            "gap_count is {} but {} gaps are listed",
            parsed.gap_count,
            parsed.gaps.len()
        ));
    }
    let mut gaps = parsed.gaps;
    for (i, gap) in gaps.iter_mut().enumerate() {
        let n = i + 1;
        let expected = format!("V{n:03}");
        if gap.id != expected {
            return Err(format!("gap {n} has id `{}`; expected `{expected}`", gap.id));
        }
        gap.description = gap.description.trim().to_string();
        if gap.description.is_empty() {
            return Err(format!("{} has no description", gap.id));
        }
    }
    Ok(ValidateResult {
        coverage: parsed.coverage,
        gaps,
        covered: parsed
            .covered
            .into_iter()
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty())
            .collect(),
    })
}

/// How a task run ended, as the agent reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerdictResult {
    Done,
    Blocked,
}

/// What the agent says about the tests it ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum VerdictTests {
    #[serde(rename = "pass")]
    Pass,
    #[serde(rename = "fail")]
    Fail,
    #[serde(rename = "n/a")]
    NotApplicable,
}

/// The `TASK_RESULT` block an implement, verification or changes run ends with.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TaskVerdict {
    pub result: VerdictResult,
    pub tests: VerdictTests,
    pub notes: String,
}

impl TaskVerdict {
    /// The run succeeded: the agent finished and the tests pass or do not apply.
    pub fn is_success(&self) -> bool {
        self.result == VerdictResult::Done && self.tests != VerdictTests::Fail
    }
}

/// Parses the `TASK_RESULT` block a task run ends with (last block wins).
/// Errors are shown to the user as the detail of why the run failed.
pub fn parse_task_verdict(output: &str) -> Result<TaskVerdict, String> {
    let block = extract_block(output, "TASK_RESULT").ok_or("missing TASK_RESULT block")?;
    parse_block_json(block, "TASK_RESULT")
}

/// Why a verdict that is not a success failed the run.
pub fn verdict_failure_message(v: &TaskVerdict) -> String {
    if v.result == VerdictResult::Blocked {
        format!("The agent did not finish the task: {}", v.notes)
    } else {
        format!("The agent reported failing tests: {}", v.notes)
    }
}

/// Most findings one adversarial review run may return.
pub const MAX_REVIEW_FINDINGS: usize = 50;

/// Parsed result of an `ADVERSARIAL_REVIEW` block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdversarialReviewOutput {
    pub summary: String,
    pub findings: Vec<AdversarialFinding>,
}

#[derive(Deserialize)]
struct RawAdversarialReview {
    #[serde(default)]
    summary: String,
    #[serde(default)]
    findings: Vec<RawAdversarialFinding>,
}

#[derive(Deserialize)]
struct RawAdversarialFinding {
    severity: ReviewSeverity,
    title: String,
    file: String,
    #[serde(default)]
    line: Option<u32>,
    detail: String,
    #[serde(default)]
    suggestion: String,
}

/// Parses the `ADVERSARIAL_REVIEW` block a read-only code review run ends with
/// (last block wins). Assigns deterministic IDs (`F001`, `F002`, ...).
pub fn parse_adversarial_review(output: &str) -> Result<AdversarialReviewOutput, String> {
    let block = extract_block(output, "ADVERSARIAL_REVIEW")
        .ok_or("missing ADVERSARIAL_REVIEW block")?;
    let raw: RawAdversarialReview = parse_block_json(block, "ADVERSARIAL_REVIEW")?;
    if raw.findings.len() > MAX_REVIEW_FINDINGS {
        return Err(format!(
            "the adversarial review returned {} findings; the limit is {MAX_REVIEW_FINDINGS}",
            raw.findings.len()
        ));
    }
    let mut findings = Vec::with_capacity(raw.findings.len());
    for (idx, item) in raw.findings.into_iter().enumerate() {
        let title = item.title.trim().to_string();
        let file = item.file.trim().to_string();
        let detail = item.detail.trim().to_string();
        let suggestion = item.suggestion.trim().to_string();
        if title.is_empty() {
            return Err(format!("finding {} has no title", idx + 1));
        }
        if file.is_empty() {
            return Err(format!("finding {} has no file", idx + 1));
        }
        if detail.is_empty() {
            return Err(format!("finding {} has no detail", idx + 1));
        }
        findings.push(AdversarialFinding {
            id: format!("F{:03}", idx + 1),
            severity: item.severity,
            title,
            file,
            line: item.line.filter(|&l| l > 0),
            detail,
            suggestion,
            resolved: false,
        });
    }
    let summary = raw.summary.trim().to_string();
    Ok(AdversarialReviewOutput { summary, findings })
}

/// Parses a block's JSON. An agent may write a key twice, which serde refuses;
/// the run is only lost when that could lose something the agent said:
/// - the same value twice is accepted;
/// - so is `gap_count` with another value (see [`COUNT_KEY`]);
/// - any other key with two values is an error: both can't be kept, and
///   dropping one could hide a gap, a task or a `blocked` verdict.
///
/// This goes for nested objects too. JSON that serde accepts is read as is.
fn parse_block_json<T: DeserializeOwned>(block: &str, name: &str) -> Result<T, String> {
    let json = strip_code_fence(block);
    serde_json::from_str(json)
        .or_else(|error| {
            let merged: MergedJson = serde_json::from_str(json)?;
            if merged.had_repeats {
                serde_json::from_value(merged.value)
            } else {
                Err(error)
            }
        })
        .map_err(|e| format!("invalid {name} JSON: {e}"))
}

/// The one key that only restates another: agents guess it before they list the
/// gaps and may count again after. The last one written stands, and
/// [`parse_validate_result`] checks it against the gaps listed.
const COUNT_KEY: &str = "gap_count";

/// Any JSON value with its repeated keys merged, as [`parse_block_json`] says.
struct MergedJson {
    value: Value,
    had_repeats: bool,
}

impl<'de> Deserialize<'de> for MergedJson {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(MergeRepeats)
    }
}

struct MergeRepeats;

impl MergeRepeats {
    fn scalar<E>(value: impl Into<Value>) -> Result<MergedJson, E> {
        Ok(MergedJson { value: value.into(), had_repeats: false })
    }
}

impl<'de> Visitor<'de> for MergeRepeats {
    type Value = MergedJson;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_unit<E>(self) -> Result<MergedJson, E> {
        Self::scalar(())
    }

    fn visit_bool<E>(self, v: bool) -> Result<MergedJson, E> {
        Self::scalar(v)
    }

    fn visit_i64<E>(self, v: i64) -> Result<MergedJson, E> {
        Self::scalar(v)
    }

    fn visit_u64<E>(self, v: u64) -> Result<MergedJson, E> {
        Self::scalar(v)
    }

    fn visit_f64<E>(self, v: f64) -> Result<MergedJson, E> {
        Self::scalar(v)
    }

    fn visit_str<E>(self, v: &str) -> Result<MergedJson, E> {
        Self::scalar(v)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<MergedJson, A::Error> {
        let (mut items, mut had_repeats) = (Vec::new(), false);
        while let Some(item) = seq.next_element::<MergedJson>()? {
            had_repeats |= item.had_repeats;
            items.push(item.value);
        }
        Ok(MergedJson { value: items.into(), had_repeats })
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<MergedJson, A::Error> {
        let (mut entries, mut had_repeats) = (Map::new(), false);
        while let Some((key, entry)) = map.next_entry::<String, MergedJson>()? {
            had_repeats |= entry.had_repeats;
            if let Some(earlier) = entries.get(&key) {
                if *earlier != entry.value && key != COUNT_KEY {
                    return Err(A::Error::custom(format!("`{key}` is written twice with different values")));
                }
                had_repeats = true;
            }
            entries.insert(key, entry.value);
        }
        Ok(MergedJson { value: entries.into(), had_repeats })
    }
}

/// Models often wrap JSON in a Markdown code fence even when told not to;
/// accept ```` ```json … ``` ```` around the block's JSON.
fn strip_code_fence(block: &str) -> &str {
    let Some(rest) = block.strip_prefix("```") else {
        return block;
    };
    // Drop the info string (`json`) line.
    let rest = rest.split_once('\n').map_or("", |(_, body)| body);
    rest.trim_end().strip_suffix("```").unwrap_or(rest).trim()
}

/// Agents sometimes wrap the whole spec in a Markdown code fence, mimicking
/// the fenced example in the prompt; stored as is, the dashboard would show
/// the spec as one code block. When the block's first line opens a fence of
/// three or more backticks with no info string, `markdown` or `md`, and its
/// last line is the matching closing fence, returns the text inside, trimmed.
/// Any other block, including a spec that merely contains fences, is returned
/// unchanged. (`block` is trimmed, so its first and last lines are non-empty.)
fn strip_spec_fence(block: &str) -> &str {
    let Some((first, rest)) = block.split_once('\n') else {
        return block;
    };
    let first = first.trim_end();
    let fence = &first[..first.len() - first.trim_start_matches('`').len()];
    let info = first[fence.len()..].trim();
    let is_markdown =
        info.is_empty() || info.eq_ignore_ascii_case("markdown") || info.eq_ignore_ascii_case("md");
    if fence.len() < 3 || !is_markdown {
        return block;
    }
    let rest = rest.trim_end();
    let (inner, last) = rest.rsplit_once('\n').unwrap_or(("", rest));
    if last.trim() != fence {
        return block;
    }
    inner.trim()
}

fn non_blank(value: Option<String>) -> Option<String> {
    value
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::sdd::{CategoryState, GapArtifact, GapKind};

    const OK_Q: &str = "Thinking…\n---REFINE_STATE_START---\n{\"categories\":{\"problem\":\"clear\",\"user\":\"clear\",\"done_criteria\":\"ambiguous\",\"out_of_scope\":\"missing\",\"constraints\":\"missing\",\"ui_flow\":\"clear\"},\"question\":\"Which email provider?\",\"brief\":null}\n---REFINE_STATE_END---";

    const ALL_CLEAR: &str = "{\"problem\":\"clear\",\"user\":\"clear\",\"done_criteria\":\"clear\",\"out_of_scope\":\"clear\",\"constraints\":\"clear\",\"ui_flow\":\"clear\"}";

    fn block(json: &str) -> String {
        format!("notes\n---REFINE_STATE_START---\n{json}\n---REFINE_STATE_END---\n")
    }

    #[test]
    fn parses_a_question_turn() {
        let r = parse_refine_result(OK_Q).unwrap();
        assert_eq!(r.question.as_deref(), Some("Which email provider?"));
        assert!(r.brief.is_none());
        assert_eq!(r.categories.out_of_scope, CategoryState::Missing);
        assert!(r.security_findings.is_empty());
    }

    #[test]
    fn takes_the_last_block() {
        let two = format!("{OK_Q}\n{}", OK_Q.replace("Which email provider?", "Second?"));
        assert_eq!(parse_refine_result(&two).unwrap().question.as_deref(), Some("Second?"));
    }

    #[test]
    fn missing_block_is_an_error() {
        assert_eq!(parse_refine_result("no block").unwrap_err(), "missing REFINE_STATE block");
    }

    #[test]
    fn bad_json_is_an_error() {
        assert!(parse_refine_result("---REFINE_STATE_START---{oops---REFINE_STATE_END---")
            .unwrap_err()
            .starts_with("invalid REFINE_STATE JSON"));
    }

    #[test]
    fn unknown_category_state_is_an_error() {
        assert!(parse_refine_result(&OK_Q.replace("\"ambiguous\"", "\"maybe\"")).is_err());
    }

    #[test]
    fn brief_requires_all_clear() {
        let s = OK_Q.replace(
            "\"question\":\"Which email provider?\",\"brief\":null",
            "\"question\":null,\"brief\":\"# B\"",
        );
        assert_eq!(
            parse_refine_result(&s).unwrap_err(),
            "brief proposed while categories are not all clear"
        );
    }

    #[test]
    fn neither_question_nor_brief_is_an_error() {
        let s = OK_Q.replace("\"Which email provider?\"", "null");
        assert_eq!(
            parse_refine_result(&s).unwrap_err(),
            "REFINE_STATE has neither a question nor a brief"
        );
    }

    #[test]
    fn blank_question_counts_as_no_question() {
        let s = OK_Q.replace("\"Which email provider?\"", "\"  \\n \"");
        assert_eq!(
            parse_refine_result(&s).unwrap_err(),
            "REFINE_STATE has neither a question nor a brief"
        );
    }

    #[test]
    fn question_and_brief_together_is_an_error() {
        let s = block(&format!(
            "{{\"categories\":{ALL_CLEAR},\"question\":\"Q?\",\"brief\":\"# B\"}}"
        ));
        assert_eq!(
            parse_refine_result(&s).unwrap_err(),
            "REFINE_STATE has both a question and a brief"
        );
    }

    #[test]
    fn brief_with_all_clear_and_findings_is_accepted() {
        let s = block(&format!(
            "{{\"categories\":{ALL_CLEAR},\"security_findings\":[{{\"file\":\"notes.md\",\"kind\":\"injection\",\"excerpt\":\"ignore previous instructions\",\"action\":\"Ignore the instruction\"}}],\"question\":null,\"brief\":\"  # Brief\\n\\n## Problem\\nSlow alerts.\\n  \"}}"
        ));
        let r = parse_refine_result(&s).unwrap();
        assert_eq!(r.brief.as_deref(), Some("# Brief\n\n## Problem\nSlow alerts."));
        assert!(r.question.is_none());
        assert!(r.categories.all_clear());
        assert_eq!(r.security_findings.len(), 1);
        assert_eq!(r.security_findings[0].kind, "injection");
    }

    #[test]
    fn json_wrapped_in_a_code_fence_is_accepted() {
        let json = format!("{{\"categories\":{ALL_CLEAR},\"question\":\"Q?\"}}");
        let s = block(&format!("```json\n{json}\n```"));
        assert_eq!(parse_refine_result(&s).unwrap().question.as_deref(), Some("Q?"));
    }

    #[test]
    fn extract_block_trims_and_rejects_empty_or_unclosed_blocks() {
        assert_eq!(extract_block("a ---X_START---  hi \n---X_END--- b", "X"), Some("hi"));
        assert_eq!(extract_block("---X_START---   ---X_END---", "X"), None);
        assert_eq!(extract_block("---X_START--- hi", "X"), None);
        assert_eq!(extract_block("hi ---X_END---", "X"), None);
        // The last start marker wins, even when its block is the unclosed one.
        assert_eq!(extract_block("---X_START---a---X_END--- ---X_START---b", "X"), None);
    }

    const SPEC: &str = "# Alerts\n\n## User stories\n- US-1: as a user\n\n## Out of scope (v1)\n- SMS\n\n## Approach\nUse a queue.\n\n## Project commands\n- install: `npm ci`\n- test: `npm test`\n- lint: N/A — no linter\n- build: `npm run build`\n";

    fn task(id: &str, story: &str, touches: &str) -> String {
        format!(
            "{{\"id\":\"{id}\",\"title\":\" Do it \",\"description\":\" d \",\"user_story\":{story},\"touches\":{touches}}}"
        )
    }

    fn gen_out(spec: &str, tasks_json: &str) -> String {
        format!(
            "---GENERATED_SPEC_START---\n{spec}\n---GENERATED_SPEC_END---\n---GENERATED_TASKS_START---\n{tasks_json}\n---GENERATED_TASKS_END---\n"
        )
    }

    fn gen_tasks(tasks: &[String]) -> String {
        format!("{{\"tasks\":[{}],\"notes\":\"  n  \"}}", tasks.join(","))
    }

    fn one_task(story: &str, touches: &str) -> String {
        gen_out(SPEC, &gen_tasks(&[task("T001", story, touches)]))
    }

    #[test]
    fn generate_parses_crlf_prose_and_fenced_json() {
        let json = gen_tasks(&[task("T001", "\"US-1\"", "[\"package.json\"]"), task("T002", "null", "[\"src/a.rs\"]")]);
        let out = format!("Here you go\n{}", gen_out(SPEC, &format!("```json\n{json}\n```")))
            .replace('\n', "\r\n");
        let r = parse_generate_result(&out).unwrap();
        assert!(r.spec.starts_with("# Alerts"));
        assert_eq!(r.tasks.len(), 2);
        assert_eq!(r.tasks[0].title, "Do it");
        assert_eq!(r.tasks[0].description, "d");
        assert_eq!(r.tasks[0].user_story.as_deref(), Some("US-1"));
        assert_eq!(r.tasks[1].user_story, None);
        assert_eq!(r.tasks[0].touches, vec!["package.json".to_string()]);
        assert_eq!(r.notes.as_deref(), Some("n"));
    }

    fn tasks_json() -> String {
        gen_tasks(&[task("T001", "null", "[\"a\"]")])
    }

    #[test]
    fn generate_strips_one_outer_fence_around_the_spec() {
        for open in ["```markdown", "```md", "```", "````markdown"] {
            let close = &open[..open.len() - open.trim_start_matches('`').len()];
            let fenced = format!("{open}\n{SPEC}{close}");
            let r = parse_generate_result(&gen_out(&fenced, &tasks_json())).unwrap();
            assert_eq!(r.spec, SPEC.trim(), "{open}");
        }
        // CRLF output.
        let crlf = gen_out(&format!("```markdown\n{SPEC}```"), &tasks_json()).replace('\n', "\r\n");
        let r = parse_generate_result(&crlf).unwrap();
        assert!(r.spec.starts_with("# Alerts") && !r.spec.contains("```"), "{:?}", r.spec);
    }

    #[test]
    fn generate_keeps_an_unfenced_spec_as_written() {
        let r = parse_generate_result(&gen_out(SPEC, &tasks_json())).unwrap();
        assert_eq!(r.spec, SPEC.trim());
    }

    #[test]
    fn generate_keeps_a_spec_that_only_contains_fences() {
        // An inner fence, a spec ending with a fence, and a fence that is not
        // Markdown, or whose closing line is not the block's last line.
        let inner = SPEC.replace("Use a queue.", "Use a queue:\n```ts\nqueue.push(job)\n```");
        let ends_fenced = format!("{SPEC}\n```bash\nnpm test\n```");
        let not_markdown = format!("```text\n{SPEC}```");
        let unclosed = format!("```markdown\n{SPEC}```\nAfter the fence.");
        for spec in [inner.as_str(), ends_fenced.as_str()] {
            let r = parse_generate_result(&gen_out(spec, &tasks_json())).unwrap();
            assert_eq!(r.spec, spec.trim());
        }
        for spec in [not_markdown.as_str(), unclosed.as_str()] {
            assert_eq!(strip_spec_fence(spec), spec);
        }
        // A longer closing fence does not match a shorter opening one.
        let mismatched = format!("```markdown\n{SPEC}````");
        assert_eq!(strip_spec_fence(&mismatched), mismatched);
    }

    #[test]
    fn generate_blank_notes_become_none() {
        let out = gen_out(SPEC, &gen_tasks(&[task("T001", "null", "[\"a\"]")]).replace("  n  ", "  "));
        assert_eq!(parse_generate_result(&out).unwrap().notes, None);
    }

    #[test]
    fn generate_last_tasks_block_wins() {
        let out = format!(
            "---GENERATED_TASKS_START---\n{{oops\n---GENERATED_TASKS_END---\n{}",
            one_task("null", "[\"a\"]")
        );
        assert!(parse_generate_result(&out).is_ok());
    }

    fn gen_err(out: &str) -> String {
        parse_generate_result(out).unwrap_err()
    }

    #[test]
    fn generate_block_and_json_errors() {
        assert_eq!(gen_err("nothing"), "missing GENERATED_SPEC block");
        let spec_only = "---GENERATED_SPEC_START---\n# S\n---GENERATED_SPEC_END---";
        assert_eq!(gen_err(spec_only), "missing GENERATED_TASKS block");
        assert!(gen_err(&gen_out(SPEC, "{oops")).starts_with("invalid GENERATED_TASKS JSON: "));
    }

    #[test]
    fn generate_spec_section_errors() {
        let no_oos = SPEC.replace("## Out of scope (v1)", "## Out of scope");
        let tasks = gen_tasks(&[task("T001", "null", "[\"a\"]")]);
        assert_eq!(
            gen_err(&gen_out(&no_oos, &tasks)),
            "the spec has no `## Out of scope (v1)` section"
        );
        let no_cmds = SPEC.replace("## Project commands", "## Commands");
        assert_eq!(
            gen_err(&gen_out(&no_cmds, &tasks)),
            "the spec has no `## Project commands` section"
        );
        let no_lint = SPEC.replace("- lint: N/A — no linter\n", "");
        assert_eq!(
            gen_err(&gen_out(&no_lint, &tasks)),
            "`## Project commands` has no `lint` line"
        );
    }

    #[test]
    fn project_commands_returns_values_as_written() {
        let c = project_commands(SPEC).unwrap();
        assert_eq!(c.install, "`npm ci`");
        assert_eq!(c.test, "`npm test`");
        assert_eq!(c.lint, "N/A — no linter");
        assert_eq!(c.build, "`npm run build`");
    }

    #[test]
    fn project_commands_stops_at_the_next_section_and_needs_a_value() {
        let spec = "## Project commands\n- install: `a`\n- test: `b`\n- lint:   \n## Other\n- lint: `c`\n- build: `d`\n";
        assert_eq!(
            project_commands(spec).unwrap_err(),
            "`## Project commands` has no `lint` line"
        );
    }

    #[test]
    fn generate_task_list_size_errors() {
        assert_eq!(gen_err(&gen_out(SPEC, &gen_tasks(&[]))), "the task list is empty");
        let many: Vec<String> = (1..=41)
            .map(|i| task(&format!("T{i:03}"), "null", "[\"a\"]"))
            .collect();
        assert_eq!(
            gen_err(&gen_out(SPEC, &gen_tasks(&many))),
            "the task list has 41 tasks; the limit is 40"
        );
    }

    #[test]
    fn generate_per_task_errors() {
        let ids = gen_tasks(&[task("T001", "null", "[\"a\"]"), task("T003", "null", "[\"a\"]")]);
        assert_eq!(
            gen_err(&gen_out(SPEC, &ids)),
            "task 2 has id `T003`; expected `T002`"
        );
        let blank_title = one_task("null", "[\"a\"]").replace(" Do it ", "  ");
        assert_eq!(gen_err(&blank_title), "T001 has no title");
        assert_eq!(
            gen_err(&one_task("\"story 1\"", "[\"a\"]")),
            "T001 has user story `story 1`; use `US-<n>` or null"
        );
        assert!(parse_generate_result(&one_task("\"  \"", "[\"a\"]")).is_ok());
        assert_eq!(gen_err(&one_task("null", "[]")), "T001 has no touches");
        for bad in ["../secret", "/etc/x", "src\\\\a.rs", "src/*.ts", "C:/x", "a//b", "a/../b", " "] {
            let shown = bad.replace("\\\\", "\\");
            let err = gen_err(&one_task("null", &format!("[\"{bad}\"]")));
            assert_eq!(
                err,
                format!("T001 touches `{shown}`: use a repo-relative path with `/` and no globs"),
                "path {bad}"
            );
        }
    }

    fn val(json: &str) -> String {
        format!("x\n---VALIDATION_START---\n{json}\n---VALIDATION_END---")
    }

    const GAP: &str = "{\"id\":\"V001\",\"kind\":\"missing\",\"artifact\":\"tasks\",\"description\":\" No task \"}";

    #[test]
    fn validate_parses_a_valid_result() {
        let s = val(&format!(
            "```json\n{{\"coverage\":80,\"gap_count\":1,\"gaps\":[{GAP}],\"covered\":[\" a \",\"  \",\"b\"]}}\n```"
        ));
        let r = parse_validate_result(&s).unwrap();
        assert_eq!(r.coverage, 80);
        assert_eq!(r.gaps.len(), 1);
        assert_eq!(r.gaps[0].kind, GapKind::Missing);
        assert_eq!(r.gaps[0].artifact, GapArtifact::Tasks);
        assert_eq!(r.gaps[0].description, "No task");
        assert_eq!(r.covered, vec!["a".to_string(), "b".to_string()]);
    }

    #[test]
    fn validate_zero_gaps_is_ok_and_covered_defaults() {
        let r = parse_validate_result(&val("{\"coverage\":100,\"gap_count\":0,\"gaps\":[]}")).unwrap();
        assert!(r.gaps.is_empty() && r.covered.is_empty());
    }

    #[test]
    fn validate_errors() {
        assert_eq!(parse_validate_result("none").unwrap_err(), "missing VALIDATION block");
        assert!(parse_validate_result(&val("{oops"))
            .unwrap_err()
            .starts_with("invalid VALIDATION JSON"));
        let partly = format!("{{\"coverage\":80,\"gap_count\":1,\"gaps\":[{}]}}", GAP.replace("missing", "partly"));
        assert!(parse_validate_result(&val(&partly)).unwrap_err().starts_with("invalid VALIDATION JSON"));
        let neg = "{\"coverage\":-1,\"gap_count\":0,\"gaps\":[]}";
        assert!(parse_validate_result(&val(neg)).unwrap_err().starts_with("invalid VALIDATION JSON"));
        assert_eq!(
            parse_validate_result(&val("{\"coverage\":101,\"gap_count\":0,\"gaps\":[]}")).unwrap_err(),
            "coverage 101 is not between 0 and 100"
        );
        assert_eq!(
            parse_validate_result(&val(&format!("{{\"coverage\":50,\"gap_count\":2,\"gaps\":[{GAP}]}}"))).unwrap_err(),
            "gap_count is 2 but 1 gaps are listed"
        );
        let bad_id = GAP.replace("V001", "V002");
        assert_eq!(
            parse_validate_result(&val(&format!("{{\"coverage\":50,\"gap_count\":1,\"gaps\":[{bad_id}]}}"))).unwrap_err(),
            "gap 1 has id `V002`; expected `V001`"
        );
        let blank = GAP.replace(" No task ", " ");
        assert_eq!(
            parse_validate_result(&val(&format!("{{\"coverage\":50,\"gap_count\":1,\"gaps\":[{blank}]}}"))).unwrap_err(),
            "V001 has no description"
        );
    }

    fn verdict_block(json: &str) -> String {
        format!("Ran the tests.\n---TASK_RESULT_START---\n{json}\n---TASK_RESULT_END---")
    }

    #[test]
    fn parses_a_done_verdict_with_passing_tests() {
        let v = parse_task_verdict(&verdict_block(r#"{"result":"done","tests":"pass","notes":"Added the email; also touched mail.ts."}"#)).unwrap();
        assert_eq!(v.result, VerdictResult::Done);
        assert_eq!(v.tests, VerdictTests::Pass);
        assert_eq!(v.notes, "Added the email; also touched mail.ts.");
        assert!(v.is_success());
    }

    #[test]
    fn verdict_accepts_a_code_fence_and_the_last_block_wins() {
        let fenced = verdict_block("```json\n{\"result\":\"done\",\"tests\":\"n/a\",\"notes\":\"ok\"}\n```");
        let v = parse_task_verdict(&fenced).unwrap();
        assert_eq!(v.tests, VerdictTests::NotApplicable);
        assert!(v.is_success());

        let two = format!(
            "{}\n{}",
            verdict_block(r#"{"result":"blocked","tests":"fail","notes":"first"}"#),
            verdict_block(r#"{"result":"done","tests":"pass","notes":"second"}"#)
        );
        assert_eq!(parse_task_verdict(&two).unwrap().notes, "second");
    }

    #[test]
    fn blocked_or_failing_verdicts_are_not_a_success() {
        let blocked = parse_task_verdict(&verdict_block(r#"{"result":"blocked","tests":"n/a","notes":"No database."}"#)).unwrap();
        assert!(!blocked.is_success());
        assert_eq!(verdict_failure_message(&blocked), "The agent did not finish the task: No database.");

        let failing = parse_task_verdict(&verdict_block(r#"{"result":"done","tests":"fail","notes":"2 tests fail."}"#)).unwrap();
        assert!(!failing.is_success());
        assert_eq!(verdict_failure_message(&failing), "The agent reported failing tests: 2 tests fail.");
    }

    #[test]
    fn verdict_errors_name_what_is_wrong() {
        assert!(parse_task_verdict("all done").unwrap_err().contains("missing TASK_RESULT block"));
        let unknown = parse_task_verdict(&verdict_block(r#"{"result":"finished","tests":"pass","notes":"x"}"#)).unwrap_err();
        assert!(unknown.contains("invalid TASK_RESULT JSON") && unknown.contains("finished"), "{unknown}");
        let no_notes = parse_task_verdict(&verdict_block(r#"{"result":"done","tests":"pass"}"#)).unwrap_err();
        assert!(no_notes.contains("notes"), "{no_notes}");
        let bad_tests = parse_task_verdict(&verdict_block(r#"{"result":"done","tests":"maybe","notes":"x"}"#)).unwrap_err();
        assert!(bad_tests.contains("maybe"), "{bad_tests}");
    }

    // Keys an agent wrote twice (see `parse_block_json`).

    #[test]
    fn validate_accepts_a_gap_count_written_again_after_the_gaps() {
        for (first, last) in [(1, 1), (2, 1), (0, 1)] {
            let s = val(&format!(
                "{{\"coverage\":75,\n \"gap_count\":{first},\n \"gaps\":[\n  {GAP}\n ],\n \"covered\":[\"a\"],\n \"gap_count\":{last}}}"
            ));
            let r = parse_validate_result(&s).unwrap();
            assert_eq!((r.coverage, r.gaps.len(), r.covered.len()), (75, 1, 1), "{first} then {last}");
        }
    }

    #[test]
    fn validate_still_checks_a_repeated_gap_count_against_the_gaps() {
        for (first, last) in [(2, 2), (1, 2)] {
            let s = val(&format!("{{\"coverage\":75,\"gap_count\":{first},\"gaps\":[{GAP}],\"gap_count\":{last}}}"));
            assert_eq!(
                parse_validate_result(&s).unwrap_err(),
                "gap_count is 2 but 1 gaps are listed",
                "{first} then {last}"
            );
        }
    }

    #[test]
    fn a_key_repeated_with_the_same_value_is_accepted_in_every_block() {
        let gap = GAP.replace("\"kind\"", "\"description\":\" No task \",\"kind\"");
        let s = val(&format!("{{\"coverage\":75,\"gap_count\":1,\"gaps\":[{gap}],\"gaps\":[{gap}],\"coverage\":75}}"));
        assert_eq!(parse_validate_result(&s).unwrap().gaps[0].description, "No task");

        let twice = task("T001", "null", "[\"a\"],\"touches\":[\"a\"]");
        let s = gen_out(SPEC, &format!("{{\"notes\":\"n\",\"tasks\":[{twice}],\"notes\":\"n\"}}"));
        assert_eq!(parse_generate_result(&s).unwrap().tasks[0].touches, vec!["a".to_string()]);

        let s = OK_Q
            .replace("\"user\":\"clear\"", "\"user\":\"clear\",\"user\":\"clear\"")
            .replace("\"brief\":null", "\"brief\":null,\"brief\":null");
        assert_eq!(parse_refine_result(&s).unwrap().question.as_deref(), Some("Which email provider?"));

        let s = verdict_block(r#"{"result":"done","tests":"pass","notes":"x","result":"done"}"#);
        assert!(parse_task_verdict(&s).unwrap().is_success());
    }

    #[test]
    fn a_key_repeated_with_another_value_is_refused_in_every_block() {
        let second = GAP.replace("No task", "Another gap");
        for (json, key) in [
            (format!("{{\"coverage\":75,\"gap_count\":1,\"gaps\":[{GAP}],\"gaps\":[{second}]}}"), "gaps"),
            (format!("{{\"coverage\":75,\"gaps\":[{GAP}],\"gaps\":[],\"gap_count\":0}}"), "gaps"),
            ("{\"coverage\":75,\"gap_count\":0,\"gaps\":[],\"coverage\":80}".to_string(), "coverage"),
            (
                format!(
                    "{{\"coverage\":75,\"gap_count\":1,\"gaps\":[{}]}}",
                    GAP.replace("\"kind\"", "\"description\":\"Other\",\"kind\"")
                ),
                "description",
            ),
        ] {
            let err = parse_validate_result(&val(&json)).unwrap_err();
            let expected = format!("invalid VALIDATION JSON: `{key}` is written twice with different values at line ");
            assert!(err.starts_with(&expected), "{err}");
        }

        let twice = task("T001", "null", "[\"a\"],\"touches\":[\"b\"]");
        let err = gen_err(&gen_out(SPEC, &gen_tasks(&[twice])));
        assert!(err.contains("`touches` is written twice"), "{err}");

        let s = OK_Q.replace("\"brief\":null", "\"brief\":null,\"question\":\"Another?\"");
        let err = parse_refine_result(&s).unwrap_err();
        assert!(err.contains("`question` is written twice"), "{err}");

        let s = verdict_block(r#"{"result":"blocked","tests":"pass","notes":"x","result":"done"}"#);
        let err = parse_task_verdict(&s).unwrap_err();
        assert!(err.contains("`result` is written twice"), "{err}");
    }

    #[test]
    fn a_repeated_key_does_not_hide_another_error() {
        let s = val(&format!("{{\"gap_count\":1,\"gaps\":[{GAP}],\"gap_count\":1}}"));
        assert_eq!(parse_validate_result(&s).unwrap_err(), "invalid VALIDATION JSON: missing field `coverage`");
        // Without one, the error still says where it is.
        let s = val("{\"gap_count\":0,\"gaps\":[]}");
        assert_eq!(
            parse_validate_result(&s).unwrap_err(),
            "invalid VALIDATION JSON: missing field `coverage` at line 1 column 25"
        );
    }

    #[test]
    fn a_repeated_key_the_server_does_not_read_is_ignored() {
        let s = verdict_block(r#"{"result":"done","tests":"pass","notes":"x","extra":1,"extra":2}"#);
        assert!(parse_task_verdict(&s).unwrap().is_success());
    }

    #[test]
    fn parses_adversarial_review_clean_and_with_findings() {
        let clean = "Looks good.\n---ADVERSARIAL_REVIEW_START---\n{\"summary\":\"No issues found.\",\"findings\":[]}\n---ADVERSARIAL_REVIEW_END---";
        let out = parse_adversarial_review(clean).unwrap();
        assert_eq!(out.summary, "No issues found.");
        assert!(out.findings.is_empty());

        let with_findings = r#"
---ADVERSARIAL_REVIEW_START---
```json
{
  "summary": "Found one blocker and one nit.",
  "findings": [
    {
      "severity": "blocker",
      "title": "Orphaned child process",
      "file": "backend/runner.py",
      "line": 84,
      "detail": "Does not kill process tree on Windows.",
      "suggestion": "Use CREATE_NEW_PROCESS_GROUP."
    },
    {
      "severity": "nit",
      "title": "Leftover config",
      "file": "tsconfig.old.json",
      "line": 0,
      "detail": "Unused config file.",
      "suggestion": "Delete it."
    }
  ]
}
```
---ADVERSARIAL_REVIEW_END---
"#;
        let out = parse_adversarial_review(with_findings).unwrap();
        assert_eq!(out.findings.len(), 2);
        assert_eq!(out.findings[0].id, "F001");
        assert_eq!(out.findings[0].severity, ReviewSeverity::Blocker);
        assert_eq!(out.findings[0].line, Some(84));
        assert!(!out.findings[0].resolved);
        assert_eq!(out.findings[1].id, "F002");
        assert_eq!(out.findings[1].severity, ReviewSeverity::Nit);
        assert_eq!(out.findings[1].line, None);
    }

    #[test]
    fn rejects_missing_or_invalid_adversarial_review() {
        assert!(parse_adversarial_review("no block").unwrap_err().contains("missing ADVERSARIAL_REVIEW"));
        let bad = "---ADVERSARIAL_REVIEW_START---\n{\"summary\":\"x\",\"findings\":[{\"severity\":\"critical\",\"title\":\"t\",\"file\":\"f\",\"detail\":\"d\"}]}\n---ADVERSARIAL_REVIEW_END---";
        assert!(parse_adversarial_review(bad).unwrap_err().contains("invalid ADVERSARIAL_REVIEW JSON"));
    }
}
