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
}

#[cfg(test)]
#[path = "api_url_properties.rs"]
mod url_properties;
