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
pub(super) fn split_ref(source: &str) -> (&str, Option<&str>) {
    if source.starts_with("git:") {
        return (source, None);
    }
    let source = source.strip_prefix('@').unwrap_or(source);
    if let Some((base, pin)) = source.rsplit_once('@') {
        let location = base.split_once("://").map_or(base, |(_, rest)| rest);
        if location.contains('/') && !base.contains(['?', '#']) && !pin.is_empty() {
            return (base, Some(pin));
        }
    }
    (source, None)
}

fn slug(path: &str) -> Option<&str> {
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    (path.contains('/') && path.split('/').all(plain)).then_some(path)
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
    if !domain.contains('.') || !domain.split('.').all(plain) {
        return None;
    }
    let path = slug(path)?;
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

/// Never use a path from the resolution that the declaration did not name.
pub(super) fn verified(source: &str, resolved: &str) -> Option<String> {
    let repo = remote(resolved)?;
    let (base, _) = split_ref(source);
    if let Some(declared) = explicit(base) {
        return (repo == declared).then_some(repo);
    }
    let (host, path) = repo.split_once('/')?;
    let short = slug(base)?;
    let same = match host {
        "github.com" => short.eq_ignore_ascii_case(path),
        "gitlab.com" => short == path,
        _ => false,
    };
    same.then_some(repo)
}

pub(super) fn unverified(source: &str) -> String {
    let (base, _) = split_ref(source);
    slug(base)
        .filter(|path| path.matches('/').count() == 1)
        .unwrap_or("Unknown repository")
        .to_string()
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
        .is_some_and(|(first, _)| first.contains('.'))
    {
        return false;
    }
    repo == short
        || repo
            .strip_prefix("github.com/")
            .is_some_and(|path| path.eq_ignore_ascii_case(short))
        || repo.strip_prefix("gitlab.com/") == Some(short)
}
