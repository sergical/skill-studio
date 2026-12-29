// ============================================================================
// Skills Module - API Client
// HTTP client for skills.sh's authenticated /api/v1 surface. skills.sh API
// keys aren't per-account, so the desktop app can't ship one: every request
// either carries `Authorization: Bearer <api_key>` straight to skills.sh (a
// developer-override key from `skill_fork_registry`'s `skills_sh_api_key`) or
// goes unauthenticated to the local Skill Studio server, which holds the real
// key - see `SkillsShAccess`/`resolve_skills_sh_access`.
// ============================================================================

use std::fmt::Write as _;
use std::path::Path;
use std::time::Duration;

use serde::Deserialize;

use super::skill_dto::{PaginatedSkillsResponse, SkillDetails, SkillSearchResult};
use super::skill_fork_registry;

const SKILLS_API_BASE: &str = "https://skills.sh/api/v1";

/// The local Skill Studio server's default base URL, used when
/// `~/.agents/skill-studio.json` has no `skills_sh_api_key` and no
/// `server_url` override - see `apps/server`. A release build bakes in the
/// hosted Worker URL via the `SKILL_STUDIO_SERVER_URL` compile-time
/// environment variable (set in `.github/workflows/release.yml`); a local
/// dev build, where that variable is unset, falls back to the local server.
fn default_server_url() -> String {
    normalize_default_server_url(option_env!("SKILL_STUDIO_SERVER_URL"))
}

/// Trims a trailing `/` from a compile-time server URL override, falling
/// back to the local dev server when the override is absent or blank -
/// pulled out as a pure function so tests can pass values in directly,
/// since `option_env!` itself is fixed at compile time for the whole crate.
fn normalize_default_server_url(compile_time_value: Option<&str>) -> String {
    match compile_time_value
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(value) => value.trim_end_matches('/').to_string(),
        None => "http://127.0.0.1:8787".to_string(),
    }
}

/// Which credentials and base URL a discovery request uses - resolved once
/// per call by `resolve_skills_sh_access`. `Direct` is the developer override
/// (a `skills_sh_api_key` configured in `~/.agents/skill-studio.json`), sent
/// straight to skills.sh; `Server` is the default, routed through the local
/// Skill Studio server (which holds the real key) with no Authorization
/// header at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillsShAccess {
    Direct { api_key: String },
    Server { base_url: String },
}

impl SkillsShAccess {
    /// The `/api/v1`-suffixed base every request path is built from.
    fn base(&self) -> &str {
        match self {
            SkillsShAccess::Direct { .. } => SKILLS_API_BASE,
            SkillsShAccess::Server { base_url } => base_url,
        }
    }

    /// `base_url` with the `/api/v1` suffix stripped back off, for the
    /// "server not reachable at <url>" message - only meaningful for
    /// `Server`.
    fn server_root(&self) -> &str {
        match self {
            SkillsShAccess::Direct { .. } => "",
            SkillsShAccess::Server { base_url } => {
                base_url.strip_suffix("/api/v1").unwrap_or(base_url)
            }
        }
    }
}

/// Resolves which access mode a discovery request should use: a non-empty
/// `skills_sh_api_key` in `~/.agents/skill-studio.json` wins (`Direct`,
/// straight to skills.sh); otherwise `Server`, routed through the local Skill
/// Studio server at `server_url` (or the compile-time `default_server_url`).
pub fn resolve_skills_sh_access(home: &Path) -> Result<SkillsShAccess, String> {
    let registry = skill_fork_registry::read_fork_registry(home)?;
    if let Some(api_key) = registry
        .skills_sh_api_key
        .filter(|key| !key.trim().is_empty())
    {
        return Ok(SkillsShAccess::Direct { api_key });
    }
    let server_url = registry
        .server_url
        .filter(|url| !url.trim().is_empty())
        .unwrap_or_else(default_server_url);
    Ok(SkillsShAccess::Server {
        base_url: format!("{}/api/v1", server_url.trim_end_matches('/')),
    })
}

/// One skill as returned by the `/skills` and `/skills/search` list
/// endpoints - there is no `description` field in v1 (there wasn't one in
/// the legacy API either).
#[derive(Debug, Deserialize)]
struct SkillV1 {
    id: String,
    name: String,
    installs: u32,
    source: String,
}

impl From<SkillV1> for SkillSearchResult {
    fn from(skill: SkillV1) -> Self {
        SkillSearchResult {
            id: skill.id,
            name: skill.name,
            description: None,
            installs: skill.installs,
            top_source: Some(skill.source),
            author: None,
            tags: None,
        }
    }
}

#[derive(Debug, Deserialize)]
struct SkillsListResponse {
    data: Vec<SkillV1>,
    pagination: Pagination,
}

