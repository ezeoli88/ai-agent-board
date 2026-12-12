//! MiniMax API client with SSE streaming.
//!
//! Handles HTTP communication with the MiniMax chat completions API,
//! including SSE stream parsing, tool call delta accumulation, and error mapping.

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{anyhow, Result};
use reqwest::header::{HeaderMap, HeaderValue, AUTHORIZATION, CONTENT_TYPE};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::utils::SSEEmitter;

const BASE_URL: &str = "https://api.minimax.io/v1";

// ── Model catalog ───────────────────────────────────────────────────────
//
// Source: https://platform.minimax.io/docs/faq/models and
// https://platform.minimax.io/docs/api-reference/text-chat-openai.md (checked 2026-12-10).
// The M2.x family (M2, M2.1, M2.5, M2.7 and their -highspeed variants) is retired.

/// Default MiniMax model: the documented flagship.
pub const MINIMAX_DEFAULT_MODEL: &str = "MiniMax-M4";

/// Known MiniMax text models as `(id, display name)`, default model first,
/// newest first. Used when the live `/v1/models` list is unavailable.
pub const MINIMAX_FALLBACK_MODELS: &[(&str, &str)] = &[
    (MINIMAX_DEFAULT_MODEL, "MiniMax M4"),
    ("MiniMax-M3.1-Flash", "MiniMax M3.1 Flash"),
    ("MiniMax-M3", "MiniMax M3"),
];

/// `reasoning_effort` values accepted by MiniMax-M4 and MiniMax-M3.1-Flash, low → high.
/// All of them exist 1:1 in our effort vocabulary. `none` is rejected (HTTP 400).
const MINIMAX_EFFORT_LEVELS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

/// `reasoning_effort` sent to M4 / M3.1-Flash when the task does not pick a level
/// (or picks one the model does not accept). MiniMax itself defaults to `max`,
/// the slowest and most expensive level, so we never leave the field out for them.
const MINIMAX_DEFAULT_EFFORT: &str = "high";

/// Recommended `max_completion_tokens` for every current text model (M4 max is
/// 262144, M3.1-Flash / M3 max is 524288). Thinking tokens count against it.
const DEFAULT_MAX_COMPLETION_TOKENS: u32 = 131_072;

/// Output budget for internal summarization calls. Generous on purpose: thinking
/// tokens count against it, and a too-small budget yields `finish_reason: "length"`
/// with empty `content`. Only generated tokens are billed, not the cap.
const SUMMARY_MAX_COMPLETION_TOKENS: u32 = 32_768;

/// Timeout for the model-list request used by the model catalog.
const LIST_MODELS_TIMEOUT_SECS: u64 = 5;

/// Timeout for the model-list request used for API key validation.
const VALIDATE_KEY_TIMEOUT_SECS: u64 = 15;

/// Display name for a MiniMax model ID; the raw ID when it is not a known model.
pub fn minimax_display_name(id: &str) -> String {
    MINIMAX_FALLBACK_MODELS
        .iter()
        .find(|(known, _)| known.eq_ignore_ascii_case(id))
        .map(|(_, name)| (*name).to_string())
        .unwrap_or_else(|| id.to_string())
}

/// Reasoning effort levels a MiniMax model accepts (low → high) and the level we
/// send when the task does not choose one.
///
/// MiniMax-M4 and MiniMax-M3.1-Flash accept `low|medium|high|xhigh|max`; we default
/// them to [`MINIMAX_DEFAULT_EFFORT`] instead of MiniMax's own `max`. MiniMax-M3
/// ignores `reasoning_effort`, and unknown models are not assumed to support it,
/// so both return an empty list and no default.
pub fn minimax_effort_levels(model_id: &str) -> (Vec<&'static str>, Option<&'static str>) {
    let tunable = ["MiniMax-M4", "MiniMax-M3.1-Flash"]
        .iter()
        .any(|m| m.eq_ignore_ascii_case(model_id));
    if tunable {
        (MINIMAX_EFFORT_LEVELS.to_vec(), Some(MINIMAX_DEFAULT_EFFORT))
    } else {
        (Vec::new(), None)
    }
}

/// Maps a requested effort to the value sent as `reasoning_effort`.
///
/// A level the model accepts is sent as is. No level, or one the model does not
/// accept, falls back to the model's default (see [`minimax_effort_levels`]).
/// Returns `None` only for models without effort support: the field is then
/// omitted.
pub fn resolve_minimax_effort(model_id: &str, effort: Option<&str>) -> Option<&'static str> {
    let (levels, default) = minimax_effort_levels(model_id);
    effort
        .map(str::trim)
        .and_then(|requested| {
            levels
                .into_iter()
                .find(|level| level.eq_ignore_ascii_case(requested))
        })
        .or(default)
}

