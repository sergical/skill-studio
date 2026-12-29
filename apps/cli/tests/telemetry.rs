#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A fresh home sends crash reports once a destination exists. The first
//! sending run says so on stderr. Opting out, a saved off, and each
//! environment switch send nothing.

use crate::test_home;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Output;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

struct Sink {
    port: u16,
    hits: Arc<AtomicUsize>,
    traces: Arc<AtomicUsize>,
    crashes: Arc<AtomicUsize>,
    last_crash: Arc<std::sync::Mutex<String>>,
    metrics: Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
    /// When set, each accepted POST waits here before the response is written,
    /// so a test can opt out while envelopes are still queued behind an
    /// in-flight request.
    hold: Option<Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>>,
    in_flight: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
}

impl Sink {
    fn start() -> Self {
        Self::start_with(false, None)
    }

    fn start_holding_responses() -> Self {
        Self::start_with(true, None)
    }

    fn start_rate_limiting(first: RateLimitReply) -> Self {
        Self::start_with(false, Some(first))
    }

    fn start_with(hold_responses: bool, rate_limit_first: Option<RateLimitReply>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let port = listener.local_addr().expect("addr").port();
        let hits = Arc::new(AtomicUsize::new(0));
        let traces = Arc::new(AtomicUsize::new(0));
        let crashes = Arc::new(AtomicUsize::new(0));
        let last_crash = Arc::new(std::sync::Mutex::new(String::new()));
        let metrics = Arc::new(std::sync::Mutex::new(Vec::new()));
        let hold = hold_responses
            .then(|| Arc::new((std::sync::Mutex::new(true), std::sync::Condvar::new())));
        let in_flight = Arc::new(AtomicUsize::new(0));
        let rate_limited = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let hits_thread = Arc::clone(&hits);
        let traces_thread = Arc::clone(&traces);
        let crashes_thread = Arc::clone(&crashes);
        let last_crash_thread = Arc::clone(&last_crash);
        let metrics_thread = Arc::clone(&metrics);
        let hold_thread = hold.clone();
        let in_flight_thread = Arc::clone(&in_flight);
        let rate_limited_thread = Arc::clone(&rate_limited);
        let stop_thread = Arc::clone(&stop);
        std::thread::spawn(move || {
            while !stop_thread.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let reply = rate_limit_first
                            .filter(|_| !rate_limited_thread.swap(true, Ordering::Relaxed));
                        count_post(
                            stream,
                            &PostCounts {
                                hits: &hits_thread,
                                traces: &traces_thread,
                                crashes: &crashes_thread,
                                last_crash: &last_crash_thread,
                                metrics: &metrics_thread,
                                in_flight: &in_flight_thread,
                            },
                            hold_thread.as_ref(),
                            reply,
                        );
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            port,
            hits,
            traces,
            crashes,
            last_crash,
            metrics,
            hold,
            in_flight,
            stop,
        }
    }

    fn release_hold(&self) {
        let Some(hold) = &self.hold else {
            return;
        };
        let (lock, cvar) = &**hold;
        let mut held = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *held = false;
        cvar.notify_all();
    }

    fn wait_for_in_flight(&self, timeout: Duration) -> bool {
        let started = std::time::Instant::now();
        while self.in_flight.load(Ordering::Relaxed) == 0 && started.elapsed() < timeout {
            std::thread::sleep(Duration::from_millis(20));
        }
        self.in_flight.load(Ordering::Relaxed) > 0
    }

    fn dsn(&self) -> String {
        format!("http://public@127.0.0.1:{}/1", self.port)
    }

    fn hits(&self) -> usize {
        std::thread::sleep(Duration::from_millis(300));
        self.hits.load(Ordering::Relaxed)
    }

    fn traces(&self) -> usize {
        std::thread::sleep(Duration::from_millis(300));
        self.traces.load(Ordering::Relaxed)
    }

    /// `(weeks_since_first_use, first_this_week)` of each `week_active` count.
    fn weeks_active(&self) -> Vec<(String, bool)> {
        std::thread::sleep(Duration::from_millis(300));
        self.metrics
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|metric| metric["name"] == "skill_studio.usage.week_active")
            .map(|metric| {
                let value = |name: &str| metric["attributes"][name]["value"].clone();
                (
                    value("weeks_since_first_use").as_str().unwrap().to_owned(),
                    value("first_this_week").as_bool().unwrap(),
                )
            })
            .collect()
    }