#[derive(Debug, Deserialize)]
struct Pagination {
    #[serde(rename = "hasMore")]
    has_more: bool,
}

#[derive(Debug, Deserialize)]
struct SkillsSearchResponse {
    data: Vec<SkillV1>,
}

/// One file entry in a `/skills/{source}/{slug}` response's `files` array.
#[derive(Debug, Deserialize)]
pub struct SkillFileEntry {
    pub path: String,
    pub contents: String,
}

#[derive(Debug, Deserialize)]
struct SkillDetailsResponse {
    id: String,
    source: String,
    slug: String,
    installs: u32,
    hash: String,
    files: Vec<SkillFileEntry>,
}

/// The one field the install-count lookup reads from a details answer. It is
/// separate from `SkillDetailsResponse` so that a Browse answer without file
/// contents still fails instead of showing a blank skill.
#[derive(Debug, Deserialize)]
struct SkillInstallsResponse {
    installs: u32,
}

/// Picks the skill body out of a `/skills/{source}/{slug}` response's
/// `files`: `SKILL.md` (by final path component, case-insensitive) first,
/// then `AGENTS.md`, then the first `.md` file, else `None`.
pub fn pick_skill_md(files: &[SkillFileEntry]) -> Option<String> {
    fn file_name(path: &str) -> &str {
        path.rsplit('/').next().unwrap_or(path)
    }

    files
        .iter()
        .find(|f| file_name(&f.path).eq_ignore_ascii_case("SKILL.md"))
        .or_else(|| {
            files
                .iter()
                .find(|f| file_name(&f.path).eq_ignore_ascii_case("AGENTS.md"))
        })
        .or_else(|| {
            files
                .iter()
                .find(|f| f.path.to_lowercase().ends_with(".md"))
        })
        .map(|f| f.contents.clone())
}

#[derive(Clone, Copy)]
enum CatalogRequest {
    Browse,
    InstallCount,
}

/// Status failures share one path across search, lists and detail lookups.
async fn status_error(
    access: &SkillsShAccess,
    mut response: reqwest::Response,
    request: CatalogRequest,
) -> DetailsFailure {
    let status = response.status();
    let through_proxy = matches!(access, SkillsShAccess::Server { .. });
    let rate_limit_wait = match status {
        reqwest::StatusCode::TOO_MANY_REQUESTS => {
            let fallback = match (request, through_proxy) {
                (CatalogRequest::Browse, true) => Duration::from_mins(1),
                _ => DEFAULT_RATE_LIMIT_WAIT,
            };
            Some(rate_limit_wait_or(response.headers(), fallback))
        }
        reqwest::StatusCode::SERVICE_UNAVAILABLE => retry_after(response.headers()),
        _ => None,
    };
    let message = if status == reqwest::StatusCode::UNAUTHORIZED {
        if through_proxy {
            "The Skill Studio catalog could not authenticate with skills.sh. Try again later."
                .into()
        } else {
            "skills.sh API key is invalid or expired".into()
        }
    } else {
        // The count scheduler must receive the cooldown before its own request deadline.
        let reason = if through_proxy && matches!(request, CatalogRequest::Browse) {
            proxy_error_text(&mut response).await
        } else {
            None
        };
        let mut message = reason.unwrap_or_else(|| format!("Skills API returned status: {status}"));
        if let Some(wait) = rate_limit_wait {
            if !message.ends_with(['.', '!', '?']) {
                message.push('.');
            }
            let seconds = wait.as_secs() + u64::from(wait.subsec_nanos() != 0);
            let _ = write!(message, " Try again in {seconds} seconds.");
        }
        message
    };
    DetailsFailure {
        status: Some(status),
        message,
        rate_limit_wait,
    }
}

async fn proxy_error_text(response: &mut reqwest::Response) -> Option<String> {
    // Some upstream errors are HTML pages; keep the UI to one short JSON reason.
    const MAX_BYTES: usize = 4096;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if chunk.len() > MAX_BYTES - bytes.len() {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    let body: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let message = body.get("error")?.as_str()?.trim();
    if message.is_empty() || message.chars().any(char::is_control) {
        return None;
    }
    Some(message.chars().take(240).collect())
}

/// Matches the background install-count lookup's eight-second deadline.
#[cfg(not(test))]
const REQUEST_TIMEOUT: Duration = Duration::from_secs(8);
#[cfg(test)]
const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);

const REQUEST_TIMED_OUT: &str = "Skill request timed out. Try again.";

