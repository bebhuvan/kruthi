//! Error types for `vellum-ai`.

use thiserror::Error;

/// Unified error type returned by all `vellum-ai` operations.
#[derive(Debug, Error)]
pub enum AiError {
    /// Invalid provider configuration or request parameters (e.g. missing API key or model).
    #[error("invalid configuration: {0}")]
    InvalidConfig(String),

    /// Authentication or authorization failure (HTTP 401 or 403).
    #[error("authentication failed (HTTP {status}): {message}")]
    Auth { status: u16, message: String },

    /// Provider rate-limit response (HTTP 429).
    #[error("rate limited (HTTP {status}): {message}")]
    RateLimited {
        status: u16,
        retry_after_secs: Option<u64>,
        message: String,
    },

    /// Other non-2xx HTTP status returned by a provider.
    #[error("HTTP error {status}: {message}")]
    HttpStatus { status: u16, message: String },

    /// Request or connection timed out.
    #[error("request timed out")]
    Timeout,

    /// Network, DNS, TLS, or HTTP transport failure.
    #[error("transport error: {0}")]
    Transport(String),

    /// Default HTTP transport is unavailable (e.g. compiled with `--no-default-features`).
    #[error("HTTP transport unavailable: {0}")]
    TransportUnavailable(String),

    /// Failed to serialize a request or parse a provider response.
    #[error("response parse error: {0}")]
    Parse(String),

    /// Provider reported an inline error inside an SSE stream.
    #[error("provider stream error: {0}")]
    Stream(String),

    /// Underlying I/O error while reading a response stream.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}
