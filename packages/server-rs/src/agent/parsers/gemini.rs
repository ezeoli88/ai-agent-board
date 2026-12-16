//! Parses the output of the "Gemini" agent, which runs Antigravity CLI (`agy`)
//! with `--output-format stream-json`.
//!
//! Each line is `{"event": <name>, <name>: {...}}` (agy 1.5.28,
//! https://antigravity.google/docs/cli/headless/):
//! - `init`: once at start; `{model, cwd, tools, ...}`.
//! - `step_update`: `{conversation_id, step_index, state: ACTIVE|DONE, step_type,
//!   text_delta?, tool_name?, tool_info?, usage?}`. `agent_response` text arrives
//!   as `text_delta` chunks of one step; `tool` steps go ACTIVE → DONE with
//!   `tool_info: {name, parameters, output?, error?}`.
//! - `result`: once per turn; `{status, response, error?, usage}`.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use serde_json::Value;
use tracing::debug;

use crate::utils::{SSEEmitter, SSEEvent, SSEEventType};

/// Response text of the step currently streaming, per task.
#[derive(Debug, Default)]
struct PendingText {
    step: i64,
    text: String,
}

static PENDING_TEXT: LazyLock<Mutex<HashMap<String, PendingText>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Adds a `text_delta` of `step` for `task_id` and returns the messages that are
/// now complete: a previous step's text when a new step starts, and this step's
/// text once it is `done`. Whitespace-only text is dropped.
fn push_text(
    pending: &mut HashMap<String, PendingText>,
    task_id: &str,
    step: i64,
    delta: &str,
    done: bool,
) -> Vec<String> {
    let mut finished = Vec::new();
    if pending.get(task_id).is_some_and(|p| p.step != step) {
        finished.extend(take_text(pending, task_id));
    }
    let entry = pending
        .entry(task_id.to_string())
        .or_insert_with(|| PendingText { step, text: String::new() });
    entry.text.push_str(delta);
    if done {
        finished.extend(take_text(pending, task_id));
    }
    finished
}

/// Removes and returns the buffered text of `task_id`, if not blank.
fn take_text(pending: &mut HashMap<String, PendingText>, task_id: &str) -> Option<String> {
    pending
        .remove(task_id)
        .map(|p| p.text.trim().to_string())
        .filter(|t| !t.is_empty())
}

fn with_pending<T>(f: impl FnOnce(&mut HashMap<String, PendingText>) -> T) -> T {
    let mut pending = PENDING_TEXT.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut pending)
}

/// Parses a single line of agy `stream-json` output.
pub async fn parse(line: &str, emitter: &SSEEmitter, task_id: &str) {
    let Ok(parsed) = serde_json::from_str::<Value>(line) else {
        // stdout should only carry JSON in stream-json mode; keep anything else as a log.
        emit_log(emitter, task_id, "info", &format!("Agent: {}", truncate(line, 1000))).await;
        return;
    };

    let event = parsed.get("event").and_then(Value::as_str).unwrap_or("");
    let payload = parsed.get(event).unwrap_or(&Value::Null);

    match event {
        "init" => {
            with_pending(|p| p.remove(task_id));
            let mut parts = Vec::new();
            if let Some(model) = payload.get("model").and_then(Value::as_str) {
                parts.push(format!("model={model}"));
            }
            if let Some(id) = parsed.get("conversation_id").and_then(Value::as_str) {
                parts.push(format!("conversation={}", truncate(id, 8)));
            }
            let msg = if parts.is_empty() {
                "Antigravity CLI started".to_string()
            } else {
                format!("Antigravity CLI started: {}", parts.join(", "))
            };
            emit_log(emitter, task_id, "info", &msg).await;
            emit_chat_message(emitter, task_id, "system", &msg).await;
        }

        "step_update" => parse_step(payload, emitter, task_id).await,

        "result" => {
            if let Some(text) = with_pending(|p| take_text(p, task_id)) {
                emit_agent_text(emitter, task_id, &text).await;
            }

            let status = payload.get("status").and_then(Value::as_str).unwrap_or("UNKNOWN");
            let msg = if status.eq_ignore_ascii_case("SUCCESS") {
                match usage_summary(payload.get("usage")) {
                    Some(usage) => format!("Result: {status} ({usage})"),
                    None => format!("Result: {status}"),
                }
            } else {
                let error = payload
                    .get("error")
                    .and_then(|e| e.as_str().or_else(|| e.get("message").and_then(Value::as_str)))
                    .unwrap_or("no error message");
                format!("Result: {status} -- {}", truncate(error, 1000))
            };
            let level = if status.eq_ignore_ascii_case("SUCCESS") { "info" } else { "error" };
            emit_log(emitter, task_id, level, &msg).await;
            emit_chat_message(emitter, task_id, "system", &msg).await;
        }

        _ => debug!(task_id, "agy event ({event}): {}", truncate(line, 200)),
    }
}