    /// The named attributes of each count called `name`, in the order sent.
    fn counts<const N: usize>(&self, name: &str, attributes: [&str; N]) -> Vec<[String; N]> {
        std::thread::sleep(Duration::from_millis(300));
        self.metrics
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|metric| metric["name"] == name)
            .map(|metric| {
                attributes.map(|attribute| {
                    metric["attributes"][attribute]["value"]
                        .as_str()
                        .unwrap_or_else(|| panic!("no text in {attribute}: {metric}"))
                        .to_owned()
                })
            })
            .collect()
    }

    fn crashes(&self) -> usize {
        self.crashes.load(Ordering::Relaxed)
    }

    fn last_crash_body(&self) -> String {
        self.last_crash
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl Drop for Sink {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn content_length_of(headers: &[u8]) -> Option<usize> {
    let text = String::from_utf8_lossy(headers);
    for line in text.split("\r\n") {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.eq_ignore_ascii_case("content-length") {
            return value.trim().parse().ok();
        }
    }
    None
}

struct PostCounts<'a> {
    hits: &'a AtomicUsize,
    traces: &'a AtomicUsize,
    crashes: &'a AtomicUsize,
    last_crash: &'a std::sync::Mutex<String>,
    metrics: &'a std::sync::Mutex<Vec<serde_json::Value>>,
    in_flight: &'a AtomicUsize,
}

#[derive(Clone, Copy, Debug)]
enum RateLimitReply {
    /// `200` with `X-Sentry-Rate-Limits`. A bare `429` path must not cover this.
    SentryHeader,
    /// `503` with `Retry-After`. Ignoring the header leaves the limiter open.
    RetryAfter,
    /// Bare `429` with no rate-limit headers.
    Bare429,
}

fn rate_limit_response(reply: RateLimitReply) -> &'static [u8] {
    match reply {
        RateLimitReply::SentryHeader => {
            b"HTTP/1.1 200 OK\r\nX-Sentry-Rate-Limits: 60::organization\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        }
        RateLimitReply::RetryAfter => {
            b"HTTP/1.1 503 Service Unavailable\r\nRetry-After: 60\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        }
        RateLimitReply::Bare429 => {
            b"HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        }
    }
}

fn count_post(
    mut stream: TcpStream,
    counts: &PostCounts<'_>,
    hold: Option<&Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>>,
    rate_limit: Option<RateLimitReply>,
) {
    // macOS inherits the listener's nonblocking mode. Without a blocking read
    // the receiver can reply before the client sends its first byte.
    stream.set_nonblocking(false).expect("blocking reads");
    // Read the body by Content-Length so a held response is acknowledged as
    // in flight before the client's two-second timeout starts another POST.
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let mut buf = Vec::new();
    let mut tmp = [0_u8; 4096];
    let mut header_end = None;
    let mut content_length = None;
    loop {
        match stream.read(&mut tmp) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if header_end.is_none() {
                    if let Some(end) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
                        header_end = Some(end + 4);
                        content_length = content_length_of(&buf[..end + 4]);
                        if content_length.is_none() {
                            let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
                        }
                    }
                }
                if let (Some(end), Some(length)) = (header_end, content_length) {
                    if buf.len().saturating_sub(end) >= length {
                        break;
                    }
                }
                if buf.len() > 65_536 {
                    break;
                }
            }
        }
    }
    if buf.starts_with(b"POST ") {
        counts.in_flight.fetch_add(1, Ordering::Relaxed);
        counts.hits.fetch_add(1, Ordering::Relaxed);
        let body = envelope_body(&buf);
        if body_has_item_type(body, "transaction") {
            counts.traces.fetch_add(1, Ordering::Relaxed);
        }
        // An envelope is one JSON document a line; metrics come as `items`.
        let items = String::from_utf8_lossy(body)
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter_map(|line| line["items"].as_array().cloned())
            .flatten()
            .collect::<Vec<_>>();
        if let Ok(mut stored) = counts.metrics.lock() {
            stored.extend(items);
        }
        if body_has_item_type(body, "event") {
            counts.crashes.fetch_add(1, Ordering::Relaxed);
            if let Ok(mut stored) = counts.last_crash.lock() {
                *stored = String::from_utf8_lossy(body).into_owned();
            }
        }
        if let Some(hold) = hold {
            let (lock, cvar) = &**hold;
            let mut held = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            while *held {
                let (next, _) = cvar
                    .wait_timeout(held, Duration::from_secs(5))
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                held = next;
                if !*held {
                    break;
                }
            }
        }
        counts.in_flight.fetch_sub(1, Ordering::Relaxed);
    }
    let response = match rate_limit {
        Some(reply) => rate_limit_response(reply),
        None => b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    };
    let _ = stream.write_all(response);
}

