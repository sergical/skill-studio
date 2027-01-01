//! Keep the address used by Git separate from the name a person can share.
//! A short declaration alone says nothing about which host supplied it.

fn plain(part: &str) -> bool {
    part.as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

/// An inline ref belongs to hosted shorthand, never to the login of a Git URL.
/// With the explicit git: prefix dotagents passes the entire address to Git.
/// Like dotagents, split at the first @ of the path: a ref can contain more,
/// as the tag `kit@1.2.0` does.
pub(crate) fn split_ref(source: &str) -> (&str, Option<&str>) {
    if source.starts_with("git:") {
        return (source, None);
    }
    let source = source.strip_prefix('@').unwrap_or(source);
    let host = source.find("://").map_or(0, |scheme| scheme + "://".len());
    let at = source[host..].find('/').and_then(|slash| {
        let path = host + slash;
        source[path..].find('@').map(|at| path + at)
    });
    match at.map(|at| (&source[..at], &source[at + 1..])) {
        Some((base, pin)) if !base.contains(['?', '#']) && !pin.is_empty() => (base, Some(pin)),
        _ => (source, None),
    }
}

fn slug(path: &str) -> Option<&str> {
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    path.split('/')
        .all(|part| {
            !matches!(part, "" | "." | "..")
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        })
        .then_some(path)
}

/// Parse only remote Git forms. Do not let a URL parser resolve .., escapes
/// or backslashes into a different repository. Keep non-default ports.
fn remote(input: &str) -> Option<String> {
    if input.contains(char::is_whitespace) {
        return None;
    }
    let address = input.split(['?', '#']).next()?;
    let (host, path) = if let Some(scp) = address.strip_prefix("git@") {
        scp.split_once(':')?
    } else {
        let (scheme, rest) = address.split_once("://")?;
        if !matches!(scheme, "http" | "https" | "ssh" | "git") {
            return None;
        }
        let (authority, path) = rest.split_once('/')?;
        let host = authority
            .split_once('@')
            .map_or(authority, |(_, host)| host);
        (host, path)
    };
    let host = host.to_ascii_lowercase();
    let domain = if let Some((domain, port)) = host.split_once(':') {
        port.parse::<u16>().ok()?;
        domain
    } else {
        &host
    };
    if !domain.split('.').all(plain) {
        return None;
    }
    // An explicitly declared Git remote may use a home directory, a path from
    // the server's root (`git@host:/srv/kit.git`) or an encoded project name.
    // Match the path without exposing it.
    if path.starts_with(['~', '/']) || path.contains('%') {
        return Some(format!(
            "{host}/~{:.12}",
            crate::identity::sha256_hex(path.as_bytes())
        ));
    }
    let path = slug(path)?;
    if !domain.contains('.') {
        return Some(format!("git:{host}/{path}"));
    }
    let mut id = format!("{host}/{path}");
    if domain == "github.com" {
        id.make_ascii_lowercase();
    }
    Some(id)
}

fn explicit(source: &str) -> Option<String> {
    remote(
        source
            .strip_prefix("git:")
            .filter(|_| !source.starts_with("git://"))
            .unwrap_or(source),
    )
}

/// dotagents treats a bare HTTPS address outside its two hosted
/// providers as a skill site. Git repositories there use a git: prefix.
pub(crate) fn site(source: &str) -> bool {
    source.starts_with("https://")
        && !source.starts_with("https://github.com/")
        && !source.starts_with("https://gitlab.com/")
}

pub(crate) fn matches_default(source: &str, repository: &str, default: Option<&str>) -> bool {
    split_ref(source).0.contains(':')
        || repository.starts_with(&format!("{}.com/", default.unwrap_or("github")))
}

/// Never use a path from the resolution that the declaration did not name.
pub(crate) fn verified(source: &str, resolved: &str) -> Option<String> {
    let repo = remote(resolved)?;
    let (base, _) = split_ref(source);
    if let Some(declared) = explicit(base) {
        return (repo == declared).then_some(repo);
    }
    let (host, path) = repo.split_once('/')?;
    let short = slug(base).filter(|path| path.contains('/'))?;
    let same = match host {
        "github.com" => short.eq_ignore_ascii_case(path),
        "gitlab.com" => short == path,
        _ => false,
    };
    same.then_some(repo)
}

pub(super) fn selector(repo: String, pin: Option<&str>) -> String {
    match pin {
        Some(pin) => format!("{repo}@{pin}"),
        None => repo,
    }
}

pub(super) fn redacted(source: &str, site: bool) -> String {
    let (base, _) = split_ref(source);
    if let Some(short) = slug(base).filter(|path| path.matches('/').count() == 1) {
        return short.to_owned();
    }
    let kind = if site {
        "HTTPS site"
    } else {
        "Unverified source"
    };
    format!(
        "{kind} {:.12}",
        crate::identity::sha256_hex(source.as_bytes())
    )
}

/// A short request is a candidate on either host. The caller checks uniqueness
/// across the selected scopes before contacting even one of them.
pub(super) fn matches(wanted: &str, shown: &str, pin: Option<&str>) -> bool {
    if wanted == shown {
        return true;
    }
    let (base, selected) = split_ref(wanted);
    if selected.is_some() && selected != pin {
        return false;
    }
    let repo = shown.split_once('@').map_or(shown, |(repo, _)| repo);
    if selected == pin && repo.starts_with("github.com/") && base.eq_ignore_ascii_case(repo) {
        return true;
    }
    if let Some(full) = explicit(base) {
        return full == repo;
    }
    let Some(short) = slug(base) else {
        return false;
    };
    // A listed, qualified name is exact, including the absence of a pin.
    // A legacy short name can still select a unique pinned installation.
    if short
        .split_once('/')
        .is_some_and(|(first, rest)| first.contains('.') && rest.contains('/'))
    {
        return false;
    }
    repo == short
        || repo
            .strip_prefix("github.com/")
            .is_some_and(|path| path.eq_ignore_ascii_case(short))
        || repo.strip_prefix("gitlab.com/") == Some(short)
}