async fn parse_step(step: &Value, emitter: &SSEEmitter, task_id: &str) {
    let step_type = step.get("step_type").and_then(Value::as_str).unwrap_or("");
    let done = step.get("state").and_then(Value::as_str) == Some("DONE");
    let index = step.get("step_index").and_then(Value::as_i64).unwrap_or(-1);

    match step_type {
        "agent_response" => {
            let delta = step.get("text_delta").and_then(Value::as_str).unwrap_or("");
            let finished = with_pending(|p| push_text(p, task_id, index, delta, done));
            for text in finished {
                emit_agent_text(emitter, task_id, &text).await;
            }
        }

        "tool" => {
            // A tool step means the text before it is complete.
            if let Some(text) = with_pending(|p| take_text(p, task_id)) {
                emit_agent_text(emitter, task_id, &text).await;
            }

            let info = step.get("tool_info");
            let name = step
                .get("tool_name")
                .and_then(Value::as_str)
                .or_else(|| info.and_then(|i| i.get("name")).and_then(Value::as_str))
                .unwrap_or("tool");
            let summary = extract_tool_summary(info.and_then(|i| i.get("parameters")));
            // Same id for ACTIVE and DONE so the UI updates one entry.
            let id = match step.get("conversation_id").and_then(Value::as_str) {
                Some(conversation) if index >= 0 => format!("{conversation}:{index}"),
                _ => String::new(),
            };

            if !done {
                let detail = if summary.is_empty() { String::new() } else { format!(": {summary}") };
                emit_log(emitter, task_id, "info", &format!("Tool: {name}{detail}")).await;
                emit_tool_activity(emitter, task_id, &id, name, &summary, "running").await;
            } else if let Some(error) = info.and_then(|i| i.get("error")).filter(|e| !e.is_null()) {
                let message = error
                    .get("message")
                    .and_then(Value::as_str)
                    .or_else(|| error.as_str())
                    .unwrap_or("tool failed");
                emit_log(emitter, task_id, "warn", &format!("Tool error ({name}): {}", truncate(message, 500))).await;
                emit_tool_activity(emitter, task_id, &id, name, truncate(message, 200), "error").await;
            } else {
                emit_tool_activity(emitter, task_id, &id, name, &summary, "completed").await;
            }
        }

        // user_input, checkpoint and anything newer.
        _ => debug!(task_id, step_type, done, "agy step"),
    }
}

/// `in=…, out=…, thinking=…` from a `usage` object.
fn usage_summary(usage: Option<&Value>) -> Option<String> {
    let usage = usage?;
    let parts: Vec<String> = [("input_tokens", "in"), ("output_tokens", "out"), ("thinking_tokens", "thinking")]
        .iter()
        .filter_map(|(key, label)| usage.get(*key).and_then(Value::as_i64).map(|n| format!("{label}={n}")))
        .collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// A short description of a tool call from its parameters. agy uses PascalCase
/// keys (`CommandLine`, `TargetFile`, ...), so keys are matched case-insensitively.
fn extract_tool_summary(parameters: Option<&Value>) -> String {
    let Some(params) = parameters.and_then(Value::as_object) else {
        return String::new();
    };
    const KEYS: &[&str] = &[
        "commandline", "command", "targetfile", "absolutepath", "file_path", "filepath", "path",
        "directorypath", "searchpath", "pattern", "query", "url",
    ];
    for wanted in KEYS {
        let value = params
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(wanted))
            .and_then(|(_, v)| v.as_str());
        if let Some(value) = value {
            return truncate(value, 200).to_string();
        }
    }
    String::new()
}