/// Builds the client and headers for `access`: `Direct` carries a bearer
/// `Authorization` header, `Server` carries none - the server it talks to
/// holds the real key.
fn client_for(
    access: &SkillsShAccess,
) -> Result<(reqwest::Client, reqwest::header::HeaderMap), String> {
    let mut headers = reqwest::header::HeaderMap::new();
    if let SkillsShAccess::Direct { api_key } = access {
        let mut auth_value = reqwest::header::HeaderValue::from_str(&format!("Bearer {api_key}"))
            .map_err(|e| format!("Invalid API key: {e}"))?;
        auth_value.set_sensitive(true);
        headers.insert(reqwest::header::AUTHORIZATION, auth_value);
    } else if !skill_studio_host::telemetry::enabled() {
        headers.insert("dnt", reqwest::header::HeaderValue::from_static("1"));
    }
    let client = reqwest::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .build()
        .map_err(|e| format!("Failed to build HTTP client: {e}"))?;
    Ok((client, headers))
}

fn body_error(what: &str, e: &reqwest::Error) -> String {
    if e.is_timeout() {
        REQUEST_TIMED_OUT.to_string()
    } else {
        format!("Could not read {what}. Try again.")
    }
}

/// Maps a transport-level failure to reach `access`'s base URL (the request
/// never got a response at all) - distinct from `status_error`, which maps a
/// response that did come back but wasn't a success. `Server` mode names the
/// local server explicitly, since "connection refused" otherwise reads like a
/// skills.sh outage.
fn connection_error(access: &SkillsShAccess, e: &reqwest::Error) -> String {
    if e.is_timeout() {
        return REQUEST_TIMED_OUT.to_string();
    }
    match access {
        SkillsShAccess::Server { .. } => server_unreachable_message(access.server_root()),
        SkillsShAccess::Direct { .. } => {
            "Could not reach skills.sh. Check your network connection.".into()
        }
    }
}

/// The connection-failure message for `Server` mode, pulled out as a pure
/// function so tests can cover both branches without a real transport
/// failure. `pnpm run dev:server` is only right for the local dev server
/// (loopback) - a release build's hosted default fails for reasons that
/// advice can't fix, so it points at the network instead.
fn server_unreachable_message(server_root: &str) -> String {
    if is_loopback_server_root(server_root) {
        format!("Skill Studio server not reachable at {server_root}. Start it with `pnpm run dev:server`.")
    } else {
        format!(
            "Skill Studio server at {server_root} is not reachable. Check your network connection."
        )
    }
}

/// True when `server_root`'s host is `127.0.0.1` or `localhost` - a plain
/// string check rather than a URL-parsing dependency, since `server_root` is
/// always one of `normalize_default_server_url`'s own outputs or a
/// user-configured `server_url` override, not arbitrary input.
fn is_loopback_server_root(server_root: &str) -> bool {
    let without_scheme = server_root
        .split_once("://")
        .map_or(server_root, |(_, rest)| rest);
    let host = without_scheme
        .split(['/', ':'])
        .next()
        .unwrap_or(without_scheme);
    host == "127.0.0.1" || host == "localhost"
}

/// Search for skills on skills.sh. The v1 search endpoint has no pagination:
/// it returns up to `limit` results in one shot, so `has_more` is always
/// `false`.
pub async fn search_skills(
    access: &SkillsShAccess,
    query: &str,
    limit: Option<u32>,
) -> Result<PaginatedSkillsResponse, String> {
    let encoded_query = urlencoding::encode(query);
    let limit = limit.unwrap_or(50);
    let url = format!(
        "{}/skills/search?q={}&limit={}",
        access.base(),
        encoded_query,
        limit
    );

    let (client, headers) = client_for(access)?;
    let response = client
        .get(&url)
        .headers(headers)
        .header(
            "User-Agent",
            concat!("SkillStudio/", env!("CARGO_PKG_VERSION")),
        )
        .send()
        .await
        .map_err(|e| connection_error(access, &e))?;

    if !response.status().is_success() {
        return Err(status_error(access, response, CatalogRequest::Browse)
            .await
            .message);
    }

    let data: SkillsSearchResponse = response
        .json()
        .await
        .map_err(|e| body_error("skills response", &e))?;

    Ok(PaginatedSkillsResponse {
        skills: data.data.into_iter().map(SkillSearchResult::from).collect(),
        has_more: false,
    })
}

