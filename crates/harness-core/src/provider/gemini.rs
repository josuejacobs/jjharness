//! Native Google Gemini REST API streaming provider (`streamGenerateContent?alt=sse`).
//!
//! Speaks Gemini's native `v1beta` wire format directly instead of going through
//! the OpenAI compatibility layer so Gemini-specific semantics work cleanly:
//! - `systemInstruction` separation
//! - `functionDeclarations` via `parametersJsonSchema`
//! - `thought` parts streamed as `LlmEvent::ReasoningDelta`
//! - `thoughtSignature` and optional server `functionCall.id` round-tripped across turns
//! - Consecutive tool results grouped into a single `user` turn of `functionResponse` parts
//! - Deduplicated `usageMetadata` (including `cachedContentTokenCount` and `thoughtsTokenCount`)

use std::collections::HashMap;

use anyhow::{anyhow, bail, Context};
use async_trait::async_trait;
use eventsource_stream::Eventsource;
use futures::StreamExt;
use harness_protocol::TokenUsage;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, CONTENT_TYPE};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use tokio_util::sync::CancellationToken;

use crate::traits::LlmProvider;
use crate::types::{ChatMessage, ChatRequest, ChatRole, LlmEvent, LlmFinishReason, LlmStream};

pub const DEFAULT_GEMINI_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta";
pub const DEFAULT_GEMINI_MODEL: &str = "gemini-3.5-flash-lite";

const META_THOUGHT_SIGNATURE: &str = "thought_signature";
const META_SERVER_CALL_ID: &str = "server_call_id";

/// Configuration for [`GeminiProvider`].
#[derive(Debug, Clone)]
pub struct GeminiConfig {
    /// Gemini Developer API key (sent via the `x-goog-api-key` header).
    pub api_key: String,
    /// Base URL for the Gemini REST API (defaults to `https://generativelanguage.googleapis.com/v1beta`).
    pub base_url: String,
    /// Optional extra HTTP headers (e.g. proxy auth or tracing headers).
    pub extra_headers: Vec<(String, String)>,
    /// Optional explicit toggle for `generationConfig.thinkingConfig.includeThoughts`.
    /// Left `None` by default so non-thinking Gemini models don't reject the request,
    /// while thinking-enabled models still stream thoughts and `thoughtSignature`s.
    pub include_thoughts: Option<bool>,
}

impl GeminiConfig {
    pub fn new(api_key: impl Into<String>) -> Self {
        Self {
            api_key: api_key.into(),
            base_url: DEFAULT_GEMINI_BASE_URL.to_string(),
            extra_headers: Vec::new(),
            include_thoughts: None,
        }
    }
}

/// Native streaming client for the Google Gemini `streamGenerateContent` SSE API.
#[derive(Debug, Clone)]
pub struct GeminiProvider {
    config: GeminiConfig,
    http: reqwest::Client,
}

impl GeminiProvider {
    pub fn new(config: GeminiConfig) -> anyhow::Result<Self> {
        let api_key = config.api_key.trim();
        if api_key.is_empty() {
            bail!("Gemini provider requires a non-empty API key (set GEMINI_API_KEY or --api-key)");
        }

        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(
            HeaderName::from_static("x-goog-api-key"),
            HeaderValue::from_str(api_key).context("invalid Gemini API key header value")?,
        );

        for (k, v) in &config.extra_headers {
            let name = HeaderName::from_bytes(k.as_bytes())
                .with_context(|| format!("invalid header name '{k}'"))?;
            let value = HeaderValue::from_str(v)
                .with_context(|| format!("invalid header value for '{k}'"))?;
            headers.insert(name, value);
        }

        let http = reqwest::Client::builder()
            .default_headers(headers)
            .build()
            .context("failed to build reqwest HTTP client for Gemini")?;

        Ok(Self { config, http })
    }

    fn endpoint(&self, model: &str) -> String {
        let model_id = model.trim().strip_prefix("models/").unwrap_or(model.trim());
        format!(
            "{}/models/{model_id}:streamGenerateContent?alt=sse",
            self.config.base_url.trim_end_matches('/')
        )
    }

