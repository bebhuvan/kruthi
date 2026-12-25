//! OpenAI, OpenRouter, and Ollama / OpenAI-compatible provider implementation.

use std::ops::ControlFlow;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::error::AiError;
use crate::provider::{
    check_http_status, extract_origin, read_body_to_string, resolve_model, AiProvider,
};
use crate::sse::SseReader;
use crate::transport::{HttpMethod, HttpRequest, HttpTransport};
use crate::types::{
    ChatRequest, ChatResponse, ModelInfo, ProviderConfig, ProviderKind, Role, StreamEvent,
    TokenUsage,
};

/// Provider supporting OpenAI, OpenRouter, and OpenAI-compatible local/custom endpoints
/// (including Ollama with automatic `/api/tags` model discovery fallback).
pub struct OpenAiCompatProvider {
    config: ProviderConfig,
    base_url: String,
    transport: Arc<dyn HttpTransport>,
}

impl OpenAiCompatProvider {
    pub fn new(config: ProviderConfig, transport: Arc<dyn HttpTransport>) -> Self {
        let base_url = config
            .base_url
            .clone()
            .unwrap_or_else(|| crate::provider::default_base_url(config.kind).to_string());
        Self {
            config,
            base_url,
            transport,
        }
    }

    fn build_headers(&self, is_post: bool, is_stream: bool) -> Vec<(String, String)> {
        let mut headers = Vec::with_capacity(self.config.extra_headers.len() + 3);
        if let Some(ref key) = self.config.api_key {
            if !key.trim().is_empty() {
                headers.push(("Authorization".into(), format!("Bearer {}", key.trim())));
            }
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

    fn list_openai_models(&self) -> Result<Vec<ModelInfo>, AiError> {
        let req = HttpRequest {
            method: HttpMethod::Get,
            url: format!("{}/models", self.base_url),
            headers: self.build_headers(false, false),
            body: None,
            timeout_ms: self.config.timeout_ms,
        };
        let resp = check_http_status(self.transport.send(req)?)?;
        let text = read_body_to_string(resp.body)?;
        let parsed: OpenAiModelsResponse = serde_json::from_str(&text)
            .map_err(|e| AiError::Parse(format!("failed to parse /models response: {e}")))?;

        Ok(parsed
            .data
            .into_iter()
            .map(|m| ModelInfo {
                id: m.id,
                display_name: m.name,
                provider: self.config.kind,
                context_window: m.context_length,
            })
            .collect())
    }

    fn list_ollama_tags(&self) -> Result<Vec<ModelInfo>, AiError> {
        let origin = extract_origin(&self.base_url)?;
        let req = HttpRequest {
            method: HttpMethod::Get,
            url: format!("{origin}/api/tags"),
            headers: self.build_headers(false, false),
            body: None,
            timeout_ms: self.config.timeout_ms,
        };
        let resp = check_http_status(self.transport.send(req)?)?;
        let text = read_body_to_string(resp.body)?;
        let parsed: OllamaTagsResponse = serde_json::from_str(&text)
            .map_err(|e| AiError::Parse(format!("failed to parse Ollama /api/tags response: {e}")))?;

        Ok(parsed
            .models
            .into_iter()
            .filter_map(|m| {
                let id = m.name.clone().or(m.model)?;
                Some(ModelInfo {
                    id: id.clone(),
                    display_name: m.name.or(Some(id)),
                    provider: self.config.kind,
                    context_window: None,
                })
            })
            .collect())
    }

    fn serialize_chat_body(
        &self,
        request: &ChatRequest,
        model: &str,
        stream: bool,
    ) -> Result<Vec<u8>, AiError> {
        let messages = request
            .messages
            .iter()
            .map(|m| WireMessage {
                role: match m.role {
                    Role::System => "system",
                    Role::User => "user",
                    Role::Assistant => "assistant",
                },
                content: &m.content,
            })
            .collect();

        let payload = OpenAiChatRequest {
            model,
            messages,
            stream,
            max_tokens: request.max_tokens,
            temperature: request.temperature,
            top_p: request.top_p,
            stop: if request.stop.is_empty() {
                None
            } else {
                Some(&request.stop)
            },
        };

        serde_json::to_vec(&payload)
            .map_err(|e| AiError::Parse(format!("failed to serialize chat request: {e}")))
    }
}

impl AiProvider for OpenAiCompatProvider {
    fn kind(&self) -> ProviderKind {
        self.config.kind
    }

    fn list_models(&self) -> Result<Vec<ModelInfo>, AiError> {
        match self.list_openai_models() {
            Ok(models) => Ok(models),
            Err(err) if self.config.kind == ProviderKind::OpenAiCompatible => match err {
                AiError::HttpStatus {
                    status: 404 | 405 | 501,
                    ..
                }
                | AiError::Parse(_) => self.list_ollama_tags(),
                other => Err(other),
            },
            Err(err) => Err(err),
        }
    }

    fn complete(&self, request: &ChatRequest) -> Result<ChatResponse, AiError> {
        let model = resolve_model(request, self.config.default_model.as_deref())?;
        let body = self.serialize_chat_body(request, model, false)?;

        let req = HttpRequest {
            method: HttpMethod::Post,
            url: format!("{}/chat/completions", self.base_url),
            headers: self.build_headers(true, false),
            body: Some(body),
            timeout_ms: self.config.timeout_ms,
        };
        let resp = check_http_status(self.transport.send(req)?)?;
        let text = read_body_to_string(resp.body)?;
        let parsed: OpenAiChatResponse = serde_json::from_str(&text)
            .map_err(|e| AiError::Parse(format!("failed to parse chat completion response: {e}")))?;

        let choice = parsed.choices.into_iter().next().ok_or_else(|| {
            AiError::Parse("chat completion response contained empty choices array".into())
        })?;

        Ok(ChatResponse {
            model: parsed.model.unwrap_or_else(|| model.to_string()),
            content: choice.message.content.unwrap_or_default(),
            finish_reason: choice.finish_reason,
            usage: parsed.usage.map(Into::into),
        })
    }

    fn stream(
        &self,
        request: &ChatRequest,
        on_event: &mut dyn FnMut(StreamEvent) -> ControlFlow<()>,
    ) -> Result<ChatResponse, AiError> {
        let model = resolve_model(request, self.config.default_model.as_deref())?;
        let body = self.serialize_chat_body(request, model, true)?;

        let req = HttpRequest {
            method: HttpMethod::Post,
            url: format!("{}/chat/completions", self.base_url),
            headers: self.build_headers(true, true),
            body: Some(body),
            timeout_ms: self.config.timeout_ms,
        };
        let resp = check_http_status(self.transport.send(req)?)?;
        let mut sse = SseReader::new(resp.body);

        let mut resolved_model = model.to_string();
        let mut content = String::new();
        let mut finish_reason: Option<String> = None;
        let mut usage: Option<TokenUsage> = None;
        let mut done_emitted = false;
        let mut cancelled = false;

        while let Some(event) = sse.next_event()? {
            let data = event.data.trim();
            if data.is_empty() {
                continue;
            }
            if data == "[DONE]" {
                let _ = on_event(StreamEvent::Done {
                    finish_reason: finish_reason.clone(),
                });
                done_emitted = true;
                break;
            }

            let chunk: OpenAiStreamChunk = serde_json::from_str(data)
                .map_err(|e| AiError::Parse(format!("failed to parse SSE chunk: {e}")))?;

            if let Some(err) = chunk.error {
                return Err(AiError::Stream(
                    err.message.unwrap_or_else(|| "unknown stream error".into()),
                ));
            }

            if let Some(m) = chunk.model {
                if !m.is_empty() {
                    resolved_model = m;
                }
            }

            if let Some(u) = chunk.usage {
                let tu: TokenUsage = u.into();
                usage = Some(tu);
                if on_event(StreamEvent::Usage(tu)).is_break() {
                    cancelled = true;
                    break;
                }
            }

            // Empty `choices` is valid on OpenAI/OpenRouter usage-only tail chunks.
            if let Some(choice) = chunk.choices.into_iter().next() {
                if let Some(reason) = choice.finish_reason {
                    finish_reason = Some(reason);
                }
                if let Some(delta_text) = choice.delta.content {
                    if !delta_text.is_empty() {
                        content.push_str(&delta_text);
                        if on_event(StreamEvent::TextDelta(delta_text)).is_break() {
                            cancelled = true;
                            break;
                        }
                    }
                }
            }
        }

        // Drop SseReader (and underlying socket reader) immediately on cancellation or EOF.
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
struct WireMessage<'a> {
    role: &'static str,
    content: &'a str,
}

#[derive(Serialize)]
struct OpenAiChatRequest<'a> {
    model: &'a str,
    messages: Vec<WireMessage<'a>>,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_p: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stop: Option<&'a [String]>,
}

#[derive(Deserialize)]
struct OpenAiModelsResponse {
    data: Vec<OpenAiModelEntry>,
}

#[derive(Deserialize)]
struct OpenAiModelEntry {
    id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    context_length: Option<u32>,
}

#[derive(Deserialize)]
struct OllamaTagsResponse {
    models: Vec<OllamaTagEntry>,
}

#[derive(Deserialize)]
struct OllamaTagEntry {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    model: Option<String>,
}

#[derive(Deserialize)]
struct OpenAiChatResponse {
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    choices: Vec<OpenAiChoice>,
    #[serde(default)]
    usage: Option<OpenAiUsage>,
}

#[derive(Deserialize)]
struct OpenAiChoice {
    message: OpenAiChoiceMessage,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct OpenAiChoiceMessage {
    #[serde(default)]
    content: Option<String>,
}

#[derive(Deserialize)]
struct OpenAiUsage {
    #[serde(default)]
    prompt_tokens: u32,
    #[serde(default)]
    completion_tokens: u32,
    #[serde(default)]
    total_tokens: u32,
}

impl From<OpenAiUsage> for TokenUsage {
    fn from(u: OpenAiUsage) -> Self {
        let total = if u.total_tokens == 0 {
            u.prompt_tokens.saturating_add(u.completion_tokens)
        } else {
            u.total_tokens
        };
        Self {
            prompt_tokens: u.prompt_tokens,
            completion_tokens: u.completion_tokens,
            total_tokens: total,
        }
    }
}

#[derive(Deserialize)]
struct OpenAiStreamChunk {
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    choices: Vec<OpenAiStreamChoice>,
    #[serde(default)]
    usage: Option<OpenAiUsage>,
    #[serde(default)]
    error: Option<OpenAiInlineError>,
}

#[derive(Deserialize)]
struct OpenAiInlineError {
    #[serde(default)]
    message: Option<String>,
}

#[derive(Deserialize)]
struct OpenAiStreamChoice {
    #[serde(default)]
    delta: OpenAiStreamDelta,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Default, Deserialize)]
struct OpenAiStreamDelta {
    #[serde(default)]
    content: Option<String>,
}
