//! Native Anthropic Messages API provider (`x-api-key`, `anthropic-version`, named SSE events).

use std::ops::ControlFlow;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::error::AiError;
use crate::provider::{
    check_http_status, concat_system_messages, has_header_ci, read_body_to_string, resolve_model,
    AiProvider,
};
use crate::sse::SseReader;
use crate::transport::{HttpMethod, HttpRequest, HttpTransport};
use crate::types::{
    ChatRequest, ChatResponse, ModelInfo, ProviderConfig, ProviderKind, Role, StreamEvent,
    TokenUsage,
};

const DEFAULT_ANTHROPIC_VERSION: &str = "2023-06-01";
const DEFAULT_ANTHROPIC_MAX_TOKENS: u32 = 4096;

/// Native Anthropic Claude API provider.
pub struct AnthropicProvider {
    config: ProviderConfig,
    v1_base: String,
    transport: Arc<dyn HttpTransport>,
}

impl AnthropicProvider {
    pub fn new(config: ProviderConfig, transport: Arc<dyn HttpTransport>) -> Self {
        let base = config
            .base_url
            .as_deref()
            .unwrap_or("https://api.anthropic.com")
            .trim_end_matches('/');
        let v1_base = if base.ends_with("/v1") {
            base.to_string()
        } else {
            format!("{base}/v1")
        };
        Self {
            config,
            v1_base,
            transport,
        }
    }

    fn build_headers(&self, is_post: bool, is_stream: bool) -> Vec<(String, String)> {
        let mut headers = Vec::with_capacity(self.config.extra_headers.len() + 4);
        if let Some(ref key) = self.config.api_key {
            headers.push(("x-api-key".into(), key.clone()));
        }
        if !has_header_ci(&self.config.extra_headers, "anthropic-version") {
            headers.push((
                "anthropic-version".into(),
                DEFAULT_ANTHROPIC_VERSION.into(),
            ));
        }
        if is_post {
            headers.push(("Content-Type".into(), "application/json".into()));
        }
        if is_stream {
            headers.push(("Accept".into(), "text/event-stream".into()));
        }
        headers.extend(self.config.extra_headers.iter().cloned());
        headers
    }

    fn serialize_messages_body(
        &self,
        request: &ChatRequest,
        model: &str,
        stream: bool,
    ) -> Result<Vec<u8>, AiError> {
        let system = concat_system_messages(&request.messages);
        let messages = request
            .messages
            .iter()
            .filter(|m| m.role != Role::System)
            .map(|m| AnthropicWireMessage {
                role: match m.role {
                    Role::User => "user",
                    Role::Assistant => "assistant",
                    Role::System => unreachable!(),
                },
                content: &m.content,
            })
            .collect();

        let payload = AnthropicMessagesRequest {
            model,
            max_tokens: request.max_tokens.unwrap_or(DEFAULT_ANTHROPIC_MAX_TOKENS),
            system,
            messages,
            temperature: request.temperature,
            top_p: request.top_p,
            stop_sequences: if request.stop.is_empty() {
                None
            } else {
                Some(&request.stop)
            },
            stream: if stream { Some(true) } else { None },
        };

        serde_json::to_vec(&payload)
            .map_err(|e| AiError::Parse(format!("failed to serialize Anthropic request: {e}")))
    }
}