    fn build_payload(&self, req: &ChatRequest) -> Value {
        let mut system_texts: Vec<&str> = Vec::new();
        let mut contents: Vec<Value> = Vec::new();
        let mut server_call_ids: HashMap<String, String> = HashMap::new();
        let mut last_was_tool_batch = false;

        for msg in &req.messages {
            match msg.role {
                ChatRole::System => {
                    if !msg.content.trim().is_empty() {
                        system_texts.push(msg.content.as_str());
                    }
                }
                ChatRole::User => {
                    last_was_tool_batch = false;
                    contents.push(json!({
                        "role": "user",
                        "parts": [{ "text": msg.content }],
                    }));
                }
                ChatRole::Assistant => {
                    last_was_tool_batch = false;
                    let parts = serialize_assistant_parts(msg, &mut server_call_ids);
                    if !parts.is_empty() {
                        contents.push(json!({
                            "role": "model",
                            "parts": parts,
                        }));
                    }
                }
                ChatRole::Tool => {
                    let part = serialize_tool_response_part(msg, &server_call_ids);
                    if last_was_tool_batch {
                        if let Some(last) = contents.last_mut() {
                            if let Some(parts) = last.get_mut("parts").and_then(Value::as_array_mut)
                            {
                                parts.push(part);
                                continue;
                            }
                        }
                    }
                    contents.push(json!({
                        "role": "user",
                        "parts": [part],
                    }));
                    last_was_tool_batch = true;
                }
            }
        }

        let mut body = json!({ "contents": contents });

        if !system_texts.is_empty() {
            body["systemInstruction"] = json!({
                "parts": [{ "text": system_texts.join("\n\n") }]
            });
        }

        if !req.tools.is_empty() {
            let declarations: Vec<Value> = req
                .tools
                .iter()
                .map(|t| {
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "parametersJsonSchema": t.parameters,
                    })
                })
                .collect();
            body["tools"] = json!([{ "functionDeclarations": declarations }]);
        }

        let mut gen_cfg = Map::new();
        if let Some(max_tokens) = req.max_tokens {
            gen_cfg.insert("maxOutputTokens".to_string(), json!(max_tokens));
        }
        if let Some(temp) = req.temperature {
            gen_cfg.insert("temperature".to_string(), json!(temp));
        }
        if let Some(include_thoughts) = self.config.include_thoughts {
            gen_cfg.insert(
                "thinkingConfig".to_string(),
                json!({ "includeThoughts": include_thoughts }),
            );
        }
        if !gen_cfg.is_empty() {
            body["generationConfig"] = Value::Object(gen_cfg);
        }

        body
    }
}

fn serialize_assistant_parts(
    msg: &ChatMessage,
    server_call_ids: &mut HashMap<String, String>,
) -> Vec<Value> {
    let mut parts = Vec::new();
    if !msg.content.is_empty() {
        parts.push(json!({ "text": msg.content }));
    }

    for tc in &msg.tool_calls {
        let args = match serde_json::from_str::<Value>(&tc.arguments) {
            Ok(Value::Object(map)) => Value::Object(map),
            Ok(other) => json!({ "value": other }),
            Err(_) => json!({}),
        };

        let mut fc = Map::new();
        fc.insert("name".to_string(), json!(tc.name));
        fc.insert("args".to_string(), args);

        let mut thought_signature: Option<&str> = None;
        if let Some(meta) = tc.provider_metadata.as_ref() {
            if let Some(sig) = meta.get(META_THOUGHT_SIGNATURE).and_then(Value::as_str) {
                thought_signature = Some(sig);
            }
            if let Some(sid) = meta.get(META_SERVER_CALL_ID).and_then(Value::as_str) {
                fc.insert("id".to_string(), json!(sid));
                server_call_ids.insert(tc.id.clone(), sid.to_string());
            }
        }

        let mut part = Map::new();
        part.insert("functionCall".to_string(), Value::Object(fc));
        if let Some(sig) = thought_signature {
            part.insert("thoughtSignature".to_string(), json!(sig));
        }
        parts.push(Value::Object(part));
    }

    parts
}