fn envelope_body(request: &[u8]) -> &[u8] {
    request
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map_or(request, |index| &request[index + 4..])
}

fn body_has_item_type(body: &[u8], item_type: &str) -> bool {
    let needle = format!("\"type\":\"{item_type}\"");
    String::from_utf8_lossy(body).contains(&needle)
}

fn run(home: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_skill-studio"));
    command
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", home)
        .args(args)
        .current_dir(home);
    for (key, value) in env {
        command.env(key, value);
    }
    command.output().expect("run skill-studio")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn settings(home: &Path) -> serde_json::Value {
    let raw = std::fs::read_to_string(home.join(".agents/skill-studio.json")).unwrap();
    serde_json::from_str(&raw).unwrap()
}

#[test]
fn default_telemetry_notifies_once_and_a_saved_off_stays_off() {
    assert!(
        skill_studio_host::telemetry::compiled_dsn().is_none(),
        "this test needs a CLI built without SKILL_STUDIO_SENTRY_DSN; a compiled destination would receive the events instead of the local receiver"
    );
    let sink = Sink::start();
    let home = test_home::TestHome::default();
    let home = home.0.path();
    let dsn = sink.dsn();

    let quiet = run(home, &["telemetry", "status"], &[]);
    assert!(quiet.status.success(), "{}", text(&quiet.stderr));
    assert_eq!(text(&quiet.stdout), "on\n");
    assert!(
        !text(&quiet.stderr).contains("Skill Studio sends"),
        "a run with no destination must not use up the notice: {}",
        text(&quiet.stderr)
    );
    assert_eq!(sink.hits(), 0);

    let first = run(
        home,
        &["telemetry", "status"],
        &[("SKILL_STUDIO_SENTRY_DSN", dsn.as_str())],
    );
    assert!(first.status.success(), "{}", text(&first.stderr));
    assert_eq!(text(&first.stdout), "on\n");
    assert!(
        text(&first.stderr).contains("Skill Studio sends crash reports"),
        "{}",
        text(&first.stderr)
    );
    assert!(!text(&first.stdout).contains("Skill Studio sends"));
    let sent_traces = sink.traces();
    assert!(
        sent_traces > 0,
        "a fresh home with a destination must send a command trace, not only metrics"
    );
    let first_body_ok = sink.hits();
    assert!(
        first_body_ok > 0,
        "a fresh home with a destination must send"
    );

    let second = run(
        home,
        &["telemetry", "status"],
        &[("SKILL_STUDIO_SENTRY_DSN", dsn.as_str())],
    );
    assert!(
        !text(&second.stderr).contains("Skill Studio sends"),
        "the notice prints once: {}",
        text(&second.stderr)
    );
    assert!(
        sink.traces() > sent_traces,
        "later runs still send a command trace"
    );

    let before_crash = sink.crashes();
    let crashed = run(
        home,
        &["telemetry", "status"],
        &[
            ("SKILL_STUDIO_SENTRY_DSN", dsn.as_str()),
            ("SKILL_STUDIO_TELEMETRY_SELF_TEST_PANIC", "1"),
        ],
    );
    assert!(
        !crashed.status.success(),
        "the crash self-test must panic: {}",
        text(&crashed.stderr)
    );
    let crash_deadline = std::time::Instant::now() + Duration::from_secs(5);
    while sink.crashes() == before_crash && std::time::Instant::now() < crash_deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        sink.crashes() > before_crash,
        "a fresh-home panic must send a fatal crash envelope"
    );
    assert!(
        !sink.last_crash_body().contains("/Users/someone"),
        "crash payload paths must be redacted: {}",
        sink.last_crash_body()
    );
    assert!(
        !sink.last_crash_body().contains("my-skill"),
        "crash payload skill names must be redacted: {}",
        sink.last_crash_body()
    );
    assert!(
        sink.last_crash_body().contains("\"level\":\"fatal\"")
            || sink.last_crash_body().contains("\"level\": \"fatal\""),
        "crash envelope must be fatal: {}",
        sink.last_crash_body()
    );

    let before_off_traces = sink.traces();
    let before_off_hits = sink.hits();
    let off = run(
        home,
        &["telemetry", "off"],
        &[("SKILL_STUDIO_SENTRY_DSN", dsn.as_str())],
    );
    assert_eq!(text(&off.stdout), "off\n");
    assert_eq!(settings(home)["telemetry_enabled"], false);
    assert_eq!(
        sink.traces(),
        before_off_traces,
        "telemetry off must not send one last trace"
    );
    assert_eq!(
        sink.hits(),
        before_off_hits,
        "telemetry off must not send one last request"
    );

    let still = run(
        home,
        &["telemetry", "status"],
        &[("SKILL_STUDIO_SENTRY_DSN", dsn.as_str())],
    );
    assert_eq!(text(&still.stdout), "off\n");
    assert_eq!(sink.traces(), before_off_traces);
    assert_eq!(sink.hits(), before_off_hits);

    let ci_false = run(
        home,
        &["telemetry", "on"],
        &[("SKILL_STUDIO_SENTRY_DSN", dsn.as_str()), ("CI", "false")],
    );
    assert_eq!(text(&ci_false.stdout), "off (CI)\n");
    assert_eq!(settings(home)["telemetry_enabled"], true);
    assert_eq!(sink.hits(), before_off_hits, "CI=false must send nothing");

    let ci_empty = run(
        home,
        &["telemetry", "status"],
        &[("SKILL_STUDIO_SENTRY_DSN", dsn.as_str()), ("CI", "")],
    );
    assert_eq!(text(&ci_empty.stdout), "off (CI)\n");
    assert_eq!(
        sink.hits(),
        before_off_hits,
        "an empty CI must send nothing"
    );

    let tracked = run(
        home,
        &["telemetry", "status"],
        &[
            ("SKILL_STUDIO_SENTRY_DSN", dsn.as_str()),
            ("DO_NOT_TRACK", "1"),
        ],
    );
    assert_eq!(text(&tracked.stdout), "off (DO_NOT_TRACK=1)\n");
    assert_eq!(sink.hits(), before_off_hits);

    let env_off = run(
        home,
        &["telemetry", "status"],
        &[
            ("SKILL_STUDIO_SENTRY_DSN", dsn.as_str()),
            ("SKILL_STUDIO_TELEMETRY", "0"),
        ],
    );
    assert_eq!(text(&env_off.stdout), "off (SKILL_STUDIO_TELEMETRY=0)\n");
    assert_eq!(sink.hits(), before_off_hits);

    let locked = test_home::TestHome::default();
    let locked_home = locked.0.path();
    let agents = locked_home.join(".agents");
    std::fs::create_dir(&agents).unwrap();
    std::fs::set_permissions(&agents, std::fs::Permissions::from_mode(0o555)).unwrap();
    let blocked = run(
        locked_home,
        &["telemetry", "status"],
        &[("SKILL_STUDIO_SENTRY_DSN", dsn.as_str())],
    );
    assert_eq!(text(&blocked.stdout), "on\n");
    assert!(
        !text(&blocked.stderr).contains("Skill Studio sends"),
        "a notice that cannot be saved must not be skipped in silence while sending: {}",
        text(&blocked.stderr)
    );
    assert_eq!(
        sink.traces(),
        before_off_traces,
        "a run that cannot record the notice must not send"
    );
    std::fs::set_permissions(&agents, std::fs::Permissions::from_mode(0o755)).unwrap();
    let unlocked = run(
        locked_home,
        &["telemetry", "status"],
        &[("SKILL_STUDIO_SENTRY_DSN", dsn.as_str())],
    );
    assert!(
        text(&unlocked.stderr).contains("Skill Studio sends crash reports"),
        "{}",
        text(&unlocked.stderr)
    );
    assert!(
        sink.traces() > before_off_traces,
        "once the notice can be saved, the next run sends a command trace"
    );
}