impl AiProvider for AnthropicProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Anthropic
    }

    fn list_models(&self) -> Result<Vec<ModelInfo>, AiError> {
        let req = HttpRequest {
            method: HttpMethod::Get,
            url: format!("{}/models", self.v1_base),
            headers: self.build_headers(false, false),
            body: None,
            timeout_ms: self.config.timeout_ms,
        };
        let resp = check_http_status(self.transport.send(req)?)?;
        let text = read_body_to_string(resp.body)?;
        let parsed: AnthropicModelsResponse = serde_json::from_str(&text)
            .map_err(|e| AiError::Parse(format!("failed to parse Anthropic /models: {e}")))?;

        Ok(parsed
            .data
            .into_iter()
            .map(|m| ModelInfo {
                id: m.id,
                display_name: m.display_name,
                provider: ProviderKind::Anthropic,
                context_window: None,
            })
            .collect())
    }

    fn complete(&self, request: &ChatRequest) -> Result<ChatResponse, AiError> {
        let model = resolve_model(request, self.config.default_model.as_deref())?;
        let body = self.serialize_messages_body(request, model, false)?;

        let req = HttpRequest {
            method: HttpMethod::Post,
            url: format!("{}/messages", self.v1_base),
            headers: self.build_headers(true, false),
            body: Some(body),
            timeout_ms: self.config.timeout_ms,
        };
        let resp = check_http_status(self.transport.send(req)?)?;
        let text = read_body_to_string(resp.body)?;
        let parsed: AnthropicMessageResponse = serde_json::from_str(&text)
            .map_err(|e| AiError::Parse(format!("failed to parse Anthropic response: {e}")))?;

        let mut content = String::new();
        for block in parsed.content {
            if block.kind == "text" {
                if let Some(t) = block.text {
                    content.push_str(&t);
                }
            }
        }

        let usage = parsed.usage.map(|u| TokenUsage {
            prompt_tokens: u.input_tokens,
            completion_tokens: u.output_tokens,
            total_tokens: u.input_tokens.saturating_add(u.output_tokens),
        });

        Ok(ChatResponse {
            model: parsed.model.unwrap_or_else(|| model.to_string()),
            content,
            finish_reason: parsed.stop_reason,
            usage,
        })
    }

    fn stream(
        &self,
        request: &ChatRequest,
        on_event: &mut dyn FnMut(StreamEvent) -> ControlFlow<()>,
    ) -> Result<ChatResponse, AiError> {
        let model = resolve_model(request, self.config.default_model.as_deref())?;
        let body = self.serialize_messages_body(request, model, true)?;

        let req = HttpRequest {
            method: HttpMethod::Post,
            url: format!("{}/messages", self.v1_base),
            headers: self.build_headers(true, true),
            body: Some(body),
            timeout_ms: self.config.timeout_ms,
        };
        let resp = check_http_status(self.transport.send(req)?)?;
        let mut sse = SseReader::new(resp.body);

        let mut resolved_model = model.to_string();
        let mut content = String::new();
        let mut finish_reason: Option<String> = None;
        let mut prompt_tokens: u32 = 0;
        let mut usage: Option<TokenUsage> = None;
        let mut done_emitted = false;
        let mut cancelled = false;

        while let Some(event) = sse.next_event()? {
            let data = event.data.trim();
            if data.is_empty() {
                continue;
            }
            let value: serde_json::Value = serde_json::from_str(data)
                .map_err(|e| AiError::Parse(format!("failed to parse Anthropic SSE JSON: {e}")))?;

            let event_type = event
                .event
                .as_deref()
                .or_else(|| value.get("type").and_then(|t| t.as_str()))
                .unwrap_or("");

            match event_type {
                "message_start" => {
                    if let Some(msg) = value.get("message") {
                        if let Some(m) = msg.get("model").and_then(|v| v.as_str()) {
                            if !m.is_empty() {
                                resolved_model = m.to_string();
                            }
                        }
                        if let Some(input) = msg
                            .get("usage")
                            .and_then(|u| u.get("input_tokens"))
                            .and_then(|v| v.as_u64())
                        {
                            prompt_tokens = input as u32;
                        }
                    }
                }
                "content_block_delta" => {
                    if let Some(delta) = value.get("delta") {
                        let is_text = delta
                            .get("type")
                            .and_then(|t| t.as_str())
                            .is_none_or(|t| t == "text_delta");
                        if is_text {
                            if let Some(text) = delta.get("text").and_then(|t| t.as_str()) {
                                if !text.is_empty() {
                                    content.push_str(text);
                                    if on_event(StreamEvent::TextDelta(text.to_string())).is_break()
                                    {
                                        cancelled = true;
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
                "message_delta" => {
                    if let Some(reason) = value
                        .get("delta")
                        .and_then(|d| d.get("stop_reason"))
                        .and_then(|r| r.as_str())
                    {
                        finish_reason = Some(reason.to_string());
                    }
                    if let Some(output) = value
                        .get("usage")
                        .and_then(|u| u.get("output_tokens"))
                        .and_then(|v| v.as_u64())
                    {
                        let completion_tokens = output as u32;
                        let tu = TokenUsage {
                            prompt_tokens,
                            completion_tokens,
                            total_tokens: prompt_tokens.saturating_add(completion_tokens),
                        };
                        usage = Some(tu);
                        if on_event(StreamEvent::Usage(tu)).is_break() {
                            cancelled = true;
                            break;
                        }
                    }
                }
                "message_stop" => {
                    let _ = on_event(StreamEvent::Done {
                        finish_reason: finish_reason.clone(),
                    });
                    done_emitted = true;
                    break;
                }
                "error" => {
                    let msg = value
                        .get("error")
                        .and_then(|e| e.get("message"))
                        .and_then(|m| m.as_str())
                        .unwrap_or("Anthropic stream error");
                    return Err(AiError::Stream(msg.to_string()));
                }
                // `ping`, `content_block_start`, `content_block_stop`, or future benign events.
                _ => {}
            }
        }

        drop(sse);

        if !done_emitted && !cancelled {
            let _ = on_event(StreamEvent::Done {
                finish_reason: finish_reason.clone(),
            });
        }

        Ok(ChatResponse {
            model: resolved_model,
            content,
            finish_reason,
            usage,
        })
    }
}

#[derive(Serialize)]
struct AnthropicWireMessage<'a> {
    role: &'static str,
    content: &'a str,
}

#[derive(Serialize)]
struct AnthropicMessagesRequest<'a> {
    model: &'a str,
    max_tokens: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    system: Option<String>,
    messages: Vec<AnthropicWireMessage<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_p: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stop_sequences: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream: Option<bool>,
}

#[derive(Deserialize)]
struct AnthropicModelsResponse {
    data: Vec<AnthropicModelEntry>,
}

#[derive(Deserialize)]
struct AnthropicModelEntry {
    id: String,
    #[serde(default)]
    display_name: Option<String>,
}

#[derive(Deserialize)]
struct AnthropicMessageResponse {
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    content: Vec<AnthropicContentBlock>,
    #[serde(default)]
    stop_reason: Option<String>,
    #[serde(default)]
    usage: Option<AnthropicUsage>,
}

#[derive(Deserialize)]
struct AnthropicContentBlock {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    text: Option<String>,
}

#[derive(Deserialize)]
struct AnthropicUsage {
    #[serde(default)]
    input_tokens: u32,
    #[serde(default)]
    output_tokens: u32,
}