/// Get popular skills (all-time, sorted by install count).
pub async fn get_popular_skills(
    access: &SkillsShAccess,
    page: Option<u32>,
    per_page: Option<u32>,
) -> Result<PaginatedSkillsResponse, String> {
    let page = page.unwrap_or(0);
    let per_page = per_page.unwrap_or(50);
    let url = format!(
        "{}/skills?view=all-time&page={}&per_page={}",
        access.base(),
        page,
        per_page
    );

    let (client, headers) = client_for(access)?;
    let response = client
        .get(&url)
        .headers(headers)
        .header(
            "User-Agent",
            concat!("SkillStudio/", env!("CARGO_PKG_VERSION")),
        )
        .send()
        .await
        .map_err(|e| connection_error(access, &e))?;

    if !response.status().is_success() {
        return Err(status_error(access, response, CatalogRequest::Browse)
            .await
            .message);
    }

    let data: SkillsListResponse = response
        .json()
        .await
        .map_err(|e| body_error("skills response", &e))?;

    Ok(PaginatedSkillsResponse {
        skills: data.data.into_iter().map(SkillSearchResult::from).collect(),
        has_more: data.pagination.has_more,
    })
}

/// Read a GitHub or well-known skill from the configured catalog.
pub async fn get_skill_details(
    access: &SkillsShAccess,
    skill_id: &str,
) -> Result<SkillDetails, String> {
    if skill_id.chars().any(char::is_whitespace) {
        return Err(format!("Invalid skill id: {skill_id}"));
    }
    let parts = skill_id
        .split('/')
        .map(urlencoding::decode)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| format!("Invalid skill id: {skill_id}"))?;
    let parts: Vec<_> = parts.iter().map(AsRef::as_ref).collect();
    let url = skill_details_url(access, &parts)?;
    fetch_skill_details(access, url).await
}

fn skill_details_url(access: &SkillsShAccess, parts: &[&str]) -> Result<reqwest::Url, String> {
    let invalid = || format!("Invalid skill id: {}", parts.join("/"));
    let valid_source = match parts {
        [_, _, _] => true,
        [domain, _] => {
            domain.contains('.')
                && domain.split('.').all(|label| {
                    !label.is_empty()
                        && label
                            .bytes()
                            .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-')
                })
        }
        _ => false,
    };
    if !valid_source
        || parts.iter().any(|part| {
            part.is_empty()
                || *part == "."
                || *part == ".."
                || !urlencoding::decode(part).is_ok_and(|decoded| decoded == *part)
                || part
                    .chars()
                    .any(|ch| ch.is_control() || matches!(ch, '/' | '\\' | '?' | '#'))
        })
    {
        return Err(invalid());
    }
    let mut url = reqwest::Url::parse(access.base()).map_err(|_| invalid())?;
    let mut expected = decoded_path(&url).ok_or_else(invalid)?;
    if expected.last().is_some_and(String::is_empty) {
        expected.pop();
    }
    expected.push("skills".into());
    expected.extend(parts.iter().map(|part| (*part).to_owned()));
    url.path_segments_mut()
        .map_err(|()| invalid())?
        .pop_if_empty()
        .push("skills")
        .extend(parts.iter().copied());
    if decoded_path(&url).as_ref() != Some(&expected) {
        return Err(invalid());
    }
    Ok(url)
}

fn decoded_path(url: &reqwest::Url) -> Option<Vec<String>> {
    url.path_segments()?
        .map(|segment| {
            urlencoding::decode(segment)
                .ok()
                .map(std::borrow::Cow::into_owned)
        })
        .collect()
}

/// One skill's install count, from the same details endpoint as
/// `get_skill_details`.
pub async fn get_skill_installs(
    access: &SkillsShAccess,
    owner: &str,
    repo: &str,
    skill: &str,
) -> Result<u32, DetailsFailure> {
    let url = skill_installs_url(access, &[owner, repo, skill])?;
    let data: SkillInstallsResponse =
        send_skill_details(access, url, CatalogRequest::InstallCount).await?;
    Ok(data.installs)
}

/// The details URL, asking the Skill Studio proxy to leave out every file's
/// contents. The flag is the proxy's own; skills.sh is not known to accept
/// it, so `Direct` requests go without.
fn skill_installs_url(access: &SkillsShAccess, parts: &[&str]) -> Result<reqwest::Url, String> {
    let mut url = skill_details_url(access, parts)?;
    if matches!(access, SkillsShAccess::Server { .. }) {
        url.query_pairs_mut().append_pair("contents", "false");
    }
    Ok(url)
}

async fn fetch_skill_details(
    access: &SkillsShAccess,
    url: reqwest::Url,
) -> Result<SkillDetails, String> {
    let data: SkillDetailsResponse = send_skill_details(access, url, CatalogRequest::Browse)
        .await
        .map_err(|failure| failure.message)?;
    Ok(SkillDetails {
        id: data.id,
        source: data.source,
        slug: data.slug,
        installs: data.installs,
        hash: data.hash,
        skill_md: pick_skill_md(&data.files),
    })
}

/// Why a details request failed; `rate_limit_wait` is set for a 429 so the
/// install-count scheduler can stop sending until it passes.
pub struct DetailsFailure {
    pub status: Option<reqwest::StatusCode>,
    pub message: String,
    pub rate_limit_wait: Option<Duration>,
}

