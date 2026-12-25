//! Provider-agnostic `AiProvider` trait, factory functions, and shared HTTP/wire helpers.

pub mod anthropic;
pub mod gemini;
pub mod openai_compat;

use std::io::{BufRead, Read};
use std::ops::ControlFlow;
use std::sync::Arc;

use crate::error::AiError;
use crate::transport::{HttpResponse, HttpTransport};
use crate::types::{
    ChatMessage, ChatRequest, ChatResponse, ModelInfo, ProviderConfig, ProviderKind, Role,
    StreamEvent,
};

const MAX_ERROR_BODY_BYTES: u64 = 16 * 1024;
const MAX_FALLBACK_ERROR_CHARS: usize = 512;

/// Unified, synchronous, streaming-capable AI provider interface.
pub trait AiProvider: Send + Sync {
    /// Returns the provider kind handled by this instance.
    fn kind(&self) -> ProviderKind;

    /// Dynamically discovers available models from the provider's `/models` (or fallback) endpoint.
    fn list_models(&self) -> Result<Vec<ModelInfo>, AiError>;

    /// Executes a non-streaming chat completion request.
    fn complete(&self, request: &ChatRequest) -> Result<ChatResponse, AiError>;

    /// Executes a streaming chat completion request, invoking `on_event` for each incremental
    /// [`StreamEvent`].
    ///
    /// Returning [`ControlFlow::Break`] from `on_event` immediately stops reading from the
    /// underlying HTTP stream, drops the response reader, and returns `Ok(ChatResponse)` with
    /// whatever content and metadata were accumulated prior to cancellation.
    fn stream(
        &self,
        request: &ChatRequest,
        on_event: &mut dyn FnMut(StreamEvent) -> ControlFlow<()>,
    ) -> Result<ChatResponse, AiError>;
}

/// Builds an [`AiProvider`] using the default `ureq` HTTP transport (when feature `http-ureq`
/// is enabled).
///
/// When compiled with `--no-default-features`, returns [`AiError::TransportUnavailable`] so
/// callers on targets such as WASM can supply a custom [`HttpTransport`] via
/// [`build_provider_with_transport`].
pub fn build_provider(config: ProviderConfig) -> Result<Box<dyn AiProvider>, AiError> {
    #[cfg(feature = "http-ureq")]
    {
        let transport = Arc::new(crate::transport::UreqTransport::new(config.timeout_ms));
        build_provider_with_transport(config, transport)
    }
    #[cfg(not(feature = "http-ureq"))]
    {
        let _ = config;
        Err(AiError::TransportUnavailable(
            "default HTTP transport disabled; enable feature `http-ureq` or use `build_provider_with_transport`".into(),
        ))
    }
}

/// Builds an [`AiProvider`] backed by a caller-supplied [`HttpTransport`].
pub fn build_provider_with_transport(
    config: ProviderConfig,
    transport: Arc<dyn HttpTransport>,
) -> Result<Box<dyn AiProvider>, AiError> {
    let api_key = config
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .map(ToOwned::to_owned);

    let requires_key = !matches!(config.kind, ProviderKind::OpenAiCompatible);
    if requires_key && api_key.is_none() {
        return Err(AiError::InvalidConfig(format!(
            "api_key is required for provider {:?}",
            config.kind
        )));
    }

    let base_url = match config.base_url.as_deref() {
        Some(raw) => {
            let trimmed = raw.trim().trim_end_matches('/');
            if trimmed.is_empty() {
                return Err(AiError::InvalidConfig(
                    "base_url must not be empty when explicitly provided".into(),
                ));
            }
            trimmed.to_string()
        }
        None => default_base_url(config.kind).to_string(),
    };

    if !base_url.starts_with("http://") && !base_url.starts_with("https://") {
        return Err(AiError::InvalidConfig(format!(
            "base_url must start with http:// or https://, got '{base_url}'"
        )));
    }

    let normalized = ProviderConfig {
        kind: config.kind,
        base_url: Some(base_url),
        api_key,
        default_model: config
            .default_model
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(ToOwned::to_owned),
        timeout_ms: config.timeout_ms,
        extra_headers: config.extra_headers,
    };

    match normalized.kind {
        ProviderKind::OpenAi | ProviderKind::OpenRouter | ProviderKind::OpenAiCompatible => Ok(
            Box::new(openai_compat::OpenAiCompatProvider::new(normalized, transport)),
        ),
        ProviderKind::Anthropic => {
            Ok(Box::new(anthropic::AnthropicProvider::new(normalized, transport)))
        }
        ProviderKind::Gemini => Ok(Box::new(gemini::GeminiProvider::new(normalized, transport))),
    }
}

pub(crate) fn default_base_url(kind: ProviderKind) -> &'static str {
    match kind {
        ProviderKind::OpenAi => "https://api.openai.com/v1",
        ProviderKind::OpenRouter => "https://openrouter.ai/api/v1",
        ProviderKind::OpenAiCompatible => "http://localhost:11434/v1",
        ProviderKind::Anthropic => "https://api.anthropic.com",
        ProviderKind::Gemini => "https://generativelanguage.googleapis.com",
    }
}