#[test]
fn home_flag_with_a_destination_sends_nothing_and_leaves_ambient_home_empty() {
    assert!(
        skill_studio_host::telemetry::compiled_dsn().is_none(),
        "this test needs a CLI built without SKILL_STUDIO_SENTRY_DSN"
    );
    // Without the isolated-home suppress, a destination would record the
    // one-time notice (and its lease lock) under the ambient HOME even
    // though `--home` selected a different scope.
    let sink = Sink::start();
    let ambient = test_home::TestHome::default();
    let ambient_home = ambient.0.path();
    let selected = test_home::TestHome::default();
    let selected_home = selected.0.path();
    let dsn = sink.dsn();

    let scan = std::process::Command::new(env!("CARGO_BIN_EXE_skill-studio"))
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", ambient_home)
        .env("XDG_DATA_HOME", "")
        .env("SKILL_STUDIO_SENTRY_DSN", &dsn)
        .args([
            "scan",
            "--home",
            selected_home.to_str().expect("utf-8 home"),
            "--json",
        ])
        .output()
        .expect("scan --home");
    assert!(
        scan.status.success(),
        "scan --home must succeed: {}",
        text(&scan.stderr)
    );
    assert_eq!(
        sink.hits(),
        0,
        "--home must not send when a destination is configured"
    );

    let mut ambient_files = Vec::new();
    fn walk(dir: &Path, root: &Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("read ambient") {
            let entry = entry.expect("ambient entry");
            let path = entry.path();
            if path.is_dir() {
                walk(&path, root, out);
            } else {
                out.push(path.strip_prefix(root).expect("relative").to_path_buf());
            }
        }
    }
    walk(ambient_home, ambient_home, &mut ambient_files);
    ambient_files.sort();
    assert!(
        ambient_files.is_empty(),
        "--home must not write the notice or its lock under the ambient home: {ambient_files:?}"
    );
}