/// Lists the MiniMax text models available to `api_key` via `GET /v1/models`
/// (no tokens consumed).
///
/// Keeps only IDs starting with `MiniMax-M`, newest (`created`) first. Returns an
/// error when the request fails, the key is rejected, or no such model is listed,
/// so callers can fall back to [`MINIMAX_FALLBACK_MODELS`]. Errors never contain
/// the key.
pub async fn list_minimax_models(api_key: &str) -> Result<Vec<String>, String> {
    let (status, body) = fetch_models(api_key, LIST_MODELS_TIMEOUT_SECS)
        .await
        .map_err(|e| format!("MiniMax model list request failed: {e}"))?;

    match interpret_models_response(status, &body) {
        ModelsResponse::Models(json) => {
            let ids = parse_models_list(&json);
            if ids.is_empty() {
                Err("MiniMax model list contained no MiniMax-M models".to_string())
            } else {
                Ok(ids)
            }
        }
        ModelsResponse::InvalidKey => Err("MiniMax rejected the API key".to_string()),
        ModelsResponse::RateLimited => Err("MiniMax model list request was rate limited".to_string()),
        ModelsResponse::Failed(msg) => Err(msg),
    }
}

/// Sends `GET /v1/models` and returns the HTTP status and body text.
async fn fetch_models(api_key: &str, timeout_secs: u64) -> Result<(u16, String)> {
    let resp = reqwest::Client::new()
        .get(format!("{BASE_URL}/models"))
        .header(AUTHORIZATION, format!("Bearer {api_key}"))
        .timeout(std::time::Duration::from_secs(timeout_secs))
        .send()
        .await
        // Strip the URL from reqwest errors; it carries no key, but keep messages short.
        .map_err(|e| anyhow!("{}", e.without_url()))?;
    let status = resp.status().as_u16();
    let body = resp.text().await.unwrap_or_default();
    Ok((status, body))
}

/// Outcome of a `GET /v1/models` call.
#[derive(Debug)]
enum ModelsResponse {
    /// Successful response carrying a `data` array.
    Models(Value),
    /// HTTP 401, or MiniMax auth error codes 1004 / 2049.
    InvalidKey,
    /// HTTP 429 (only authenticated keys get rate limited).
    RateLimited,
    /// Anything else, with a user-facing message.
    Failed(String),
}

/// Classifies a `/v1/models` response. MiniMax may report errors as a
/// `base_resp` inside an HTTP 200, so error codes are checked before the status.
fn interpret_models_response(status: u16, body: &str) -> ModelsResponse {
    let json = serde_json::from_str::<Value>(body).ok();

    if let Some((code, message)) = json.as_ref().and_then(extract_minimax_error) {
        return match code {
            1004 | 2049 => ModelsResponse::InvalidKey,
            _ => ModelsResponse::Failed(message),
        };
    }

    match status {
        200..=299 => match json {
            Some(j) if j.get("data").is_some_and(Value::is_array) => ModelsResponse::Models(j),
            _ => ModelsResponse::Failed(format!(
                "Unexpected response from MiniMax API: HTTP {status} without a model list"
            )),
        },
        401 => ModelsResponse::InvalidKey,
        429 => ModelsResponse::RateLimited,
        _ => ModelsResponse::Failed(format!("Unexpected response from MiniMax API: HTTP {status}")),
    }
}

/// True for IDs of retired MiniMax text families: M1 and the M2.x family
/// (M2, M2.1, M2.5, M2.7 and their `-highspeed` variants). `/v1/models` can still
/// list them, but requests to them fail. Newer families (M3 and up) are kept,
/// so a future model shows up without a code change.
fn is_retired_minimax_model(id: &str) -> bool {
    let Some(rest) = id.strip_prefix("MiniMax-M") else {
        return false;
    };
    let major: String = rest.chars().take_while(char::is_ascii_digit).collect();
    major.parse::<u32>().is_ok_and(|n| n < 3)
}

/// Extracts current `MiniMax-M*` model IDs from a `/v1/models` body, newest
/// first. Retired families are skipped, entries without `created` sort last and
/// duplicates are dropped.
fn parse_models_list(json: &Value) -> Vec<String> {
    let mut entries: Vec<(i64, String)> = json
        .get("data")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let id = item.get("id")?.as_str()?.trim();
                    if !id.starts_with("MiniMax-M") || is_retired_minimax_model(id) {
                        return None;
                    }
                    let created = item.get("created").and_then(Value::as_i64).unwrap_or(0);
                    Some((created, id.to_string()))
                })
                .collect()
        })
        .unwrap_or_default();

    // Stable sort keeps the API order for equal timestamps.
    entries.sort_by(|a, b| b.0.cmp(&a.0));

    let mut seen = std::collections::HashSet::new();
    entries
        .into_iter()
        .filter_map(|(_, id)| seen.insert(id.clone()).then_some(id))
        .collect()
}