/// Resolves the model ID to send on the wire without validating against any hardcoded allowlist.
pub(crate) fn resolve_model<'a>(
    request: &'a ChatRequest,
    default_model: Option<&'a str>,
) -> Result<&'a str, AiError> {
    let trimmed = request.model.trim();
    if !trimmed.is_empty() {
        return Ok(trimmed);
    }
    if let Some(default) = default_model {
        let default_trimmed = default.trim();
        if !default_trimmed.is_empty() {
            return Ok(default_trimmed);
        }
    }
    Err(AiError::InvalidConfig(
        "model must be specified on ChatRequest or ProviderConfig::default_model".into(),
    ))
}

/// Validates that an [`HttpResponse`] has a 2xx status, otherwise reads up to 16 KiB of the
/// response body and maps it to a structured [`AiError`].
pub(crate) fn check_http_status(response: HttpResponse) -> Result<HttpResponse, AiError> {
    if (200..=299).contains(&response.status) {
        return Ok(response);
    }

    let status = response.status;
    let retry_after_secs = response
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("retry-after"))
        .and_then(|(_, v)| v.trim().parse::<u64>().ok());

    let mut raw_bytes = Vec::new();
    let _ = response
        .body
        .take(MAX_ERROR_BODY_BYTES)
        .read_to_end(&mut raw_bytes);
    let body_text = String::from_utf8_lossy(&raw_bytes);
    let message = extract_error_message(&body_text, status);

    match status {
        401 | 403 => Err(AiError::Auth { status, message }),
        429 => Err(AiError::RateLimited {
            status,
            retry_after_secs,
            message,
        }),
        _ => Err(AiError::HttpStatus { status, message }),
    }
}

fn extract_error_message(body_text: &str, status: u16) -> String {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(body_text) {
        if let Some(msg) = value
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(|m| m.as_str())
        {
            if !msg.trim().is_empty() {
                return msg.trim().to_string();
            }
        }
        if let Some(msg) = value.get("error").and_then(|e| e.as_str()) {
            if !msg.trim().is_empty() {
                return msg.trim().to_string();
            }
        }
        if let Some(msg) = value.get("message").and_then(|m| m.as_str()) {
            if !msg.trim().is_empty() {
                return msg.trim().to_string();
            }
        }
    }

    let trimmed = body_text.trim();
    if trimmed.is_empty() {
        return format!("HTTP {status}");
    }
    match trimmed.char_indices().nth(MAX_FALLBACK_ERROR_CHARS) {
        Some((idx, _)) => trimmed[..idx].to_string(),
        None => trimmed.to_string(),
    }
}

pub(crate) fn read_body_to_string(mut body: Box<dyn BufRead + Send>) -> Result<String, AiError> {
    let mut out = String::new();
    body.read_to_string(&mut out)?;
    Ok(out)
}

/// Extracts `scheme://host[:port]` from an HTTP(S) URL.
pub(crate) fn extract_origin(url: &str) -> Result<String, AiError> {
    let scheme_idx = url.find("://").ok_or_else(|| {
        AiError::InvalidConfig(format!("invalid URL (missing scheme): '{url}'"))
    })?;
    let after_scheme = scheme_idx + 3;
    match url[after_scheme..].find('/') {
        Some(rel_slash) => Ok(url[..after_scheme + rel_slash].to_string()),
        None => Ok(url.trim_end_matches('/').to_string()),
    }
}

/// Concatenates all non-empty [`Role::System`] messages with `"\n\n"`.
pub(crate) fn concat_system_messages(messages: &[ChatMessage]) -> Option<String> {
    let parts: Vec<&str> = messages
        .iter()
        .filter(|m| m.role == Role::System && !m.content.is_empty())
        .map(|m| m.content.as_str())
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n\n"))
    }
}

pub(crate) fn has_header_ci(headers: &[(String, String)], name: &str) -> bool {
    headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_origin_strips_paths_cleanly() {
        assert_eq!(
            extract_origin("http://localhost:11434/v1").unwrap(),
            "http://localhost:11434"
        );
        assert_eq!(
            extract_origin("http://127.0.0.1:54321/api/v1/extra").unwrap(),
            "http://127.0.0.1:54321"
        );
        assert_eq!(
            extract_origin("https://example.com").unwrap(),
            "https://example.com"
        );
    }

    #[test]
    fn concat_system_messages_joins_non_empty() {
        let msgs = vec![
            ChatMessage::system("Rule 1"),
            ChatMessage::user("Hello"),
            ChatMessage::system(""),
            ChatMessage::system("Rule 2"),
        ];
        assert_eq!(
            concat_system_messages(&msgs).as_deref(),
            Some("Rule 1\n\nRule 2")
        );
    }
}
