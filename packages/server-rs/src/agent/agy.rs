//! Antigravity CLI (`agy`), the CLI behind the "Gemini" agent.
//!
//! The dashboard still shows the agent as "Gemini" (agent type `gemini`, so
//! stored tasks keep working), but runs Google's Antigravity CLI instead of
//! Gemini CLI. agy encodes the reasoning effort in the model slug
//! (`gemini-4-neon-high`), so the catalog lists model families and the runner
//! appends the chosen effort.
//!
//! Sources: `agy models` and `agy --help` (agy 1.5.28), and
//! https://antigravity.google/docs/cli/headless/ (checked 2026-12-10).

use serde_json::Value;

/// A Gemini model family as offered by agy. The slugs agy accepts are
/// `{id}-{effort}` for each of `efforts`.
#[derive(Debug)]
pub struct AgyModelFamily {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    /// Effort suffixes agy lists for this family, low → high.
    pub efforts: &'static [&'static str],
    /// Suffix used when the task picks no effort (or one the family lacks).
    pub default_effort: &'static str,
}

/// Families offered under "Gemini", first one is the UI default.
pub const AGY_MODEL_FAMILIES: &[AgyModelFamily] = &[
    AgyModelFamily {
        id: "gemini-4-neon",
        name: "Gemini 4 Neon",
        description: "Between Carbon's depth and Hydrogen's speed, for planning and harder changes",
        efforts: &["low", "medium", "high", "xhigh"],
        default_effort: "high",
    },
    AgyModelFamily {
        id: "gemini-4-hydrogen",
        name: "Gemini 4 Hydrogen",
        description: "Fastest, for everyday edits and test runs",
        efforts: &["low", "medium", "high", "xhigh"],
        default_effort: "high",
    },
];

/// Slug passed to `agy --model`.
///
/// A known family gets the effort suffix: the requested level when the family
/// offers it, else the family default. Anything else (a full slug such as
/// `gemini-4-carbon-high`, or an unknown model) is passed unchanged.
pub fn agy_model_slug(model: &str, effort: Option<&str>) -> String {
    match AGY_MODEL_FAMILIES.iter().find(|f| f.id == model) {
        Some(family) => {
            let level = effort
                .and_then(|e| family.efforts.iter().find(|l| l.eq_ignore_ascii_case(e.trim())))
                .copied()
                .unwrap_or(family.default_effort);
            format!("{}-{level}", family.id)
        }
        None => model.to_string(),
    }
}

/// The one NDJSON message agy reads from stdin with `--input-format stream-json`.
/// `serde_json` escapes newlines, so the whole prompt stays on one line.
pub fn agy_stdin_message(prompt: &str) -> String {
    serde_json::json!({ "event": "user", "message": { "content": prompt } }).to_string()
}

/// Payload of the last `{"event":"result","result":{...}}` line in agy's
/// stream-json output.
fn last_result(output: &str) -> Option<Value> {
    output.lines().rev().find_map(|line| {
        let mut event: Value = serde_json::from_str(line.trim()).ok()?;
        if event.get("event")?.as_str()? != "result" {
            return None;
        }
        event.get_mut("result").map(Value::take)
    })
}

/// Final response text of the turn (`result.response`), when present.
pub fn agy_final_response(output: &str) -> Option<String> {
    last_result(output)?
        .get("response")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(str::to_string)
}

/// Error message when agy reports the turn as failed.
///
/// agy can exit with code 0 while the result status is `ERROR`, `CANCELED`,
/// `INTERRUPTED`, etc., so the exit code alone is not enough. Returns `None`
/// when the status is `SUCCESS` or there is no result with a status.
pub fn agy_failed_result(output: &str) -> Option<String> {
    let result = last_result(output)?;
    let status = result.get("status").and_then(Value::as_str)?;
    if status.eq_ignore_ascii_case("SUCCESS") {
        return None;
    }
    let error = result.get("error").and_then(|e| {
        e.as_str()
            .or_else(|| e.get("message").and_then(Value::as_str))
            .map(str::trim)
            .filter(|m| !m.is_empty())
    });
    Some(match error {
        Some(message) => format!("Antigravity CLI turn ended with status {status}: {message}"),
        None => format!("Antigravity CLI turn ended with status {status}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn families_have_valid_defaults() {
        for family in AGY_MODEL_FAMILIES {
            assert!(family.efforts.contains(&family.default_effort), "{}", family.id);
        }
    }

    #[test]
    fn slug_appends_requested_or_default_effort() {
        assert_eq!(agy_model_slug("gemini-4-neon", Some("xhigh")), "gemini-4-neon-xhigh");
        assert_eq!(agy_model_slug("gemini-4-hydrogen", Some(" Low ")), "gemini-4-hydrogen-low");
        assert_eq!(agy_model_slug("gemini-4-neon", None), "gemini-4-neon-high");
        // A level the family does not list falls back to its default.
        assert_eq!(agy_model_slug("gemini-4-hydrogen", Some("max")), "gemini-4-hydrogen-high");
    }

    #[test]
    fn slug_passes_other_models_through() {
        assert_eq!(agy_model_slug("gemini-4-carbon-high", Some("low")), "gemini-4-carbon-high");
        assert_eq!(agy_model_slug("claude-opus-5-5-high", None), "claude-opus-5-5-high");
    }

    #[test]
    fn stdin_message_is_one_json_line() {
        let line = agy_stdin_message("line one\nline \"two\"");
        assert!(!line.contains('\n'));
        let v: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["event"], "user");
        assert_eq!(v["message"]["content"], "line one\nline \"two\"");
    }

    /// Trimmed from a real `agy` 1.5.28 stream-json run.
    const SUCCESS_OUTPUT: &str = r#"{"event":"init","conversation_id":"c1","init":{"model":"gemini-4-hydrogen-low","cwd":"C:\\x","tools":["run_command"]}}
{"event":"step_update","step_update":{"conversation_id":"c1","step_index":3,"state":"ACTIVE","step_type":"agent_response","text_delta":"DONE"}}
{"event":"result","result":{"conversation_id":"c1","status":"SUCCESS","response":"DONE\n","duration_seconds":9.1,"num_turns":1}}"#;

    #[test]
    fn success_result_gives_response_and_no_error() {
        assert_eq!(agy_final_response(SUCCESS_OUTPUT).as_deref(), Some("DONE"));
        assert_eq!(agy_failed_result(SUCCESS_OUTPUT), None);
    }

    #[test]
    fn failed_result_reports_status_and_error() {
        let out = r#"{"event":"result","result":{"status":"ERROR","error":"quota exhausted"}}"#;
        assert_eq!(
            agy_failed_result(out).as_deref(),
            Some("Antigravity CLI turn ended with status ERROR: quota exhausted")
        );
        let out = r#"{"event":"result","result":{"status":"CANCELED"}}"#;
        assert_eq!(agy_failed_result(out).as_deref(), Some("Antigravity CLI turn ended with status CANCELED"));
        let out = r#"{"event":"result","result":{"status":"ERROR","error":{"message":"boom"}}}"#;
        assert!(agy_failed_result(out).unwrap().ends_with(": boom"));
    }

    #[test]
    fn last_result_wins_and_missing_result_is_not_a_failure() {
        let out = format!("{}\n{}", r#"{"event":"result","result":{"status":"ERROR"}}"#, SUCCESS_OUTPUT);
        assert_eq!(agy_failed_result(&out), None);
        assert_eq!(agy_failed_result("plain text\n{\"event\":\"init\"}"), None);
        assert_eq!(agy_final_response(""), None);
    }
}