/// Builds an OpenAI-compatible chat completion body for current MiniMax models.
///
/// - `temperature` / `top_p` are not sent: they are fixed (1 / 0.95) and ignored.
/// - `max_completion_tokens` replaces the deprecated `max_tokens`.
/// - `reasoning_split: true` keeps thinking in `reasoning_content` instead of
///   `<think>` tags in `content` (replaces the old `X-Reasoning-Split` header).
/// - `reasoning_effort` is the requested level if the model accepts it, else the
///   model's default; it is left out only for models without effort support.
fn build_chat_body(
    model: &str,
    messages: &[Value],
    tools: Option<&[Value]>,
    effort: Option<&str>,
    stream: bool,
    max_completion_tokens: u32,
) -> Value {
    let mut body = serde_json::json!({
        "model": model,
        "messages": messages,
        "stream": stream,
        "max_completion_tokens": max_completion_tokens,
        "reasoning_split": true,
    });

    if stream {
        body["stream_options"] = serde_json::json!({ "include_usage": true });
    }

    if let Some(level) = resolve_minimax_effort(model, effort) {
        body["reasoning_effort"] = serde_json::json!(level);
    }

    if let Some(tools) = tools {
        if !tools.is_empty() {
            body["tools"] = serde_json::json!(tools);
            body["tool_choice"] = serde_json::json!("auto");
        }
    }

    body
}

// ── Types ───────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccumulatedToolCall {
    pub id: String,
    #[serde(rename = "type")]
    pub call_type: String,
    pub function: ToolCallFunction,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallFunction {
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, Default)]
pub struct Usage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
}

#[derive(Debug, Clone)]
pub struct StreamResult {
    pub content: String,
    pub reasoning_details: Vec<String>,
    pub tool_calls: Vec<AccumulatedToolCall>,
    pub usage: Usage,
    pub finish_reason: String,
}

// ── Client ──────────────────────────────────────────────────────────────

#[derive(Clone)]
pub struct MiniMaxClient {
    http: reqwest::Client,
    api_key: String,
    base_url: String,
}

impl MiniMaxClient {
    pub fn new(api_key: &str) -> Self {
        Self {
            http: reqwest::Client::new(),
            api_key: api_key.to_string(),
            base_url: BASE_URL.to_string(),
        }
    }

    fn headers(&self) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {}", self.api_key)).unwrap(),
        );
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers
    }

    /// Stream a chat completion, emitting SSE events for the frontend.
    ///
    /// Content chunks are emitted as chat_message events. Tool call deltas
    /// are accumulated internally and returned in the final result.
    /// `effort` is resolved with [`resolve_minimax_effort`] before it is sent.
    #[allow(clippy::too_many_arguments)]
    pub async fn stream_chat(
        &self,
        model: &str,
        messages: &[Value],
        tools: Option<&[Value]>,
        effort: Option<&str>,
        sse_emitter: &Arc<SSEEmitter>,
        task_id: &str,
        cancel: CancellationToken,
    ) -> Result<StreamResult> {
        let body = build_chat_body(
            model,
            messages,
            tools,
            effort,
            true,
            DEFAULT_MAX_COMPLETION_TOKENS,
        );

        let url = format!("{}/chat/completions", self.base_url);
        let response = self
            .http
            .post(&url)
            .headers(self.headers())
            .json(&body)
            .send()
            .await?;

        if !response.status().is_success() {
            let status = response.status();
            let text = response.text().await.unwrap_or_default();
            if let Ok(json) = serde_json::from_str::<Value>(&text) {
                if let Some(mapped) = parse_minimax_error(&json) {
                    return Err(anyhow!("API error {}: {}", status, mapped));
                }
            }
            return Err(anyhow!("API error {}: {}", status, text));
        }

        // MiniMax can answer a streaming request with a plain JSON error body
        // (`base_resp`) and HTTP 200, e.g. for a retired model (2069). Only a JSON
        // content type is treated this way; anything else goes to the SSE parser.
        let is_json = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.contains("application/json"));
        if is_json {
            let status = response.status();
            let text = response.text().await.unwrap_or_default();
            if let Ok(json) = serde_json::from_str::<Value>(&text) {
                if let Some(mapped) = parse_minimax_error(&json) {
                    return Err(anyhow!("API error: {}", mapped));
                }
            }
            return Err(anyhow!(
                "Unexpected non-streaming response from MiniMax API (HTTP {}): {}",
                status,
                truncate_for_error(&text)
            ));
        }

        let mut content = String::new();
        let mut reasoning_details: Vec<String> = Vec::new();
        let mut tool_calls_map: HashMap<usize, AccumulatedToolCall> = HashMap::new();
        let mut usage = Usage::default();
        let mut finish_reason = String::new();
        let mut chunk_count: u64 = 0;

        // Content buffer for batching SSE emissions (emit every ~200 chars)
        let mut content_buffer = String::new();

        use futures::StreamExt;
        let mut stream = response.bytes_stream();
        let mut line_buffer = String::new();
        // Lines that are not SSE fields; a JSON error body sent without a JSON
        // content type ends up here.
        let mut non_sse_text = String::new();

        loop {
            tokio::select! {
                _ = cancel.cancelled() => {
                    break;
                }
                chunk = stream.next() => {
                    match chunk {
                        Some(Ok(bytes)) => {
                            line_buffer.push_str(&String::from_utf8_lossy(&bytes));

                            while let Some(line_end) = line_buffer.find('\n') {
                                let line = line_buffer[..line_end].trim_end_matches('\r').to_string();
                                line_buffer = line_buffer[line_end + 1..].to_string();

                                if line.is_empty() || line.starts_with(':') {
                                    continue;
                                }

                                if let Some(data) = line.strip_prefix("data: ") {
                                    let data = data.trim();
                                    if data == "[DONE]" {
                                        continue;
                                    }

                                    if let Ok(chunk_json) = serde_json::from_str::<Value>(data) {
                                        chunk_count += 1;
                                        if let Some(err) = process_chunk(
                                            &chunk_json,
                                            &mut content,
                                            &mut content_buffer,
                                            &mut reasoning_details,
                                            &mut tool_calls_map,
                                            &mut usage,
                                            &mut finish_reason,
                                            sse_emitter,
                                            task_id,
                                        ).await {
                                            return Err(anyhow!("API error: {err}"));
                                        }
                                    }
                                } else if !is_sse_field_line(&line) && non_sse_text.len() < 16_384 {
                                    non_sse_text.push_str(&line);
                                    non_sse_text.push('\n');
                                }
                            }
                        }
                        Some(Err(e)) => {
                            let msg = format!("Stream error: {e}");
                            sse_emitter.emit_log(task_id, "error", &msg, None).await;
                            return Err(anyhow!(msg));
                        }
                        None => break,
                    }
                }
            }
        }

        // Flush remaining content buffer
        if !content_buffer.is_empty() {
            // Content is accumulated in `content` already, no need to emit partial here
        }

        if chunk_count == 0 {
            non_sse_text.push_str(&line_buffer);
            if let Some(err) = non_sse_error_message(&non_sse_text) {
                return Err(anyhow!("API error: {err}"));
            }
        }

        if chunk_count == 0 && content.is_empty() && tool_calls_map.is_empty() {
            sse_emitter
                .emit_log(task_id, "warn", "No response received from API (0 chunks)", None)
                .await;
        }

        let tool_calls: Vec<AccumulatedToolCall> = {
            let mut entries: Vec<(usize, AccumulatedToolCall)> =
                tool_calls_map.into_iter().collect();
            entries.sort_by_key(|(k, _)| *k);
            entries.into_iter().map(|(_, v)| v).collect()
        };

        Ok(StreamResult {
            content,
            reasoning_details,
            tool_calls,
            usage,
            finish_reason,
        })
    }

    /// Simple non-streaming completion for internal use (context summarization).
    ///
    /// Uses `low` effort where the model supports it and a budget large enough
    /// for thinking plus the answer. Fails instead of returning an empty string
    /// when the budget runs out before any content is produced.
    pub async fn simple_completion(&self, model: &str, prompt: &str) -> Result<String> {
        let messages = [serde_json::json!({"role": "user", "content": prompt})];
        let body = build_chat_body(
            model,
            &messages,
            None,
            Some("low"),
            false,
            SUMMARY_MAX_COMPLETION_TOKENS,
        );

        let url = format!("{}/chat/completions", self.base_url);
        let response = self
            .http
            .post(&url)
            .headers(self.headers())
            .json(&body)
            .send()
            .await?;

        if !response.status().is_success() {
            let status = response.status();
            let text = response.text().await.unwrap_or_default();
            return Err(anyhow!("API error {status}: {text}"));
        }

        let data: Value = response.json().await?;
        extract_completion_content(&data)
    }
}