#[test]
fn a_rate_limit_response_stops_later_sends() {
    assert!(
        skill_studio_host::telemetry::compiled_dsn().is_none(),
        "this test needs a CLI built without SKILL_STUDIO_SENTRY_DSN"
    );
    // Each reply shape covers one update path. A bare 429 alone must not
    // make the header cases pass.
    for reply in [
        RateLimitReply::SentryHeader,
        RateLimitReply::RetryAfter,
        RateLimitReply::Bare429,
    ] {
        let sink = Sink::start_rate_limiting(reply);
        let home = test_home::TestHome::default();
        let home = home.0.path();
        let dsn = sink.dsn();
        // One process, many scans. The limit lives in that process.
        let mut watch = std::process::Command::new(env!("CARGO_BIN_EXE_skill-studio"))
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", home)
            .env("SKILL_STUDIO_SENTRY_DSN", &dsn)
            .args(["watch", "--max-seconds", "8", "--json", "--time"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("spawn watch");
        let stderr = watch.stderr.take().expect("piped stderr");
        // Drive off completed scans so a slow first envelope is not read as
        // "rate limiting blocked everything". Two scans are enough for the
        // limiter to have applied after the first POST.
        let (scan_done, scan_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stderr);
            let mut line = String::new();
            while reader.read_line(&mut line).ok().is_some_and(|n| n > 0) {
                if line.starts_with("scan ") && line.contains("....") {
                    let _ = scan_done.send(());
                }
                line.clear();
            }
        });
        for which in ["first", "second"] {
            assert!(
                scan_rx.recv_timeout(Duration::from_secs(7)).is_ok(),
                "{reply:?} {which} watch scan must finish"
            );
        }
        let status = watch.wait().expect("wait for watch");
        assert!(status.success(), "watch should exit after max-seconds");
        assert_eq!(
            sink.hits(),
            1,
            "{reply:?} must stop later envelopes from the same process"
        );
    }
}

