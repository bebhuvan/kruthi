//! Native Google Gemini API provider (`x-goog-api-key`, `generateContent` / `streamGenerateContent?alt=sse`).

use std::ops::ControlFlow;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::error::AiError;
use crate::provider::{
    check_http_status, concat_system_messages, read_body_to_string, resolve_model, AiProvider,
};
use crate::sse::SseReader;
use crate::transport::{HttpMethod, HttpRequest, HttpTransport};
use crate::types::{
    ChatRequest, ChatResponse, ModelInfo, ProviderConfig, ProviderKind, Role, StreamEvent,
    TokenUsage,
};

/// Native Google Gemini Generative Language API provider.
pub struct GeminiProvider {
    config: ProviderConfig,
    api_prefix: String,
    transport: Arc<dyn HttpTransport>,
}

impl GeminiProvider {
    pub fn new(config: ProviderConfig, transport: Arc<dyn HttpTransport>) -> Self {
        let base = config
            .base_url
            .as_deref()
            .unwrap_or("https://generativelanguage.googleapis.com")
            .trim_end_matches('/');
        let api_prefix = if base.ends_with("/v1beta") || base.ends_with("/v1") {
            base.to_string()
        } else {
            format!("{base}/v1beta")
        };
        Self {
            config,
            api_prefix,
            transport,
        }
    }

    fn build_headers(&self, is_post: bool, is_stream: bool) -> Vec<(String, String)> {
        let mut headers = Vec::with_capacity(self.config.extra_headers.len() + 3);
        // Always pass API key in header (never in URL query string).
        if let Some(ref key) = self.config.api_key {
            headers.push(("x-goog-api-key".into(), key.clone()));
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

    fn serialize_generate_body(&self, request: &ChatRequest) -> Result<Vec<u8>, AiError> {
        let system_instruction = concat_system_messages(&request.messages).map(|text| {
            GeminiSystemInstruction {
                parts: vec![GeminiPartOwned { text }],
            }
        });

        let contents = request
            .messages
            .iter()
            .filter(|m| m.role != Role::System)
            .map(|m| GeminiContent {
                role: match m.role {
                    Role::User => "user",
                    Role::Assistant => "model",
                    Role::System => unreachable!(),
                },
                parts: vec![GeminiPartRef { text: &m.content }],
            })
            .collect();

        let has_gen_config = request.max_tokens.is_some()
            || request.temperature.is_some()
            || request.top_p.is_some()
            || !request.stop.is_empty();

        let generation_config = if has_gen_config {
            Some(GeminiGenerationConfig {
                max_output_tokens: request.max_tokens,
                temperature: request.temperature,
                top_p: request.top_p,
                stop_sequences: if request.stop.is_empty() {
                    None
                } else {
                    Some(&request.stop)
                },
            })
        } else {
            None
        };

        let payload = GeminiGenerateRequest {
            system_instruction,
            contents,
            generation_config,
        };

        serde_json::to_vec(&payload)
            .map_err(|e| AiError::Parse(format!("failed to serialize Gemini request: {e}")))
    }
}

impl AiProvider for GeminiProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Gemini
    }

    fn list_models(&self) -> Result<Vec<ModelInfo>, AiError> {
        let req = HttpRequest {
            method: HttpMethod::Get,
            url: format!("{}/models", self.api_prefix),
            headers: self.build_headers(false, false),
            body: None,
            timeout_ms: self.config.timeout_ms,
        };
        let resp = check_http_status(self.transport.send(req)?)?;
        let text = read_body_to_string(resp.body)?;
        let parsed: GeminiModelsResponse = serde_json::from_str(&text)
            .map_err(|e| AiError::Parse(format!("failed to parse Gemini /models: {e}")))?;

        Ok(parsed
            .models
            .into_iter()
            .map(|m| {
                let id = m
                    .name
                    .strip_prefix("models/")
                    .unwrap_or(&m.name)
                    .to_string();
                ModelInfo {
                    id,
                    display_name: m.display_name,
                    provider: ProviderKind::Gemini,
                    context_window: m.input_token_limit,
                }
            })
            .collect())
    }

    fn complete(&self, request: &ChatRequest) -> Result<ChatResponse, AiError> {
        let raw_model = resolve_model(request, self.config.default_model.as_deref())?;
        let model_id = raw_model.strip_prefix("models/").unwrap_or(raw_model);
        let body = self.serialize_generate_body(request)?;

        let req = HttpRequest {
            method: HttpMethod::Post,
            url: format!("{}/models/{model_id}:generateContent", self.api_prefix),
            headers: self.build_headers(true, false),
            body: Some(body),
            timeout_ms: self.config.timeout_ms,
        };
        let resp = check_http_status(self.transport.send(req)?)?;
        let text = read_body_to_string(resp.body)?;
        let parsed: GeminiGenerateResponse = serde_json::from_str(&text)
            .map_err(|e| AiError::Parse(format!("failed to parse Gemini response: {e}")))?;

        let candidate = parsed.candidates.into_iter().next().ok_or_else(|| {
            AiError::Parse("Gemini response contained empty candidates array".into())
        })?;

        let mut content = String::new();
        if let Some(c) = candidate.content {
            for part in c.parts {
                if let Some(t) = part.text {
                    content.push_str(&t);
                }
            }
        }

        Ok(ChatResponse {
            model: parsed.model_version.unwrap_or_else(|| model_id.to_string()),
            content,
            finish_reason: candidate.finish_reason,
            usage: parsed.usage_metadata.map(Into::into),
        })
    }