/// Reads `choices[0].message.content` from a non-streaming completion, surfacing
/// MiniMax errors (`base_resp` in an HTTP 200) and empty truncated answers.
fn extract_completion_content(data: &Value) -> Result<String> {
    if let Some(mapped) = parse_minimax_error(data) {
        return Err(anyhow!("API error: {mapped}"));
    }

    let choice = &data["choices"][0];
    let content = choice["message"]["content"].as_str().unwrap_or("").to_string();

    if content.trim().is_empty() && choice["finish_reason"].as_str() == Some("length") {
        return Err(anyhow!(
            "MiniMax response hit the output token limit before producing content"
        ));
    }

    Ok(content)
}

/// Whether a line is an SSE field other than `data` (`event:`, `id:`, `retry:`).
fn is_sse_field_line(line: &str) -> bool {
    ["event:", "id:", "retry:", "data:"]
        .iter()
        .any(|prefix| line.starts_with(prefix))
}

/// Error message from a body that arrived on a streaming request without any
/// SSE `data:` chunk, if it is a JSON MiniMax / OpenAI-style error.
fn non_sse_error_message(text: &str) -> Option<String> {
    let json = serde_json::from_str::<Value>(text.trim()).ok()?;
    chunk_error_message(&json)
}

/// Shortens a response body for inclusion in an error message.
fn truncate_for_error(text: &str) -> String {
    const MAX_CHARS: usize = 300;
    match text.char_indices().nth(MAX_CHARS) {
        Some((idx, _)) => format!("{}...", &text[..idx]),
        None => text.to_string(),
    }
}

// ── Chunk Processing ────────────────────────────────────────────────────

