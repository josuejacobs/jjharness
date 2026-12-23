//! OpenAI-compatible streaming Chat Completions provider (works with OpenRouter,
//! OpenAI, Ollama, vLLM, and any `/chat/completions` SSE endpoint).

use anyhow::{anyhow, Context};
use async_trait::async_trait;
use eventsource_stream::Eventsource;
use futures::StreamExt;
use harness_protocol::TokenUsage;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, AUTHORIZATION, CONTENT_TYPE};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::traits::LlmProvider;
use crate::types::{ChatMessage, ChatRequest, ChatRole, LlmEvent, LlmFinishReason, LlmStream};

/// Configuration for [`OpenAiCompatProvider`].
#[derive(Debug, Clone)]
pub struct OpenAiCompatConfig {
    /// API base URL, e.g. `https://openrouter.ai/api/v1` or `https://api.openai.com/v1`.
    pub base_url: String,
    /// Optional Bearer API key (may be empty for local Ollama/vLLM servers).
    pub api_key: Option<String>,
    /// Optional extra HTTP headers (e.g. `HTTP-Referer`, `X-Title` for OpenRouter).
    pub extra_headers: Vec<(String, String)>,
}

impl OpenAiCompatConfig {
    pub fn openrouter(api_key: impl Into<String>) -> Self {
        Self {
            base_url: "https://openrouter.ai/api/v1".to_string(),
            api_key: Some(api_key.into()),
            extra_headers: vec![("X-Title".to_string(), "jj-harness".to_string())],
        }
    }

    pub fn openai(api_key: impl Into<String>) -> Self {
        Self {
            base_url: "https://api.openai.com/v1".to_string(),
            api_key: Some(api_key.into()),
            extra_headers: Vec::new(),
        }
    }
}

/// Streaming client for OpenAI-compatible `/chat/completions` endpoints.
#[derive(Debug, Clone)]
pub struct OpenAiCompatProvider {
    config: OpenAiCompatConfig,
    http: reqwest::Client,
}

impl OpenAiCompatProvider {
    pub fn new(config: OpenAiCompatConfig) -> anyhow::Result<Self> {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        if let Some(ref key) = config.api_key {
            if !key.trim().is_empty() {
                let value = HeaderValue::from_str(&format!("Bearer {}", key.trim()))
                    .context("invalid API key header value")?;
                headers.insert(AUTHORIZATION, value);
            }
        }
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
            .context("failed to build reqwest HTTP client")?;

        Ok(Self { config, http })
    }

    fn endpoint(&self) -> String {
        format!(
            "{}/chat/completions",
            self.config.base_url.trim_end_matches('/')
        )
    }

    fn build_payload(&self, req: &ChatRequest) -> Value {
        let messages: Vec<Value> = req.messages.iter().map(serialize_message).collect();
        let mut body = json!({
            "model": req.model,
            "messages": messages,
            "stream": true,
            "stream_options": { "include_usage": true },
        });

        if !req.tools.is_empty() {
            let tools: Vec<Value> = req
                .tools
                .iter()
                .map(|t| {
                    json!({
                        "type": "function",
                        "function": {
                            "name": t.name,
                            "description": t.description,
                            "parameters": t.parameters,
                        }
                    })
                })
                .collect();
            body["tools"] = Value::Array(tools);
        }
        if let Some(max_tokens) = req.max_tokens {
            body["max_tokens"] = json!(max_tokens);
        }
        if let Some(temp) = req.temperature {
            body["temperature"] = json!(temp);
        }
        body
    }
}

fn serialize_message(msg: &ChatMessage) -> Value {
    match msg.role {
        ChatRole::System => json!({ "role": "system", "content": msg.content }),
        ChatRole::User => json!({ "role": "user", "content": msg.content }),
        ChatRole::Assistant => {
            let mut obj = json!({
                "role": "assistant",
                "content": if msg.content.is_empty() && !msg.tool_calls.is_empty() {
                    Value::Null
                } else {
                    Value::String(msg.content.clone())
                }
            });
            if !msg.tool_calls.is_empty() {
                let calls: Vec<Value> = msg
                    .tool_calls
                    .iter()
                    .map(|tc| {
                        let mut call = json!({
                            "id": tc.id,
                            "type": "function",
                            "function": {
                                "name": tc.name,
                                "arguments": tc.arguments,
                            }
                        });
                        if let Some(extra) = tc
                            .provider_metadata
                            .as_ref()
                            .and_then(|m| m.get("extra_content"))
                        {
                            call["extra_content"] = extra.clone();
                        }
                        call
                    })
                    .collect();
                obj["tool_calls"] = Value::Array(calls);
            }
            obj
        }
        ChatRole::Tool => json!({
            "role": "tool",
            "tool_call_id": msg.tool_call_id.clone().unwrap_or_default(),
            "content": msg.content,
        }),
    }
}

