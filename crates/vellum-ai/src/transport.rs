//! Lean, pluggable synchronous HTTP transport abstraction.
//!
//! When the default `http-ureq` feature is enabled, [`UreqTransport`] provides a
//! zero-async-runtime `ureq` 3.6 implementation backed by `rustls` and `gzip`.
//! When compiled with `--no-default-features` (e.g. WASM), callers supply their
//! own [`HttpTransport`] implementation via [`crate::build_provider_with_transport`].

use std::io::BufRead;

use crate::error::AiError;

/// HTTP request method supported by AI providers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpMethod {
    Get,
    Post,
}

/// Outbound HTTP request passed to [`HttpTransport::send`].
#[derive(Debug, Clone)]
pub struct HttpRequest {
    pub method: HttpMethod,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub timeout_ms: u64,
}

/// Streaming HTTP response returned by [`HttpTransport::send`].
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Box<dyn BufRead + Send>,
}

/// Pluggable synchronous HTTP transport trait.
///
/// Implementations must NOT convert 4xx/5xx HTTP status codes into `Err`; those
/// responses must be returned as `Ok(HttpResponse)` so providers can parse
/// structured error payloads and `Retry-After` headers.
pub trait HttpTransport: Send + Sync {
    fn send(&self, request: HttpRequest) -> Result<HttpResponse, AiError>;
}

/// Default `ureq` 3.6 HTTP transport (`rustls` + `gzip`, zero async runtime).
#[cfg(feature = "http-ureq")]
#[derive(Debug, Clone)]
pub struct UreqTransport {
    agent: ureq::Agent,
    loopback_agent: ureq::Agent,
}

#[cfg(feature = "http-ureq")]
impl UreqTransport {
    /// Constructs a new `UreqTransport` with per-phase timeouts (connect, recv
    /// response, per-read, per-write) so long-lived SSE streams are not aborted
    /// by a short global deadline while stalled sockets still time out cleanly.
    pub fn new(timeout_ms: u64) -> Self {
        use std::time::Duration;

        let timeout = if timeout_ms == 0 {
            None
        } else {
            Some(Duration::from_millis(timeout_ms))
        };

        let agent_config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_connect(timeout)
            .timeout_recv_response(timeout)
            .timeout_per_read(timeout)
            .timeout_per_write(timeout)
            .build();

        // Dedicated loopback agent with proxy disabled so local Ollama or mock
        // servers on 127.0.0.1 / localhost / [::1] are never hijacked by
        // ambient HTTP_PROXY / HTTPS_PROXY environment variables.
        let loopback_config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .proxy(None)
            .timeout_connect(timeout)
            .timeout_recv_response(timeout)
            .timeout_per_read(timeout)
            .timeout_per_write(timeout)
            .build();

        Self {
            agent: ureq::Agent::new_with_config(agent_config),
            loopback_agent: ureq::Agent::new_with_config(loopback_config),
        }
    }
}

#[cfg(feature = "http-ureq")]
fn is_loopback_url(url: &str) -> bool {
    let rest = match url.split_once("://") {
        Some((_, after)) => after,
        None => return false,
    };
    let authority = rest.split('/').next().unwrap_or("");
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
    if let Some(ipv6) = host_port.strip_prefix('[') {
        let host = ipv6.split(']').next().unwrap_or("");
        return host == "::1";
    }
    let host = host_port.split(':').next().unwrap_or("");
    host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1"
}

#[cfg(feature = "http-ureq")]
fn map_ureq_error(err: ureq::Error) -> AiError {
    match err {
        ureq::Error::Timeout(_) => AiError::Timeout,
        other => AiError::Transport(other.to_string()),
    }
}

#[cfg(feature = "http-ureq")]
impl HttpTransport for UreqTransport {
    fn send(&self, request: HttpRequest) -> Result<HttpResponse, AiError> {
        let agent = if is_loopback_url(&request.url) {
            &self.loopback_agent
        } else {
            &self.agent
        };

        let resp = match request.method {
            HttpMethod::Get => {
                let mut builder = agent.get(&request.url);
                for (name, value) in &request.headers {
                    builder = builder.header(name.as_str(), value.as_str());
                }
                builder.call().map_err(map_ureq_error)?
            }
            HttpMethod::Post => {
                let mut builder = agent.post(&request.url);
                for (name, value) in &request.headers {
                    builder = builder.header(name.as_str(), value.as_str());
                }
                match &request.body {
                    Some(bytes) => builder.send(bytes.as_slice()),
                    None => builder.send_empty(),
                }
                .map_err(map_ureq_error)?
            }
        };

        let status = resp.status().as_u16();
        let headers = resp
            .headers()
            .iter()
            .filter_map(|(k, v)| {
                v.to_str()
                    .ok()
                    .map(|val| (k.as_str().to_ascii_lowercase(), val.to_string()))
            })
            .collect();

        let reader = resp.into_body().into_reader();
        Ok(HttpResponse {
            status,
            headers,
            body: Box::new(std::io::BufReader::new(reader)),
        })
    }
}

#[cfg(all(test, feature = "http-ureq"))]
mod tests {
    use super::*;

    #[test]
    fn loopback_detection_handles_v4_v6_and_localhost() {
        assert!(is_loopback_url("http://127.0.0.1:11434/v1/models"));
        assert!(is_loopback_url("http://localhost:8080/chat"));
        assert!(is_loopback_url("http://LOCALHOST/api/tags"));
        assert!(is_loopback_url("http://[::1]:11434/v1/chat/completions"));
        assert!(!is_loopback_url("https://api.openai.com/v1/models"));
        assert!(!is_loopback_url("https://127.0.0.1.evil.test/v1"));
    }
}
