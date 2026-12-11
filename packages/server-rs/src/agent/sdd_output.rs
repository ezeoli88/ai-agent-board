//! Parsers for the machine-readable blocks spec-stage agents end their output with.

use serde::Deserialize;

use crate::models::sdd::{BriefCategories, SecurityFinding};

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
/// the user as the reason the run failed.
///
/// Exactly one of `question` / `brief` must be non-blank (both are returned
/// trimmed), and a brief is only accepted when every category is clear.
pub fn parse_refine_result(output: &str) -> Result<RefineResult, String> {
    let block = extract_block(output, "REFINE_STATE").ok_or("missing REFINE_STATE block")?;
    let mut result: RefineResult = serde_json::from_str(strip_code_fence(block))
        .map_err(|e| format!("invalid REFINE_STATE JSON: {e}"))?;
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

fn non_blank(value: Option<String>) -> Option<String> {
    value
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::sdd::CategoryState;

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
}