fn truncate(s: &str, max_len: usize) -> &str {
    if s.len() <= max_len {
        s
    } else {
        let mut end = max_len;
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        &s[..end]
    }
}

async fn emit_agent_text(emitter: &SSEEmitter, task_id: &str, text: &str) {
    emit_log(emitter, task_id, "info", &format!("Agent: {}", truncate(text, 1000))).await;
    emit_chat_message(emitter, task_id, "assistant", text).await;
}

async fn emit_log(emitter: &SSEEmitter, task_id: &str, level: &str, message: &str) {
    emitter.emit_log(task_id, level, message, None).await;
}

async fn emit_chat_message(emitter: &SSEEmitter, task_id: &str, role: &str, content: &str) {
    let data = serde_json::json!({
        "id": uuid::Uuid::new_v4().to_string(),
        "role": role,
        "content": content,
        "timestamp": chrono::Utc::now().to_rfc3339(),
    });
    emitter
        .emit(
            task_id,
            SSEEvent {
                event_type: SSEEventType::ChatMessage,
                data,
            },
        )
        .await;
}

async fn emit_tool_activity(
    emitter: &SSEEmitter,
    task_id: &str,
    id: &str,
    name: &str,
    summary: &str,
    status: &str,
) {
    let tool_id = if id.is_empty() {
        uuid::Uuid::new_v4().to_string()
    } else {
        id.to_string()
    };
    let data = serde_json::json!({
        "id": tool_id,
        "name": name,
        "summary": summary,
        "status": status,
        "timestamp": chrono::Utc::now().to_rfc3339(),
    });
    emitter
        .emit(
            task_id,
            SSEEvent {
                event_type: SSEEventType::ToolActivity,
                data,
            },
        )
        .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn text_deltas_join_into_one_message_per_step() {
        let mut pending = HashMap::new();
        assert!(push_text(&mut pending, "t", 3, "Hel", false).is_empty());
        assert!(push_text(&mut pending, "t", 3, "lo", false).is_empty());
        assert_eq!(push_text(&mut pending, "t", 3, "\n", true), vec!["Hello".to_string()]);
        assert!(pending.is_empty());
    }

    #[test]
    fn new_step_flushes_previous_text_and_tasks_stay_apart() {
        let mut pending = HashMap::new();
        push_text(&mut pending, "a", 1, "first", false);
        push_text(&mut pending, "b", 7, "other task", false);
        assert_eq!(push_text(&mut pending, "a", 2, "second", false), vec!["first".to_string()]);
        assert_eq!(take_text(&mut pending, "a").as_deref(), Some("second"));
        assert_eq!(take_text(&mut pending, "b").as_deref(), Some("other task"));
    }

    #[test]
    fn blank_text_is_dropped() {
        let mut pending = HashMap::new();
        assert!(push_text(&mut pending, "t", 1, " \n", true).is_empty());
        assert_eq!(take_text(&mut pending, "missing"), None);
    }

    #[test]
    fn tool_summary_reads_pascal_case_keys() {
        assert_eq!(extract_tool_summary(Some(&json!({"CommandLine": "Get-ChildItem"}))), "Get-ChildItem");
        assert_eq!(extract_tool_summary(Some(&json!({"Overwrite": true, "TargetFile": "C:\\x\\a.rs"}))), "C:\\x\\a.rs");
        assert_eq!(extract_tool_summary(Some(&json!({"query": "fn main"}))), "fn main");
        assert_eq!(extract_tool_summary(Some(&json!({"Other": 1}))), "");
        assert_eq!(extract_tool_summary(None), "");
    }

    #[test]
    fn usage_summary_formats_known_counts() {
        let usage = json!({"input_tokens": 26006, "output_tokens": 108, "thinking_tokens": 63, "total_tokens": 26114});
        assert_eq!(usage_summary(Some(&usage)).as_deref(), Some("in=26006, out=108, thinking=63"));
        assert_eq!(usage_summary(Some(&json!({}))), None);
        assert_eq!(usage_summary(None), None);
    }
}