fn serialize_tool_response_part(
    msg: &ChatMessage,
    server_call_ids: &HashMap<String, String>,
) -> Value {
    let name = msg.tool_name.as_deref().unwrap_or("tool");
    let mut fr = Map::new();
    fr.insert("name".to_string(), json!(name));
    fr.insert("response".to_string(), json!({ "result": msg.content }));

    if let Some(call_id) = msg.tool_call_id.as_deref() {
        if let Some(sid) = server_call_ids.get(call_id) {
            fr.insert("id".to_string(), json!(sid));
        }
    }

    json!({ "functionResponse": Value::Object(fr) })
}

// ---------------------------------------------------------------------------
// SSE Response Deserialization
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GeminiSseChunk {
    #[serde(default)]
    candidates: Vec<GeminiCandidate>,
    #[serde(default)]
    usage_metadata: Option<GeminiUsageMetadata>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GeminiCandidate {
    #[serde(default)]
    content: Option<GeminiContent>,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GeminiContent {
    #[serde(default)]
    parts: Vec<GeminiPart>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GeminiPart {
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    thought: Option<bool>,
    #[serde(default)]
    thought_signature: Option<String>,
    #[serde(default)]
    function_call: Option<GeminiFunctionCall>,
}

#[derive(Debug, Deserialize)]
struct GeminiFunctionCall {
    #[serde(default)]
    id: Option<String>,
    name: String,
    #[serde(default)]
    args: Option<Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GeminiUsageMetadata {
    #[serde(default)]
    prompt_token_count: u64,
    #[serde(default)]
    candidates_token_count: u64,
    #[serde(default)]
    thoughts_token_count: u64,
    #[serde(default)]
    cached_content_token_count: u64,
}

#[derive(Debug, Default)]
struct StreamParseState {
    next_tool_index: usize,
    saw_tool_call: bool,
    latest_usage: Option<TokenUsage>,
    finish_reason: Option<String>,
}

fn process_chunk(chunk: GeminiSseChunk, state: &mut StreamParseState) -> Vec<LlmEvent> {
    let mut events = Vec::new();

    if let Some(usage) = chunk.usage_metadata {
        state.latest_usage = Some(TokenUsage {
            input_tokens: usage.prompt_token_count,
            output_tokens: usage
                .candidates_token_count
                .saturating_add(usage.thoughts_token_count),
            cache_read_tokens: usage.cached_content_token_count,
        });
    }

    for candidate in chunk.candidates {
        if let Some(content) = candidate.content {
            for part in content.parts {
                if let Some(fc) = part.function_call {
                    let index = state.next_tool_index;
                    state.next_tool_index += 1;
                    state.saw_tool_call = true;

                    let args_str = fc
                        .args
                        .unwrap_or_else(|| Value::Object(Map::new()))
                        .to_string();

                    let mut meta = Map::new();
                    if let Some(sig) = part.thought_signature {
                        meta.insert(META_THOUGHT_SIGNATURE.to_string(), json!(sig));
                    }
                    if let Some(ref sid) = fc.id {
                        meta.insert(META_SERVER_CALL_ID.to_string(), json!(sid));
                    }
                    let provider_metadata = if meta.is_empty() {
                        None
                    } else {
                        Some(Value::Object(meta))
                    };

                    events.push(LlmEvent::ToolCallDelta {
                        index,
                        id: fc.id,
                        name: Some(fc.name),
                        arguments_delta: args_str,
                        provider_metadata,
                    });
                } else if let Some(text) = part.text {
                    if !text.is_empty() {
                        if part.thought == Some(true) {
                            events.push(LlmEvent::ReasoningDelta(text));
                        } else {
                            events.push(LlmEvent::TextDelta(text));
                        }
                    }
                }
            }
        }

        if let Some(reason) = candidate.finish_reason {
            state.finish_reason = Some(reason);
        }
    }

    events
}

fn finalize_stream(state: StreamParseState) -> Vec<LlmEvent> {
    let mut events = Vec::new();
    if let Some(usage) = state.latest_usage {
        events.push(LlmEvent::Usage(usage));
    }

    let reason = if state.saw_tool_call {
        LlmFinishReason::ToolCalls
    } else {
        match state.finish_reason.as_deref() {
            Some("STOP") | None => LlmFinishReason::Stop,
            Some("MAX_TOKENS") => LlmFinishReason::Length,
            Some(_) => LlmFinishReason::Other,
        }
    };
    events.push(LlmEvent::Done(reason));
    events
}

#[async_trait]
impl LlmProvider for GeminiProvider {
    async fn stream(
        &self,
        req: ChatRequest,
        cancel: CancellationToken,
    ) -> anyhow::Result<LlmStream> {
        let url = self.endpoint(&req.model);
        let payload = self.build_payload(&req);
        let send_fut = self.http.post(url).json(&payload).send();

        let response = tokio::select! {
            _ = cancel.cancelled() => return Err(anyhow!("request cancelled")),
            res = send_fut => res.context("failed to send Gemini HTTP request")?,
        };

        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(anyhow!("Gemini provider returned HTTP {status}: {body}"));
        }

        let sse_stream = response.bytes_stream().eventsource();
        let (tx, rx) = tokio::sync::mpsc::channel::<anyhow::Result<LlmEvent>>(64);

        tokio::spawn(async move {
            let mut stream = sse_stream;
            let mut state = StreamParseState::default();

            loop {
                let next_item = tokio::select! {
                    _ = cancel.cancelled() => return,
                    item = stream.next() => item,
                };

                let Some(event_res) = next_item else {
                    break;
                };

                let event = match event_res {
                    Ok(ev) => ev,
                    Err(e) => {
                        let _ = tx.send(Err(anyhow!("Gemini SSE stream error: {e}"))).await;
                        return;
                    }
                };

                let data = event.data.trim();
                if data.is_empty() || data == "[DONE]" {
                    continue;
                }

                let chunk: GeminiSseChunk = match serde_json::from_str(data) {
                    Ok(c) => c,
                    Err(e) => {
                        tracing::debug!(error = %e, raw = data, "skipping unparseable Gemini SSE chunk");
                        continue;
                    }
                };

                for llm_ev in process_chunk(chunk, &mut state) {
                    if tx.send(Ok(llm_ev)).await.is_err() {
                        return;
                    }
                }
            }

            if !cancel.is_cancelled() {
                for llm_ev in finalize_stream(state) {
                    if tx.send(Ok(llm_ev)).await.is_err() {
                        return;
                    }
                }
            }
        });

        let out_stream = futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        });
        Ok(Box::pin(out_stream))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ToolCall, ToolDefinition};

    fn test_provider() -> GeminiProvider {
        GeminiProvider::new(GeminiConfig::new("test-key")).unwrap()
    }

    #[test]
    fn endpoint_normalizes_model_prefix() {
        let p = test_provider();
        assert_eq!(
            p.endpoint("gemini-2.5-flash"),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse"
        );
        assert_eq!(
            p.endpoint("models/gemini-3.5-flash-lite"),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-3.5-flash-lite:streamGenerateContent?alt=sse"
        );
    }

    #[test]
    fn rejects_empty_api_key() {
        assert!(GeminiProvider::new(GeminiConfig::new("   ")).is_err());
    }

    #[test]
    fn builds_payload_with_thought_signature_and_grouped_tool_responses() {
        let p = test_provider();
        let req = ChatRequest {
            model: "gemini-3.5-flash-lite".into(),
            messages: vec![
                ChatMessage::system("Be concise."),
                ChatMessage::user("Inspect Cargo.toml and README.md"),
                ChatMessage::assistant(
                    "",
                    None,
                    vec![
                        ToolCall {
                            id: "call-1".into(),
                            name: "read_file".into(),
                            arguments: json!({"path": "Cargo.toml"}).to_string(),
                            provider_metadata: Some(json!({
                                "thought_signature": "SIG_ABC_123",
                                "server_call_id": "srv-1"
                            })),
                        },
                        ToolCall {
                            id: "call-2".into(),
                            name: "read_file".into(),
                            arguments: json!({"path": "README.md"}).to_string(),
                            provider_metadata: None,
                        },
                    ],
                ),
                ChatMessage::tool_result("call-1", "read_file", "[workspace]"),
                ChatMessage::tool_result("call-2", "read_file", "# README"),
            ],
            tools: vec![ToolDefinition {
                name: "read_file".into(),
                description: "Read a file".into(),
                parameters: json!({
                    "type": "object",
                    "properties": { "path": { "type": "string" } },
                    "required": ["path"],
                    "additionalProperties": false
                }),
            }],
            max_tokens: Some(1024),
            temperature: Some(0.2),
        };

        let payload = p.build_payload(&req);

        assert_eq!(payload["systemInstruction"]["parts"][0]["text"], "Be concise.");
        assert_eq!(
            payload["tools"][0]["functionDeclarations"][0]["parametersJsonSchema"]["additionalProperties"],
            false
        );
        assert_eq!(payload["generationConfig"]["maxOutputTokens"], 1024);

        let contents = payload["contents"].as_array().unwrap();
        assert_eq!(contents.len(), 3); // user, model, single grouped user(tool responses)

        let model_parts = contents[1]["parts"].as_array().unwrap();
        assert_eq!(model_parts.len(), 2);
        assert_eq!(model_parts[0]["thoughtSignature"], "SIG_ABC_123");
        assert_eq!(model_parts[0]["functionCall"]["id"], "srv-1");
        assert_eq!(model_parts[0]["functionCall"]["name"], "read_file");
        assert!(model_parts[1].get("thoughtSignature").is_none());
        assert!(model_parts[1]["functionCall"].get("id").is_none());

        let tool_parts = contents[2]["parts"].as_array().unwrap();
        assert_eq!(contents[2]["role"], "user");
        assert_eq!(tool_parts.len(), 2);
        assert_eq!(tool_parts[0]["functionResponse"]["id"], "srv-1");
        assert_eq!(tool_parts[0]["functionResponse"]["name"], "read_file");
        assert_eq!(
            tool_parts[0]["functionResponse"]["response"]["result"],
            "[workspace]"
        );
        assert!(tool_parts[1]["functionResponse"].get("id").is_none());
        assert_eq!(
            tool_parts[1]["functionResponse"]["response"]["result"],
            "# README"
        );
    }

    #[test]
    fn parses_thoughts_function_calls_signatures_and_deduplicates_usage() {
        let chunk1: GeminiSseChunk = serde_json::from_value(json!({
            "candidates": [{
                "content": {
                    "role": "model",
                    "parts": [
                        { "text": "Let me inspect Cargo.toml.", "thought": true }
                    ]
                }
            }],
            "usageMetadata": {
                "promptTokenCount": 50,
                "candidatesTokenCount": 0,
                "thoughtsTokenCount": 12
            }
        }))
        .unwrap();

        let chunk2: GeminiSseChunk = serde_json::from_value(json!({
            "candidates": [{
                "content": {
                    "role": "model",
                    "parts": [
                        {
                            "functionCall": {
                                "id": "fc-99",
                                "name": "read_file",
                                "args": { "path": "Cargo.toml" }
                            },
                            "thoughtSignature": "OPAQUE_SIG_XYZ"
                        }
                    ]
                },
                "finishReason": "STOP"
            }],
            "usageMetadata": {
                "promptTokenCount": 50,
                "candidatesTokenCount": 18,
                "thoughtsTokenCount": 12,
                "cachedContentTokenCount": 20
            }
        }))
        .unwrap();

        let mut state = StreamParseState::default();
        let mut all = process_chunk(chunk1, &mut state);
        all.extend(process_chunk(chunk2, &mut state));
        all.extend(finalize_stream(state));

        assert_eq!(
            all,
            vec![
                LlmEvent::ReasoningDelta("Let me inspect Cargo.toml.".into()),
                LlmEvent::ToolCallDelta {
                    index: 0,
                    id: Some("fc-99".into()),
                    name: Some("read_file".into()),
                    arguments_delta: json!({"path": "Cargo.toml"}).to_string(),
                    provider_metadata: Some(json!({
                        "thought_signature": "OPAQUE_SIG_XYZ",
                        "server_call_id": "fc-99"
                    })),
                },
                LlmEvent::Usage(TokenUsage {
                    input_tokens: 50,
                    output_tokens: 30,
                    cache_read_tokens: 20,
                }),
                LlmEvent::Done(LlmFinishReason::ToolCalls),
            ]
        );
    }
}