#[test]
fn telemetry_off_stops_a_running_watch() {
    assert!(
        skill_studio_host::telemetry::compiled_dsn().is_none(),
        "this test needs a CLI built without SKILL_STUDIO_SENTRY_DSN"
    );
    // Hold HTTP responses open once watch is running so envelopes queue
    // behind an in-flight request. Opting out must drop those queued
    // envelopes, not send them after the held response returns.
    let sink = Sink::start_holding_responses();
    let home = test_home::TestHome::default();
    let home = home.0.path();
    let dsn = sink.dsn();
    // Priming must finish; hold is armed only after that.
    sink.release_hold();

    let primed = run(
        home,
        &["telemetry", "status"],
        &[("SKILL_STUDIO_SENTRY_DSN", dsn.as_str())],
    );
    assert!(primed.status.success(), "{}", text(&primed.stderr));
    let before_watch = sink.hits();
    assert!(before_watch > 0, "priming status must send");

    if let Some(hold) = &sink.hold {
        let (lock, _) = &**hold;
        *lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
    }

    let mut watch = std::process::Command::new(env!("CARGO_BIN_EXE_skill-studio"))
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", home)
        .env("SKILL_STUDIO_SENTRY_DSN", &dsn)
        .args(["watch", "--max-seconds", "8", "--json", "--time"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn watch");
    let stderr = watch.stderr.take().expect("piped stderr");
    // `--time` prints one `scan .... N ms` line per completed poll. The first
    // opens the held request; the second queues behind it. Wait for that
    // second line so opt-out lands after an envelope is already queued.
    let (scan_done, scan_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stderr);
        let mut line = String::new();
        while reader.read_line(&mut line).ok().is_some_and(|n| n > 0) {
            if line.starts_with("scan ") && line.contains("....") {
                let _ = scan_done.send(());
            }
            line.clear();
        }
    });

    assert!(
        sink.wait_for_in_flight(Duration::from_secs(5)),
        "a running watch must open at least one envelope request"
    );
    let hits_while_held = sink.hits.load(Ordering::Relaxed);
    for which in ["first", "second"] {
        assert!(
            scan_rx.recv_timeout(Duration::from_secs(5)).is_ok(),
            "{which} watch scan must finish before opt-out"
        );
    }
    // Same lease directory `telemetry off` uses when HOME is this fixture:
    // `~/.local/share/skill-studio/leases`.
    let leases = home.join(".local/share/skill-studio/leases");
    skill_studio_host::telemetry::save_telemetry_enabled(home, &leases, false)
        .expect("save telemetry off");
    sink.release_hold();

    let status = watch.wait().expect("wait for watch");
    assert!(status.success(), "watch should exit after max-seconds");
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        sink.hits(),
        hits_while_held,
        "telemetry off must drop envelopes queued behind an in-flight request"
    );
}