/// Applies one stream chunk to the accumulators.
///
/// Returns `Some(message)` when the chunk carries an API error, which ends the stream.
#[allow(clippy::too_many_arguments)]
async fn process_chunk(
    chunk: &Value,
    content: &mut String,
    content_buffer: &mut String,
    reasoning_details: &mut Vec<String>,
    tool_calls_map: &mut HashMap<usize, AccumulatedToolCall>,
    usage: &mut Usage,
    finish_reason: &mut String,
    sse_emitter: &Arc<SSEEmitter>,
    task_id: &str,
) -> Option<String> {
    // Usage
    if let Some(u) = chunk.get("usage") {
        usage.prompt_tokens = u.get("prompt_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
        usage.completion_tokens = u
            .get("completion_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        usage.total_tokens = u.get("total_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
    }

    // API-level error: `base_resp` with a non-zero code, or an `error` object
    if let Some(msg) = chunk_error_message(chunk) {
        sse_emitter
            .emit_log(task_id, "error", &format!("API error: {msg}"), None)
            .await;
        return Some(msg);
    }

    let choice = chunk.get("choices").and_then(|c| c.get(0))?;

    if let Some(fr) = choice.get("finish_reason").and_then(|v| v.as_str()) {
        *finish_reason = fr.to_string();
    }

    let delta = choice.get("delta")?;

    // Reasoning details
    if let Some(rd) = delta.get("reasoning_details").and_then(|v| v.as_array()) {
        for item in rd {
            if let Some(text) = item.get("text").and_then(|v| v.as_str()) {
                reasoning_details.push(text.to_string());
            }
        }
    }
    if let Some(rc) = delta.get("reasoning_content").and_then(|v| v.as_str()) {
        reasoning_details.push(rc.to_string());
    }

    // Content
    if let Some(c) = delta.get("content").and_then(|v| v.as_str()) {
        content.push_str(c);
        content_buffer.push_str(c);
    }

    // Tool calls
    if let Some(tcs) = delta.get("tool_calls").and_then(|v| v.as_array()) {
        for tc in tcs {
            let idx = tc.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;

            let entry = tool_calls_map
                .entry(idx)
                .or_insert_with(|| AccumulatedToolCall {
                    id: String::new(),
                    call_type: "function".to_string(),
                    function: ToolCallFunction {
                        name: String::new(),
                        arguments: String::new(),
                    },
                });

            if let Some(id) = tc.get("id").and_then(|v| v.as_str()) {
                entry.id = id.to_string();
            }
            if let Some(func) = tc.get("function") {
                if let Some(name) = func.get("name").and_then(|v| v.as_str()) {
                    entry.function.name = name.to_string();
                }
                if let Some(args) = func.get("arguments").and_then(|v| v.as_str()) {
                    entry.function.arguments.push_str(args);
                }
            }
        }
    }

    None
}

/// Error message carried by a stream chunk, if any: a MiniMax `base_resp` /
/// `error` with a non-zero code, or any `error` object.
fn chunk_error_message(chunk: &Value) -> Option<String> {
    if let Some(mapped) = parse_minimax_error(chunk) {
        return Some(mapped);
    }
    let err = chunk.get("error").filter(|e| !e.is_null())?;
    Some(
        err.get("message")
            .and_then(|v| v.as_str())
            .or_else(|| err.as_str())
            .unwrap_or("Unknown API error")
            .to_string(),
    )
}

// ── Error Parsing ───────────────────────────────────────────────────────

fn parse_minimax_error(data: &Value) -> Option<String> {
    extract_minimax_error(data).map(|(_, message)| message)
}

/// Returns `(code, formatted message)` for a MiniMax error carried in
/// `base_resp` or `error` with a non-zero numeric code.
fn extract_minimax_error(data: &Value) -> Option<(u64, String)> {
    if let Some(base_resp) = data.get("base_resp").or_else(|| data.get("baseResp")) {
        if let Some(code) = read_u64_field(base_resp, &["status_code", "statusCode", "code"]) {
            if code != 0 {
                let msg = base_resp
                    .get("status_msg")
                    .or_else(|| base_resp.get("statusMessage"))
                    .or_else(|| base_resp.get("message"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown error");
                return Some((code, format_minimax_error(code, msg)));
            }
        }
    }

    if let Some(error) = data.get("error") {
        if let Some(code) = read_u64_field(error, &["code", "status_code", "statusCode"]) {
            if code != 0 {
                let msg = error
                    .get("message")
                    .or_else(|| error.get("msg"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown error");
                return Some((code, format_minimax_error(code, msg)));
            }
        }
    }

    None
}

fn format_minimax_error(code: u64, msg: &str) -> String {
    match minimax_error_solution(code) {
        Some(solution) => format!("MiniMax error {code}: {msg}. {solution}"),
        None => format!("MiniMax error {code}: {msg}"),
    }
}

/// Suggested fixes, per https://platform.minimax.io/docs/api-reference/errorcode.md
fn minimax_error_solution(code: u64) -> Option<&'static str> {
    match code {
        1000 | 1001 | 1002 | 1013 | 1024 | 1033 | 1039 | 2064 | 2066 => {
            Some("Please retry your request later.")
        }
        1004 | 2049 => Some("Check your API key and make sure it is correct and active."),
        1008 | 2053 => Some("Check your account balance."),
        1026 | 1027 => Some("Change your input content."),
        1041 => Some("Connection limit reached; contact MiniMax if the issue persists."),
        2013 => Some("Check the request parameters."),
        2022 | 2069 => Some("This model is not available; select a current MiniMax model."),
        2056 => Some("Usage limit exceeded; wait for the next 5-hour window."),
        2057 => Some("Wrong key type for this endpoint."),
        2061 | 2068 => {
            Some("Your plan does not support this model; select another MiniMax model or upgrade.")
        }
        2062 => Some("Plan rate limit reached; lower the request rate and retry."),
        2067 => Some("Usage limit reached; buy credits or enable automatic credit consumption."),
        _ => None,
    }
}

fn read_u64_field(data: &Value, keys: &[&str]) -> Option<u64> {
    for key in keys {
        if let Some(value) = data.get(*key) {
            if let Some(v) = value.as_u64() {
                return Some(v);
            }
            if let Some(s) = value.as_str() {
                if let Ok(v) = s.parse::<u64>() {
                    return Some(v);
                }
            }
        }
    }
    None
}

/// Validates a MiniMax API key via `GET /v1/models`.
///
/// Listing models consumes no tokens and does not depend on any model ID
/// staying available. Returns `Ok(true)` for a model list or HTTP 429 (only
/// authenticated keys are rate limited), `Ok(false)` for HTTP 401 or MiniMax auth
/// codes 1004 / 2049, and `Err` with a readable message otherwise.
pub async fn validate_minimax_key(api_key: &str) -> Result<bool> {
    let (status, body) = fetch_models(api_key, VALIDATE_KEY_TIMEOUT_SECS).await?;
    key_validity_from_models_response(status, &body)
}

fn key_validity_from_models_response(status: u16, body: &str) -> Result<bool> {
    match interpret_models_response(status, body) {
        ModelsResponse::Models(_) | ModelsResponse::RateLimited => Ok(true),
        ModelsResponse::InvalidKey => Ok(false),
        ModelsResponse::Failed(msg) => Err(anyhow!("{msg}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // ── Model catalog ──

    #[test]
    fn fallback_models_start_with_default() {
        assert_eq!(MINIMAX_FALLBACK_MODELS[0].0, MINIMAX_DEFAULT_MODEL);
        assert_eq!(MINIMAX_DEFAULT_MODEL, "MiniMax-M4");
        let ids: Vec<&str> = MINIMAX_FALLBACK_MODELS.iter().map(|(id, _)| *id).collect();
        assert_eq!(ids, vec!["MiniMax-M4", "MiniMax-M3.1-Flash", "MiniMax-M3"]);
        assert!(
            ids.iter().all(|id| !id.contains("M2") && !id.contains("highspeed")),
            "retired models must not be offered"
        );
    }

    #[test]
    fn display_names_for_known_and_unknown_ids() {
        assert_eq!(minimax_display_name("MiniMax-M4"), "MiniMax M4");
        assert_eq!(minimax_display_name("MiniMax-M3.1-Flash"), "MiniMax M3.1 Flash");
        assert_eq!(minimax_display_name("MiniMax-M3"), "MiniMax M3");
        assert_eq!(minimax_display_name("minimax-m4"), "MiniMax M4");
        assert_eq!(minimax_display_name("MiniMax-M5-Preview"), "MiniMax-M5-Preview");
        assert_eq!(minimax_display_name(""), "");
    }

    #[test]
    fn effort_levels_per_model() {
        let full = vec!["low", "medium", "high", "xhigh", "max"];
        // Our default is `high`, not MiniMax's own `max`.
        assert_eq!(minimax_effort_levels("MiniMax-M4"), (full.clone(), Some("high")));
        assert_eq!(minimax_effort_levels("MiniMax-M3.1-Flash"), (full, Some("high")));
        // M3 ignores reasoning_effort; unknown models are not assumed to support it.
        assert_eq!(minimax_effort_levels("MiniMax-M3"), (vec![], None));
        assert_eq!(minimax_effort_levels("MiniMax-M2.5"), (vec![], None));
        assert_eq!(minimax_effort_levels("something-else"), (vec![], None));
    }

    #[test]
    fn resolve_effort_maps_supported_values_and_falls_back_to_high() {
        assert_eq!(resolve_minimax_effort("MiniMax-M4", Some("max")), Some("max"));
        assert_eq!(resolve_minimax_effort("MiniMax-M4", Some(" XHigh ")), Some("xhigh"));
        assert_eq!(resolve_minimax_effort("MiniMax-M3.1-Flash", Some("low")), Some("low"));
        // No level chosen ("Default"): high, never MiniMax's own max.
        assert_eq!(resolve_minimax_effort("MiniMax-M4", None), Some("high"));
        assert_eq!(resolve_minimax_effort("MiniMax-M3.1-Flash", None), Some("high"));
        // Our vocabulary values with no MiniMax equivalent also fall back to high.
        assert_eq!(resolve_minimax_effort("MiniMax-M4", Some("minimal")), Some("high"));
        assert_eq!(resolve_minimax_effort("MiniMax-M4", Some("ultra")), Some("high"));
        assert_eq!(resolve_minimax_effort("MiniMax-M4", Some("none")), Some("high"));
        // Models that ignore the field get nothing.
        assert_eq!(resolve_minimax_effort("MiniMax-M3", Some("high")), None);
        assert_eq!(resolve_minimax_effort("MiniMax-M3", None), None);
        assert_eq!(resolve_minimax_effort("something-else", None), None);
    }

    // ── /v1/models parsing ──

    fn models_body() -> Value {
        json!({
            "object": "list",
            "data": [
                { "id": "MiniMax-M3", "object": "model", "created": 1780272000, "owned_by": "minimax" },
                { "id": "speech-2.8-hd", "object": "model", "created": 1799999999, "owned_by": "minimax" },
                { "id": "MiniMax-M4", "object": "model", "created": 1795848530, "owned_by": "minimax" },
                { "id": "MiniMax-Hailuo-2.3", "object": "model", "created": 1798000000, "owned_by": "minimax" },
                { "id": "MiniMax-M3.1-Flash", "object": "model", "created": 1789556118, "owned_by": "minimax" },
                { "id": "MiniMax-M-NoDate", "object": "model", "owned_by": "minimax" },
                { "id": "MiniMax-M4", "object": "model", "created": 1795848530, "owned_by": "minimax" },
                // Retired families, still listed by the API: must be skipped.
                { "id": "MiniMax-M2.7-highspeed", "object": "model", "created": 1799000000, "owned_by": "minimax" },
                { "id": "MiniMax-M2.5", "object": "model", "created": 1770000000, "owned_by": "minimax" },
                { "id": "MiniMax-M2", "object": "model", "created": 1760000000, "owned_by": "minimax" },
                { "id": "MiniMax-M1", "object": "model", "created": 1750000000, "owned_by": "minimax" },
                { "object": "model", "created": 1 }
            ]
        })
    }

    #[test]
    fn parse_models_list_filters_sorts_and_dedupes() {
        assert_eq!(
            parse_models_list(&models_body()),
            vec!["MiniMax-M4", "MiniMax-M3.1-Flash", "MiniMax-M3", "MiniMax-M-NoDate"]
        );
    }

    #[test]
    fn retired_minimax_families_are_recognized() {
        for id in ["MiniMax-M1", "MiniMax-M2", "MiniMax-M2.1", "MiniMax-M2.5-highspeed", "MiniMax-M2.7"] {
            assert!(is_retired_minimax_model(id), "{id}");
        }
        for id in ["MiniMax-M3", "MiniMax-M3.1-Flash", "MiniMax-M4", "MiniMax-M5-Preview", "MiniMax-M-NoDate", "MiniMax-M10"] {
            assert!(!is_retired_minimax_model(id), "{id}");
        }
        // Only retired models listed: the caller falls back to the known list.
        let body = json!({"data": [{ "id": "MiniMax-M2.5", "created": 1 }]});
        assert!(parse_models_list(&body).is_empty());
    }

    #[test]
    fn parse_models_list_handles_missing_data() {
        assert!(parse_models_list(&json!({})).is_empty());
        assert!(parse_models_list(&json!({"data": "nope"})).is_empty());
        assert!(parse_models_list(&json!({"data": []})).is_empty());
    }

    #[test]
    fn interpret_models_response_success() {
        let body = models_body().to_string();
        assert!(matches!(interpret_models_response(200, &body), ModelsResponse::Models(_)));
        // base_resp with status 0 is not an error
        let ok_with_base = json!({"data": [], "base_resp": {"status_code": 0, "status_msg": ""}});
        assert!(matches!(
            interpret_models_response(200, &ok_with_base.to_string()),
            ModelsResponse::Models(_)
        ));
    }

    #[test]
    fn interpret_models_response_invalid_key() {
        assert!(matches!(interpret_models_response(401, ""), ModelsResponse::InvalidKey));
        let in_200 = json!({"base_resp": {"status_code": 1004, "status_msg": "login fail"}});
        assert!(matches!(
            interpret_models_response(200, &in_200.to_string()),
            ModelsResponse::InvalidKey
        ));
        let invalid = json!({"base_resp": {"status_code": 2049, "status_msg": "invalid api key"}});
        assert!(matches!(
            interpret_models_response(401, &invalid.to_string()),
            ModelsResponse::InvalidKey
        ));
    }

    #[test]
    fn interpret_models_response_other_errors() {
        assert!(matches!(interpret_models_response(429, ""), ModelsResponse::RateLimited));
        match interpret_models_response(500, "oops") {
            ModelsResponse::Failed(msg) => assert!(msg.contains("HTTP 500"), "{msg}"),
            other => panic!("unexpected {other:?}"),
        }
        match interpret_models_response(200, "<html>") {
            ModelsResponse::Failed(msg) => assert!(msg.contains("without a model list"), "{msg}"),
            other => panic!("unexpected {other:?}"),
        }
        let balance = json!({"base_resp": {"status_code": 1008, "status_msg": "insufficient balance"}});
        match interpret_models_response(200, &balance.to_string()) {
            ModelsResponse::Failed(msg) => {
                assert!(msg.contains("MiniMax error 1008"), "{msg}");
                assert!(msg.contains("account balance"), "{msg}");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn key_validity_mapping() {
        assert!(key_validity_from_models_response(200, &models_body().to_string()).unwrap());
        assert!(key_validity_from_models_response(429, "").unwrap());
        assert!(!key_validity_from_models_response(401, "").unwrap());
        assert!(key_validity_from_models_response(503, "").is_err());
    }

    // ── Request body ──

    fn msgs() -> Vec<Value> {
        vec![json!({"role": "user", "content": "hi"})]
    }

    #[test]
    fn chat_body_without_effort() {
        let body = build_chat_body("MiniMax-M4", &msgs(), None, None, true, 131_072);
        assert_eq!(body["model"], "MiniMax-M4");
        assert_eq!(body["stream"], true);
        assert_eq!(body["stream_options"]["include_usage"], true);
        assert_eq!(body["max_completion_tokens"], 131_072);
        assert_eq!(body["reasoning_split"], true);
        // Never left out for M4: MiniMax would default to max.
        assert_eq!(body["reasoning_effort"], "high");
        assert!(body.get("temperature").is_none());
        assert!(body.get("max_tokens").is_none());
        assert!(body.get("tools").is_none());
        assert!(body.get("tool_choice").is_none());
    }

    #[test]
    fn chat_body_with_supported_effort_and_tools() {
        let tools = vec![json!({"type": "function", "function": {"name": "bash", "parameters": {}}})];
        let body = build_chat_body("MiniMax-M4", &msgs(), Some(&tools), Some("high"), true, 131_072);
        assert_eq!(body["reasoning_effort"], "high");
        assert_eq!(body["tools"].as_array().unwrap().len(), 1);
        assert_eq!(body["tool_choice"], "auto");
    }

    #[test]
    fn chat_body_handles_unsupported_effort() {
        let m3 = build_chat_body("MiniMax-M3", &msgs(), None, Some("high"), true, 131_072);
        assert!(m3.get("reasoning_effort").is_none());
        let ultra = build_chat_body("MiniMax-M4", &msgs(), None, Some("ultra"), true, 131_072);
        assert_eq!(ultra["reasoning_effort"], "high");
        let empty_tools: Vec<Value> = vec![];
        let no_tools = build_chat_body("MiniMax-M4", &msgs(), Some(&empty_tools), None, true, 1);
        assert!(no_tools.get("tools").is_none());
    }

    #[test]
    fn non_streaming_body_has_no_stream_options() {
        let body = build_chat_body("MiniMax-M3.1-Flash", &msgs(), None, Some("low"), false, 32_768);
        assert_eq!(body["stream"], false);
        assert!(body.get("stream_options").is_none());
        assert_eq!(body["reasoning_effort"], "low");
        assert_eq!(body["max_completion_tokens"], 32_768);
    }

    // ── Responses ──

    #[test]
    fn completion_content_extraction() {
        let ok = json!({"choices": [{"finish_reason": "stop", "message": {"content": "summary", "reasoning_content": "thinking"}}]});
        assert_eq!(extract_completion_content(&ok).unwrap(), "summary");

        let truncated = json!({"choices": [{"finish_reason": "length", "message": {"content": ""}}]});
        assert!(extract_completion_content(&truncated).is_err());

        let retired = json!({"base_resp": {"status_code": 2069, "status_msg": "model not available"}});
        let err = extract_completion_content(&retired).unwrap_err().to_string();
        assert!(err.contains("2069"), "{err}");
    }

    #[test]
    fn chunk_errors_are_detected() {
        assert!(chunk_error_message(&json!({"choices": [], "base_resp": {"status_code": 0}})).is_none());
        assert!(chunk_error_message(&json!({"choices": [{"delta": {"content": "x"}}]})).is_none());
        assert!(chunk_error_message(&json!({"error": null})).is_none());
        let coded = chunk_error_message(&json!({"base_resp": {"status_code": 2013, "status_msg": "invalid params"}}));
        assert!(coded.unwrap().contains("2013"));
        let plain = chunk_error_message(&json!({"error": {"message": "boom"}}));
        assert_eq!(plain.as_deref(), Some("boom"));
    }

    #[test]
    fn non_sse_bodies_surface_errors() {
        let pretty = "{\n  \"base_resp\": {\"status_code\": 2069, \"status_msg\": \"model retired\"}\n}\n";
        let msg = non_sse_error_message(pretty).unwrap();
        assert!(msg.contains("2069") && msg.contains("current MiniMax model"), "{msg}");
        assert!(non_sse_error_message("").is_none());
        assert!(non_sse_error_message("not json").is_none());
        assert!(is_sse_field_line("event: message"));
        assert!(!is_sse_field_line("{\"error\": 1}"));
    }

    #[test]
    fn truncate_for_error_limits_length() {
        assert_eq!(truncate_for_error("short"), "short");
        let long = "é".repeat(400);
        let out = truncate_for_error(&long);
        assert!(out.ends_with("..."));
        assert_eq!(out.chars().count(), 303);
    }
}
