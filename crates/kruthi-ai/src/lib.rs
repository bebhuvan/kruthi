//! Kruthi multi-provider BYOK/local AI client with dynamic model discovery,
//! synchronous streaming, and spoiler-free reading-position context assembly.
//!
//! # Features
//! - `http-ureq` *(default, but left out of the apps)*: Enables [`UreqTransport`] backed by `ureq` (`rustls` + `gzip`,
//!   zero async runtime). Disable with `--no-default-features` for WASM or custom transports
//!   via [`build_provider_with_transport`].

pub mod context;
pub mod error;
pub mod provider;
pub mod sse;
pub mod transport;
pub mod types;

pub use context::{
    BuiltContext, ChapterContext, ContextBuilder, HighlightContext, ReadingPosition,
    SearchHitContext, SpoilerPolicy, DEFAULT_MAX_CONTEXT_CHARS,
};
pub use error::AiError;
pub use provider::{build_provider, build_provider_with_transport, AiProvider};
pub use sse::{SseEvent, SseReader};
#[cfg(feature = "http-ureq")]
pub use transport::UreqTransport;
pub use transport::{HttpMethod, HttpRequest, HttpResponse, HttpTransport};
pub use types::{
    ChatMessage, ChatRequest, ChatResponse, ModelInfo, ProviderConfig, ProviderKind, Role,
    StreamEvent, TokenUsage, DEFAULT_TIMEOUT_MS,
};