#[derive(Debug, Deserialize)]
struct SseChunk {
    #[serde(default)]
    choices: Vec<SseChoice>,
    #[serde(default)]
    usage: Option<SseUsage>,
}

#[derive(Debug, Deserialize)]
struct SseChoice {
    #[serde(default)]
    delta: SseDelta,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct SseDelta {
    #[serde(default)]
    content: Option<String>,
    /// OpenRouter / DeepSeek / reasoning-capable providers often emit `reasoning` or `reasoning_content`.
    #[serde(default)]
    reasoning: Option<String>,
    #[serde(default)]
    reasoning_content: Option<String>,
    #[serde(default)]
    tool_calls: Vec<SseToolCallDelta>,
}

#[derive(Debug, Deserialize)]
struct SseToolCallDelta {
    #[serde(default)]
    index: usize,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    function: Option<SseFunctionDelta>,
    #[serde(default)]
    extra_content: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct SseFunctionDelta {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SseUsage {
    #[serde(default)]
    prompt_tokens: u64,
    #[serde(default)]
    completion_tokens: u64,
    #[serde(default)]
    prompt_tokens_details: Option<SsePromptDetails>,
}

#[derive(Debug, Deserialize)]
struct SsePromptDetails {
    #[serde(default)]
    cached_tokens: u64,
}

#[async_trait]
impl LlmProvider for OpenAiCompatProvider {
    async fn stream(
        &self,
        req: ChatRequest,
        cancel: CancellationToken,
    ) -> anyhow::Result<LlmStream> {
        let payload = self.build_payload(&req);
        let send_fut = self.http.post(self.endpoint()).json(&payload).send();

        let response = tokio::select! {
            _ = cancel.cancelled() => return Err(anyhow!("request cancelled")),
            res = send_fut => res.context("failed to send LLM HTTP request")?,
        };

        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(anyhow!("LLM provider returned HTTP {status}: {body}"));
        }

        let sse_stream = response.bytes_stream().eventsource();

        let (tx, rx) = tokio::sync::mpsc::channel::<anyhow::Result<LlmEvent>>(64);

        tokio::spawn(async move {
            let mut stream = sse_stream;
            let mut emitted_done = false;

            loop {
                let next_item = tokio::select! {
                    _ = cancel.cancelled() => break,
                    item = stream.next() => item,
                };

                let Some(event_res) = next_item else {
                    break;
                };

                let event = match event_res {
                    Ok(ev) => ev,
                    Err(e) => {
                        let _ = tx.send(Err(anyhow!("SSE stream error: {e}"))).await;
                        return;
                    }
                };

                let data = event.data.trim();
                if data.is_empty() {
                    continue;
                }
                if data == "[DONE]" {
                    if !emitted_done {
                        let _ = tx.send(Ok(LlmEvent::Done(LlmFinishReason::Stop))).await;
                    }
                    return;
                }

                let chunk: SseChunk = match serde_json::from_str(data) {
                    Ok(c) => c,
                    Err(e) => {
                        tracing::debug!(error = %e, raw = data, "skipping unparseable SSE chunk");
                        continue;
                    }
                };

                if let Some(usage) = chunk.usage {
                    let _ = tx
                        .send(Ok(LlmEvent::Usage(TokenUsage {
                            input_tokens: usage.prompt_tokens,
                            output_tokens: usage.completion_tokens,
                            cache_read_tokens: usage
                                .prompt_tokens_details
                                .map(|d| d.cached_tokens)
                                .unwrap_or(0),
                        })))
                        .await;
                }

                for choice in chunk.choices {
                    if let Some(reasoning) = choice.delta.reasoning.or(choice.delta.reasoning_content)
                    {
                        if !reasoning.is_empty()
                            && tx.send(Ok(LlmEvent::ReasoningDelta(reasoning))).await.is_err()
                        {
                            return;
                        }
                    }

                    if let Some(text) = choice.delta.content {
                        if !text.is_empty() && tx.send(Ok(LlmEvent::TextDelta(text))).await.is_err()
                        {
                            return;
                        }
                    }

                    for tc in choice.delta.tool_calls {
                        let (name, args_delta) = match tc.function {
                            Some(f) => (f.name, f.arguments.unwrap_or_default()),
                            None => (None, String::new()),
                        };
                        let provider_metadata = tc
                            .extra_content
                            .map(|extra| json!({ "extra_content": extra }));
                        if tx
                            .send(Ok(LlmEvent::ToolCallDelta {
                                index: tc.index,
                                id: tc.id,
                                name,
                                arguments_delta: args_delta,
                                provider_metadata,
                            }))
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }

                    if let Some(reason) = choice.finish_reason {
                        let mapped = match reason.as_str() {
                            "stop" => LlmFinishReason::Stop,
                            "tool_calls" => LlmFinishReason::ToolCalls,
                            "length" => LlmFinishReason::Length,
                            _ => LlmFinishReason::Other,
                        };
                        emitted_done = true;
                        let _ = tx.send(Ok(LlmEvent::Done(mapped))).await;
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