/// Someone who saw the notice before it named usage counts sees it again, and
/// then this Mac counts once a week with how many weeks ago it started.
#[test]
fn a_week_of_use_is_counted_once_after_the_new_notice() {
    assert!(skill_studio_host::telemetry::compiled_dsn().is_none());
    let sink = Sink::start();
    let dsn = sink.dsn();
    // A home under the system's temporary folder is never counted.
    let home = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let home = home.path();
    let codex_home = home.join("moved-codex");
    let env = [
        ("SKILL_STUDIO_SENTRY_DSN", dsn.as_str()),
        ("CODEX_HOME", codex_home.to_str().unwrap()),
        // No agent of this machine: `harnesses` asks each one for its version,
        // and that alone makes OpenCode create its data folder.
        ("PATH", "/usr/bin:/bin"),
    ];
    std::fs::create_dir_all(home.join(".agents")).unwrap();
    std::fs::write(
        home.join(".agents/skill-studio.json"),
        r#"{"write_version":1,"telemetry_notice_shown":true}"#,
    )
    .unwrap();
    for agent_data in ["moved-codex/sessions", ".pi/agent/sessions"] {
        std::fs::create_dir_all(home.join(agent_data)).unwrap();
    }

    let first = run(home, &["harnesses"], &env);
    assert!(
        text(&first.stderr).contains("usage counts"),
        "{}",
        text(&first.stderr)
    );
    assert_eq!(sink.weeks_active(), [("0".to_owned(), true)]);

    let second = run(home, &["harnesses"], &env);
    assert!(!text(&second.stderr).contains("usage counts"));
    assert_eq!(sink.weeks_active().len(), 1, "a week counts once");
    let agents = || sink.counts("skill_studio.usage.agent_found", ["agent"]);
    let both = [["codex".to_owned()], ["pi".to_owned()]];
    assert_eq!(agents(), both);

    let state = home.join(".local/share/skill-studio/usage.json");
    let mut saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&state).unwrap()).unwrap();
    for (saved_at, back) in [("/first_day", 7), ("/active/cli", 1)] {
        let saved_at = saved.pointer_mut(saved_at).unwrap();
        *saved_at = (saved_at.as_i64().unwrap() - back).into();
    }
    std::fs::write(&state, saved.to_string()).unwrap();
    run(home, &["harnesses"], &env);
    assert_eq!(sink.weeks_active()[1..], [("1".to_owned(), true)]);
    assert_eq!(agents()[2..], both, "the agents count again in a new week");

    // The app was already counted this week, and with it the agents.
    let week = saved["active"]["cli"].as_i64().unwrap() + 1;
    saved["active"] = serde_json::json!({ "desktop": week });
    std::fs::write(&state, saved.to_string()).unwrap();
    run(home, &["harnesses"], &env);
    assert_eq!(sink.weeks_active()[2..], [("1".to_owned(), false)]);
    assert_eq!(agents().len(), 4, "one Mac counts its agents once a week");
}

/// The count says which feature an agent used and nothing about the skill.
#[test]
fn a_feature_is_counted_once_without_the_name_of_its_skill() {
    assert!(skill_studio_host::telemetry::compiled_dsn().is_none());
    let sink = Sink::start();
    let dsn = sink.dsn();
    let env = [
        ("SKILL_STUDIO_SENTRY_DSN", dsn.as_str()),
        ("CLAUDECODE", "1"),
    ];
    let home = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let home = home.path();
    let skill = home.join(".agents/skills/private-name");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: private-name\ndescription: d\n---\n",
    )
    .unwrap();

    let check = ["turn-off", "private-name", "--agent", "codex", "--check"];
    let untrusted = [
        "add",
        "acme/tools",
        "--method",
        "dotagents",
        "--name",
        "private-tool",
    ];
    for args in [
        &check[..],
        &untrusted,
        &["park", "private-name"],
        &["unpark", "private-name"],
        &["park", "private-name"],
    ] {
        let output = run(home, args, &env);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            text(&output.stderr)
        );
    }

    let row = |feature: &str| [feature, "claude-code"].map(str::to_owned);
    assert_eq!(
        sink.counts("skill_studio.usage.feature_used", ["feature", "caller"]),
        [row("park"), row("unpark")],
        "a check and an install that asks for trust are not use, and a second park in the week is not counted"
    );
    let sent = serde_json::to_string(&*sink.metrics.lock().unwrap()).unwrap();
    assert!(!sent.contains("private-name"), "{sent}");
}
