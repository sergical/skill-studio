//! Read the catalog of one explicitly selected loopback MCP server.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{stream::BoxStream, StreamExt, TryStreamExt};
use reqwest::header::{HeaderName, HeaderValue, ACCEPT, CONTENT_TYPE};
use rmcp::model::{
    ClientConfig, ClientJsonRpcMessage, ClientRequest, ErrorCode as McpErrorCode, Implementation,
    NumberOrString, PaginatedRequestParams, ProtocolVersion, ServerJsonRpcMessage,
};
use rmcp::service::{ClientInitializeError, ServiceError};
use rmcp::transport::streamable_http_client::{
    StreamableHttpClient, StreamableHttpClientTransportConfig, StreamableHttpError,
    StreamableHttpPostResponse,
};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::{ClientLifecycleMode, ClientServiceExt};
use serde::Serialize;
use skill_studio_core::{CoreError, ErrorCode};
use sse_stream::{Sse, SseStream};

const MAX_BYTES: usize = 1024 * 1024;
const MAX_PAGES: usize = 10;
const DEADLINE: Duration = Duration::from_secs(5);

/// A manifest's display fields. The URI is an identifier, never a download target.
#[derive(Serialize)]
pub struct ServedSkill {
    /// Opaque server-local identity.
    pub uri: String,
    /// Name in the skill's frontmatter.
    pub name: String,
    /// Description in the skill's frontmatter.
    pub description: String,
}

/// Outcome of one catalog request. An advertised, empty catalog has an empty list.
#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Catalog {
    /// This server returned its final page.
    Listed {
        /// Entries in the order returned by the server.
        skills: Vec<ServedSkill>,
    },
    /// The server did not advertise the extension.
    Unsupported,
}

type HttpError = StreamableHttpError<reqwest::Error>;

// The SDK supplies the version, method headers and request metadata. Its stock
// backend limits each JSON reply to 16 MiB. Count JSON and event-stream bytes
// here before decoding, charging discovery and every page to the same request.
#[derive(Clone)]
struct CatalogHttp {
    client: reqwest::Client,
    remaining: Arc<AtomicUsize>,
}

impl StreamableHttpClient for CatalogHttp {
    type Error = reqwest::Error;

    async fn post_message(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        _: Option<Arc<str>>,
        _: Option<String>,
        headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<StreamableHttpPostResponse, HttpError> {
        if !matches!(&message, ClientJsonRpcMessage::Request(r) if matches!(
            r.request, ClientRequest::DiscoverRequest(_) | ClientRequest::ListSkillsRequest(_)
        )) {
            return Err(HttpError::UnexpectedServerResponse(
                "catalog requests only".into(),
            ));
        }
        let response = self
            .client
            .post(uri.as_ref())
            .headers(headers.into_iter().collect())
            .header(ACCEPT, "application/json, text/event-stream")
            .json(&message)
            .send()
            .await?;
        let status = response.status();
        if !status.is_success() && status != reqwest::StatusCode::BAD_REQUEST {
            return Err(HttpError::UnexpectedServerResponse(
                format!("HTTP {status}").into(),
            ));
        }
        let mime = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let sse = mime.eq_ignore_ascii_case("text/event-stream");
        if status == reqwest::StatusCode::BAD_REQUEST
            && !mime.eq_ignore_ascii_case("application/json")
        {
            return Err(HttpError::UnexpectedServerResponse(
                format!("HTTP {status}").into(),
            ));
        }
        if !sse && !mime.eq_ignore_ascii_case("application/json") {
            return Err(HttpError::UnexpectedContentType(None));
        }
        let remaining = self.remaining.clone();
        if response
            .content_length()
            .is_some_and(|n| n > remaining.load(Ordering::Relaxed) as u64)
        {
            return Err(HttpError::ResponseBodyTooLarge {
                max_size: MAX_BYTES,
            });
        }
        let chunks = response.bytes_stream().map(move |chunk| {
            let bytes = chunk?;
            remaining
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                    n.checked_sub(bytes.len())
                })
                .map_err(|_| HttpError::ResponseBodyTooLarge {
                    max_size: MAX_BYTES,
                })?;
            Ok::<_, HttpError>(bytes)
        });
        if sse {
            return Ok(StreamableHttpPostResponse::Sse(
                SseStream::from_bytes_stream(chunks).boxed(),
                None,
            ));
        }
        let mut body = Vec::new();
        futures_util::pin_mut!(chunks);
        while let Some(chunk) = chunks.try_next().await? {
            body.extend_from_slice(&chunk);
        }
        let reply = serde_json::from_slice(&body)?;
        if !status.is_success() && !matches!(reply, ServerJsonRpcMessage::Error(_)) {
            return Err(HttpError::UnexpectedServerResponse(
                format!("HTTP {status}").into(),
            ));
        }
        Ok(StreamableHttpPostResponse::Json(reply, None))
    }

    async fn get_stream(
        &self,
        _: Arc<str>,
        _: Option<Arc<str>>,
        _: Option<String>,
        _: Option<String>,
        _: HashMap<HeaderName, HeaderValue>,
    ) -> Result<BoxStream<'static, Result<Sse, sse_stream::Error>>, HttpError> {
        Err(HttpError::ServerDoesNotSupportSse)
    }

    async fn delete_session(
        &self,
        _: Arc<str>,
        _: Arc<str>,
        _: Option<String>,
        _: HashMap<HeaderName, HeaderValue>,
    ) -> Result<(), HttpError> {
        Err(HttpError::ServerDoesNotSupportDeleteSession)
    }
}