impl From<String> for DetailsFailure {
    fn from(message: String) -> Self {
        Self {
            status: None,
            message,
            rate_limit_wait: None,
        }
    }
}

/// How long to stop sending after a 403/429: `Retry-After` seconds, else
/// `X-RateLimit-Reset` (epoch seconds) when `X-RateLimit-Remaining` is 0,
/// else 15 minutes.
pub fn rate_limit_wait(headers: &reqwest::header::HeaderMap) -> Duration {
    rate_limit_wait_or(headers, DEFAULT_RATE_LIMIT_WAIT)
}

fn retry_after(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    let value = headers
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim();
    let wait = match value.parse::<u64>() {
        Ok(seconds) => Duration::from_secs(seconds),
        Err(_) => httpdate::parse_http_date(value)
            .ok()?
            .duration_since(std::time::SystemTime::now())
            .unwrap_or_default(),
    };
    std::time::Instant::now().checked_add(wait).map(|_| wait)
}

fn rate_limit_wait_or(headers: &reqwest::header::HeaderMap, fallback: Duration) -> Duration {
    let number =
        |name: &str| -> Option<u64> { headers.get(name)?.to_str().ok()?.trim().parse().ok() };
    if let Some(wait) = retry_after(headers) {
        return wait;
    }
    if number("x-ratelimit-remaining") == Some(0) {
        if let Some(reset) = number("x-ratelimit-reset") {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            return Duration::from_secs(reset.saturating_sub(now));
        }
    }
    fallback
}

const DEFAULT_RATE_LIMIT_WAIT: Duration = Duration::from_mins(15);