    fn stream(
        &self,
        request: &ChatRequest,
        on_event: &mut dyn FnMut(StreamEvent) -> ControlFlow<()>,
    ) -> Result<ChatResponse, AiError> {
        let raw_model = resolve_model(request, self.config.default_model.as_deref())?;
        let model_id = raw_model.strip_prefix("models/").unwrap_or(raw_model);
        let body = self.serialize_generate_body(request)?;

        let req = HttpRequest {
            method: HttpMethod::Post,
            url: format!(
                "{}/models/{model_id}:streamGenerateContent?alt=sse",
                self.api_prefix
            ),
            headers: self.build_headers(true, true),
            body: Some(body),
            timeout_ms: self.config.timeout_ms,
        };
        let resp = check_http_status(self.transport.send(req)?)?;
        let mut sse = SseReader::new(resp.body);

        let mut resolved_model = model_id.to_string();
        let mut content = String::new();
        let mut finish_reason: Option<String> = None;
        let mut usage: Option<TokenUsage> = None;
        let mut cancelled = false;

        while let Some(event) = sse.next_event()? {
            let data = event.data.trim();
            if data.is_empty() {
                continue;
            }

            let chunk: GeminiGenerateResponse = serde_json::from_str(data)
                .map_err(|e| AiError::Parse(format!("failed to parse Gemini SSE chunk: {e}")))?;

            if let Some(err) = chunk.error {
                return Err(AiError::Stream(
                    err.message.unwrap_or_else(|| "Gemini stream error".into()),
                ));
            }

            if let Some(mv) = chunk.model_version {
                if !mv.is_empty() {
                    resolved_model = mv;
                }
            }

            if let Some(candidate) = chunk.candidates.into_iter().next() {
                if let Some(reason) = candidate.finish_reason {
                    finish_reason = Some(reason);
                }
                if let Some(c) = candidate.content {
                    for part in c.parts {
                        if let Some(t) = part.text {
                            if !t.is_empty() {
                                content.push_str(&t);
                                if on_event(StreamEvent::TextDelta(t)).is_break() {
                                    cancelled = true;
                                    break;
                                }
                            }
                        }
                    }
                }
                if cancelled {
                    break;
                }
            }

            if let Some(meta) = chunk.usage_metadata {
                let tu: TokenUsage = meta.into();
                usage = Some(tu);
                if on_event(StreamEvent::Usage(tu)).is_break() {
                    cancelled = true;
                    break;
                }
            }
        }

        drop(sse);

        if !cancelled {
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
struct GeminiGenerateRequest<'a> {
    #[serde(rename = "systemInstruction", skip_serializing_if = "Option::is_none")]
    system_instruction: Option<GeminiSystemInstruction>,
    contents: Vec<GeminiContent<'a>>,
    #[serde(rename = "generationConfig", skip_serializing_if = "Option::is_none")]
    generation_config: Option<GeminiGenerationConfig<'a>>,
}

#[derive(Serialize)]
struct GeminiSystemInstruction {
    parts: Vec<GeminiPartOwned>,
}

#[derive(Serialize)]
struct GeminiPartOwned {
    text: String,
}

#[derive(Serialize)]
struct GeminiContent<'a> {
    role: &'static str,
    parts: Vec<GeminiPartRef<'a>>,
}

#[derive(Serialize)]
struct GeminiPartRef<'a> {
    text: &'a str,
}

#[derive(Serialize)]
struct GeminiGenerationConfig<'a> {
    #[serde(rename = "maxOutputTokens", skip_serializing_if = "Option::is_none")]
    max_output_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    #[serde(rename = "topP", skip_serializing_if = "Option::is_none")]
    top_p: Option<f32>,
    #[serde(rename = "stopSequences", skip_serializing_if = "Option::is_none")]
    stop_sequences: Option<&'a [String]>,
}

#[derive(Deserialize)]
struct GeminiModelsResponse {
    #[serde(default)]
    models: Vec<GeminiModelEntry>,
}

#[derive(Deserialize)]
struct GeminiModelEntry {
    name: String,
    #[serde(rename = "displayName", default)]
    display_name: Option<String>,
    #[serde(rename = "inputTokenLimit", default)]
    input_token_limit: Option<u32>,
}

#[derive(Deserialize)]
struct GeminiGenerateResponse {
    #[serde(default)]
    candidates: Vec<GeminiCandidate>,
    #[serde(rename = "usageMetadata", default)]
    usage_metadata: Option<GeminiUsageMetadata>,
    #[serde(rename = "modelVersion", default)]
    model_version: Option<String>,
    #[serde(default)]
    error: Option<GeminiInlineError>,
}

#[derive(Deserialize)]
struct GeminiInlineError {
    #[serde(default)]
    message: Option<String>,
}

#[derive(Deserialize)]
struct GeminiCandidate {
    #[serde(default)]
    content: Option<GeminiCandidateContent>,
    #[serde(rename = "finishReason", default)]
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct GeminiCandidateContent {
    #[serde(default)]
    parts: Vec<GeminiResponsePart>,
}

#[derive(Deserialize)]
struct GeminiResponsePart {
    #[serde(default)]
    text: Option<String>,
}

#[derive(Deserialize)]
struct GeminiUsageMetadata {
    #[serde(rename = "promptTokenCount", default)]
    prompt_token_count: u32,
    #[serde(rename = "candidatesTokenCount", default)]
    candidates_token_count: u32,
    #[serde(rename = "totalTokenCount", default)]
    total_token_count: u32,
}

impl From<GeminiUsageMetadata> for TokenUsage {
    fn from(u: GeminiUsageMetadata) -> Self {
        let total = if u.total_token_count == 0 {
            u.prompt_token_count.saturating_add(u.candidates_token_count)
        } else {
            u.total_token_count
        };
        Self {
            prompt_tokens: u.prompt_token_count,
            completion_tokens: u.candidates_token_count,
            total_tokens: total,
        }
    }
}