/// Discover one running server and enumerate the advertised skills within five seconds.
pub fn list(endpoint: &str) -> Result<Catalog, CoreError> {
    const INVALID: &str = "Enter a loopback HTTP URL with a literal IP address and no credentials, query or fragment.";
    let invalid = || CoreError::new(ErrorCode::InvalidRequest, INVALID);
    let url = url::Url::parse(endpoint).map_err(|_| invalid())?;
    let local = match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    };
    if !local
        || url.scheme() != "http"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid());
    }
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| CoreError::new(ErrorCode::Io, e.to_string()))?;
    rt.block_on(async {
        tokio::time::timeout(DEADLINE, catalog(url))
            .await
            .map_err(|_| {
                CoreError::new(
                    ErrorCode::Incomplete,
                    "Catalog incomplete: the server did not finish within 5 seconds.",
                )
            })?
    })
}

fn protocol_error(error: &(dyn std::error::Error + 'static)) -> CoreError {
    // A server controls JSON-RPC error text. Keep diagnostics small and show
    // the actionable cause rather than the SDK's Rust transport type name.
    let mut cause = error;
    let mut code = ErrorCode::ExecutionFailed;
    loop {
        match cause.downcast_ref::<HttpError>() {
            Some(HttpError::ResponseBodyTooLarge { .. }) => {
                return CoreError::new(
                    ErrorCode::Incomplete,
                    "Catalog incomplete: response data exceeds 1 MiB.",
                );
            }
            Some(HttpError::Client(_)) => code = ErrorCode::Io,
            _ => {}
        }
        let Some(next) = cause.source() else { break };
        cause = next;
    }
    let detail: String = cause.to_string().chars().take(240).collect();
    CoreError::new(code, format!("Catalog request failed: {detail}"))
}

async fn catalog(url: url::Url) -> Result<Catalog, CoreError> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .build()
        .map_err(|e| CoreError::new(ErrorCode::Io, e.to_string()))?;
    let transport = StreamableHttpClientTransport::with_client(
        CatalogHttp {
            client,
            remaining: Arc::new(AtomicUsize::new(MAX_BYTES)),
        },
        StreamableHttpClientTransportConfig::with_uri(url.as_str()).max_sse_event_size(MAX_BYTES),
    );
    let config = ClientConfig::new(
        Default::default(),
        Implementation::new("skill-studio", env!("CARGO_PKG_VERSION")),
    );
    let connection = config
        .serve_with_lifecycle(
            transport,
            ClientLifecycleMode::Discover {
                preferred_versions: vec![ProtocolVersion::V_2026_07_28],
            },
        )
        .await;
    let peer = match connection {
        Ok(peer) => peer,
        Err(ClientInitializeError::NoCompatibleProtocolVersion { .. }) => {
            return Ok(Catalog::Unsupported)
        }
        // Discover mode returns the rejection when the SDK classifies a peer as legacy.
        Err(ClientInitializeError::JsonRpcError(e))
            if !matches!(
                e.code,
                McpErrorCode::MISSING_REQUIRED_CLIENT_CAPABILITY | McpErrorCode::HEADER_MISMATCH
            ) =>
        {
            return Ok(Catalog::Unsupported);
        }
        // Python's session-based transport rejects discovery with its fixed error id.
        Err(ClientInitializeError::UncorrelatedErrorResponse {
            received: NumberOrString::String(id),
            ..
        }) if id.as_ref() == "server-error" => {
            return Ok(Catalog::Unsupported);
        }
        Err(ClientInitializeError::TransportError { error, .. }) => {
            return Err(protocol_error(error.error.as_ref()));
        }
        Err(error) => return Err(protocol_error(&error)),
    };
    if !peer
        .peer_info()
        .is_some_and(|info| info.capabilities.supports_skills())
    {
        return Ok(Catalog::Unsupported);
    }
    let mut skills = Vec::new();
    let mut params = None;
    for _ in 0..MAX_PAGES {
        let page = peer.list_skills(params).await.map_err(|e| match e {
            ServiceError::TransportSend(error) => protocol_error(error.error.as_ref()),
            other => protocol_error(&other),
        })?;
        skills.extend(page.skills.into_iter().map(|s| ServedSkill {
            uri: s.uri,
            name: s.frontmatter.name,
            description: s.frontmatter.description,
        }));
        let Some(cursor) = page.next_cursor else {
            return Ok(Catalog::Listed { skills });
        };
        params = Some(PaginatedRequestParams::default().with_cursor(Some(cursor)));
    }
    Err(CoreError::new(
        ErrorCode::Incomplete,
        "Catalog incomplete: the server returned more than 10 pages.",
    ))
}