async fn send_skill_details<T: serde::de::DeserializeOwned>(
    access: &SkillsShAccess,
    url: reqwest::Url,
    request: CatalogRequest,
) -> Result<T, DetailsFailure> {
    let (client, headers) = client_for(access)?;
    let response = client
        .get(url)
        .headers(headers)
        .header(
            "User-Agent",
            concat!("SkillStudio/", env!("CARGO_PKG_VERSION")),
        )
        .send()
        .await
        .map_err(|e| connection_error(access, &e))?;

    if !response.status().is_success() {
        return Err(status_error(access, response, request).await);
    }

    Ok(response
        .json()
        .await
        .map_err(|e| body_error("skill details", &e))?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, contents: &str) -> SkillFileEntry {
        SkillFileEntry {
            path: path.to_string(),
            contents: contents.to_string(),
        }
    }

    /// Serves one canned HTTP response on a loopback port and returns the
    /// `Server` access that points at it plus the request line it received.
    async fn fake_skills_server(
        status_line: &'static str,
        body: &'static str,
    ) -> (SkillsShAccess, tokio::task::JoinHandle<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let served = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 8192];
            let n = socket.read(&mut buf).await.unwrap();
            let request = String::from_utf8_lossy(&buf[..n]).into_owned();
            let response = format!(
                "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
            request.lines().next().unwrap_or_default().to_string()
        });
        let access = SkillsShAccess::Server {
            base_url: format!("http://{addr}/api/v1"),
        };
        (access, served)
    }

    #[tokio::test]
    async fn a_visibility_outage_and_a_missing_catalog_count_are_distinct() {
        use super::super::skill_install_counts::{
            read_repo_visibility, InstallsApi, InstallsFailure, SkillsShInstallsApi,
        };
        let (github, visibility_request) = fake_skills_server("502 Bad Gateway", "{}").await;
        let error = read_repo_visibility(github.base()).await.unwrap_err();
        assert!(error.contains("502"));
        visibility_request.await.unwrap();

        let (access, detail_request) = fake_skills_server("404 Not Found", "{}").await;
        let catalog = SkillsShInstallsApi { access };
        assert_eq!(
            catalog.installs("owner/repo", "unlisted").await,
            Err(InstallsFailure::NotListed)
        );
        assert!(detail_request
            .await
            .unwrap()
            .contains("/api/v1/skills/owner/repo/unlisted"));
    }

    /// Flow: the user types a query in the Skill Store and the proxy answers.
    /// Expectation: each API row becomes a result with its id, name, installs
    /// and source, the query is sent URL-encoded, and `has_more` is false.
    /// A failure here means the store lists wrong or empty rows for a good reply.
    #[tokio::test]
    async fn search_skills_maps_the_proxy_response_into_results() {
        let (access, request) = fake_skills_server(
            "200 OK",
            r#"{"data":[{"id":"obra/tdd/tdd","name":"tdd","installs":42,"source":"obra/tdd"}]}"#,
        )
        .await;

        let response = search_skills(&access, "test driven", Some(5))
            .await
            .unwrap();

        assert_eq!(
            request.await.unwrap(),
            "GET /api/v1/skills/search?q=test%20driven&limit=5 HTTP/1.1"
        );
        assert!(!response.has_more);
        assert_eq!(response.skills.len(), 1);
        assert_eq!(response.skills[0].id, "obra/tdd/tdd");
        assert_eq!(response.skills[0].name, "tdd");
        assert_eq!(response.skills[0].installs, 42);
        assert_eq!(response.skills[0].top_source.as_deref(), Some("obra/tdd"));
    }

    /// A failed search shows the proxy’s reason, who owns the credential, or when to retry.
    #[tokio::test]
    async fn search_skills_returns_an_error_not_an_empty_list_for_an_http_error() {
        for (status_line, body, expected) in [
            (
                "400 Bad Request",
                r#"{"error":"Enter a search term"}"#,
                "Enter a search term",
            ),
            (
                "503 Service Unavailable",
                r#"{"error":"Skill browsing is temporarily paused"}"#,
                "Skill browsing is temporarily paused",
            ),
            (
                "401 Unauthorized",
                r#"{"error":"Invalid API key"}"#,
                "The Skill Studio catalog could not authenticate with skills.sh. Try again later.",
            ),
            (
                "429 Too Many Requests\r\nRetry-After: 12",
                r#"{"error":"Too many requests"}"#,
                "Too many requests. Try again in 12 seconds.",
            ),
            (
                "429 Too Many Requests",
                r#"{"error":"Too many requests"}"#,
                "Too many requests. Try again in 60 seconds.",
            ),
        ] {
            let (access, _request) = fake_skills_server(status_line, body).await;
            let err = search_skills(&access, "", None).await.unwrap_err();
            assert_eq!(err, expected);
        }
        // The background scheduler has the same deadline as the HTTP client.
        // It needs the cooldown even if the proxy never finishes the body.
        let (access, held) = stalled_skills_server("HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nContent-Length: 64\r\n\r\n").await;
        let result = tokio::time::timeout(
            REQUEST_TIMEOUT,
            get_skill_installs(&access, "owner", "repo", "skill"),
        )
        .await
        .expect("the quota headers must reach the scheduler before its deadline");
        held.abort();
        let Err(failure) = result else {
            panic!("the upstream refused the count")
        };
        assert_eq!(failure.rate_limit_wait, Some(DEFAULT_RATE_LIMIT_WAIT));
    }

    /// Serves one connection: reads the request head, writes `head` (possibly
    /// empty), then holds the socket open and never finishes the response.
    async fn stalled_skills_server(
        head: &'static str,
    ) -> (SkillsShAccess, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let held = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = socket.read(&mut buf).await;
            socket.write_all(head.as_bytes()).await.unwrap();
            std::future::pending::<()>().await;
        });
        let access = SkillsShAccess::Server {
            base_url: format!("http://{addr}/api/v1"),
        };
        (access, held)
    }

    /// Flow: the user searches the Skill Store and the server accepts the
    /// connection but never answers, or sends headers and then stalls the body.
    /// Expectation: the search ends with the timeout message, not the
    /// "start the server" advice and not a parse error.
    /// A failure here means the store spins forever or tells the user to start
    /// a server that is already running.
    #[tokio::test]
    async fn a_stalled_skill_search_ends_with_the_timeout_message() {
        for head in [
            "",
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{\"data\":",
        ] {
            let (access, held) = stalled_skills_server(head).await;
            let err = tokio::time::timeout(Duration::from_secs(30), search_skills(&access, "x", Some(1)))
                .await
                .expect("Skill Store search must return its own timeout error instead of hanging")
                .unwrap_err();
            assert_eq!(err, REQUEST_TIMED_OUT, "head: {head:?}");
            held.abort();
        }
    }

    /// Flow: the user opens a skill's details in the Skill Store.
    /// Expectation: the SKILL.md file's text from the response reaches
    /// `skill_md`, ahead of other files, with the id and install count.
    /// A failure here means the preview panel is empty or shows the wrong file.
    #[tokio::test]
    async fn get_skill_details_carries_the_skill_md_body_from_the_response() {
        let (access, request) = fake_skills_server(
            "200 OK",
            r#"{"id":"obra/tdd/tdd","source":"obra/tdd","slug":"tdd","installs":7,"hash":"abc","files":[{"path":"README.md","contents":"readme"},{"path":"SKILL.md","contents":"---\nname: tdd\n---\nWrite the test first."}]}"#,
        )
        .await;

        let details = get_skill_details(&access, "obra/tdd/tdd").await.unwrap();

        assert_eq!(
            request.await.unwrap(),
            "GET /api/v1/skills/obra/tdd/tdd HTTP/1.1"
        );
        assert_eq!(details.id, "obra/tdd/tdd");
        assert_eq!(details.installs, 7);
        assert_eq!(
            details.skill_md.as_deref(),
            Some("---\nname: tdd\n---\nWrite the test first.")
        );
    }

    /// Flow: the user opens an installed skill's page and its install count is
    /// looked up.
    /// Expectation: the proxy is asked to leave out the file contents, and the
    /// count is read from an answer without them. skills.sh itself is asked
    /// without the flag.
    /// A failure here means the count downloads every file of the skill, or
    /// does not show at all.
    #[tokio::test]
    async fn an_install_count_lookup_leaves_out_the_file_contents() {
        use super::super::skill_install_counts::{InstallsApi, SkillsShInstallsApi};
        let (access, request) = fake_skills_server(
            "200 OK",
            r#"{"id":"obra/tdd/tdd","source":"obra/tdd","slug":"tdd","installs":7,"hash":"abc","files":[{"path":"SKILL.md"}]}"#,
        )
        .await;

        let installs = SkillsShInstallsApi { access }
            .installs("obra/tdd", "tdd")
            .await;

        assert_eq!(
            request.await.unwrap(),
            "GET /api/v1/skills/obra/tdd/tdd?contents=false HTTP/1.1"
        );
        assert_eq!(installs, Ok(7));

        let direct = SkillsShAccess::Direct {
            api_key: "key".to_string(),
        };
        assert_eq!(
            skill_installs_url(&direct, &["obra", "tdd", "tdd"])
                .unwrap()
                .query(),
            None
        );
    }

    /// Flow: build the details URL for a normal skill and for names that try
    /// to add path levels.
    /// Expectation: the path is exactly base + skills + owner + repo + skill;
    /// a segment carrying a slash or dot-dot is encoded or refused, never a
    /// different path.
    /// A failure here means a crafted skill name can reach another repo's page.
    #[test]
    fn skill_details_url_has_exactly_the_four_segments() {
        let access = SkillsShAccess::Server {
            base_url: "http://127.0.0.1:8787/api/v1".to_string(),
        };

        let url = skill_details_url(&access, &["obra", "write-tests", "tdd"]).unwrap();
        let segments: Vec<&str> = url.path_segments().unwrap().collect();
        assert_eq!(
            segments,
            ["api", "v1", "skills", "obra", "write-tests", "tdd"]
        );

        for hostile in ["..", "a/b", "%2e%2e/%2e%2e/x/y/z"] {
            if let Ok(url) = skill_details_url(&access, &["obra", "write-tests", hostile]) {
                assert_eq!(url.path_segments().unwrap().count(), 6, "{url}");
            }
        }
    }

    /// Flow: a 403/429 carries Retry-After, only a rate-limit reset, or nothing.
    /// Expectation: Retry-After wins; a reset counts only with remaining 0;
    /// otherwise 15 minutes.
    /// A failure here means a rate limit is retried too early or blocks for ever.
    #[test]
    fn rate_limit_wait_reads_retry_after_then_reset_then_defaults() {
        let headers = |pairs: &[(&'static str, String)]| {
            let mut map = reqwest::header::HeaderMap::new();
            for (name, value) in pairs {
                map.insert(*name, value.parse().unwrap());
            }
            map
        };
        assert_eq!(
            rate_limit_wait(&headers(&[("retry-after", "30".into())])),
            Duration::from_secs(30)
        );
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let date = httpdate::fmt_http_date(std::time::UNIX_EPOCH + Duration::from_secs(now + 600));
        let wait = rate_limit_wait(&headers(&[("retry-after", date)]));
        assert!((598..=600).contains(&wait.as_secs()), "{wait:?}");
        let reset = (now + 600).to_string();
        let wait = rate_limit_wait(&headers(&[
            ("x-ratelimit-remaining", "0".into()),
            ("x-ratelimit-reset", reset.clone()),
        ]));
        assert!((598..=600).contains(&wait.as_secs()), "{wait:?}");
        assert_eq!(
            rate_limit_wait(&headers(&[
                ("x-ratelimit-remaining", "5".into()),
                ("x-ratelimit-reset", reset),
            ])),
            DEFAULT_RATE_LIMIT_WAIT
        );
        assert_eq!(rate_limit_wait(&headers(&[])), DEFAULT_RATE_LIMIT_WAIT);
    }

    #[test]
    fn pick_skill_md_prefers_skill_md_over_agents_md() {
        let files = vec![file("AGENTS.md", "agents"), file("SKILL.md", "skill")];
        assert_eq!(pick_skill_md(&files), Some("skill".to_string()));
    }

    #[test]
    fn pick_skill_md_is_case_insensitive() {
        let files = vec![file("skill.md", "skill")];
        assert_eq!(pick_skill_md(&files), Some("skill".to_string()));
    }

    #[test]
    fn pick_skill_md_falls_back_to_agents_md() {
        let files = vec![file("README.md", "readme"), file("AGENTS.md", "agents")];
        assert_eq!(pick_skill_md(&files), Some("agents".to_string()));
    }

    #[test]
    fn pick_skill_md_falls_back_to_first_md_file() {
        let files = vec![file("notes.txt", "notes"), file("README.md", "readme")];
        assert_eq!(pick_skill_md(&files), Some("readme".to_string()));
    }

    #[test]
    fn pick_skill_md_none_when_no_md_file() {
        let files = vec![file("notes.txt", "notes"), file("run.sh", "#!/bin/sh")];
        assert_eq!(pick_skill_md(&files), None);
    }

    #[test]
    fn pick_skill_md_matches_nested_path() {
        let files = vec![file("skills/find-bugs/SKILL.md", "skill")];
        assert_eq!(pick_skill_md(&files), Some("skill".to_string()));
    }

    #[test]
    fn resolve_skills_sh_access_defaults_to_the_local_server() {
        let tmp = tempfile::tempdir().unwrap();
        let access = resolve_skills_sh_access(tmp.path()).unwrap();
        assert_eq!(
            access,
            SkillsShAccess::Server {
                base_url: "http://127.0.0.1:8787/api/v1".to_string()
            }
        );
    }

    #[test]
    fn resolve_skills_sh_access_uses_a_configured_server_url() {
        let tmp = tempfile::tempdir().unwrap();
        let mut registry = skill_fork_registry::read_fork_registry(tmp.path()).unwrap();
        registry.server_url = Some("http://localhost:9999/".to_string());
        skill_fork_registry::write_fork_registry(tmp.path(), &mut registry).unwrap();

        let access = resolve_skills_sh_access(tmp.path()).unwrap();
        assert_eq!(
            access,
            SkillsShAccess::Server {
                base_url: "http://localhost:9999/api/v1".to_string()
            }
        );
    }

    #[test]
    fn resolve_skills_sh_access_prefers_a_configured_api_key() {
        let tmp = tempfile::tempdir().unwrap();
        let mut registry = skill_fork_registry::read_fork_registry(tmp.path()).unwrap();
        registry.skills_sh_api_key = Some("sk-test-key".to_string());
        registry.server_url = Some("http://localhost:9999".to_string());
        skill_fork_registry::write_fork_registry(tmp.path(), &mut registry).unwrap();

        let access = resolve_skills_sh_access(tmp.path()).unwrap();
        assert_eq!(
            access,
            SkillsShAccess::Direct {
                api_key: "sk-test-key".to_string()
            }
        );
    }

    #[test]
    fn resolve_skills_sh_access_ignores_a_blank_api_key() {
        let tmp = tempfile::tempdir().unwrap();
        let mut registry = skill_fork_registry::read_fork_registry(tmp.path()).unwrap();
        registry.skills_sh_api_key = Some("   ".to_string());
        skill_fork_registry::write_fork_registry(tmp.path(), &mut registry).unwrap();

        let access = resolve_skills_sh_access(tmp.path()).unwrap();
        assert_eq!(
            access,
            SkillsShAccess::Server {
                base_url: "http://127.0.0.1:8787/api/v1".to_string()
            }
        );
    }

    #[test]
    fn server_root_strips_the_api_v1_suffix() {
        let access = SkillsShAccess::Server {
            base_url: "http://127.0.0.1:8787/api/v1".to_string(),
        };
        assert_eq!(access.server_root(), "http://127.0.0.1:8787");
    }

    #[test]
    fn server_unreachable_message_names_the_local_dev_server_for_loopback_hosts() {
        assert_eq!(
            server_unreachable_message("http://127.0.0.1:8787"),
            "Skill Studio server not reachable at http://127.0.0.1:8787. Start it with `pnpm run dev:server`."
        );
        assert_eq!(
            server_unreachable_message("http://localhost:8787"),
            "Skill Studio server not reachable at http://localhost:8787. Start it with `pnpm run dev:server`."
        );
    }

    #[test]
    fn server_unreachable_message_points_at_the_network_for_a_hosted_url() {
        assert_eq!(
            server_unreachable_message("https://skill-studio-server.example.workers.dev"),
            "Skill Studio server at https://skill-studio-server.example.workers.dev is not reachable. Check your network connection."
        );
    }
}

#[cfg(test)]
#[path = "api_url_properties.rs"]
mod url_properties;
