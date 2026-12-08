#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! A fresh home sends crash reports once a destination exists. The first
//! sending run says so on stderr. Opting out, a saved off, and each
//! environment switch send nothing.

#[allow(dead_code)]
#[path = "support/test_home.rs"]
mod test_home;

use std::io::{Read, Write};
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
    stop: Arc<AtomicBool>,
}

impl Sink {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let port = listener.local_addr().expect("addr").port();
        let hits = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let hits_thread = Arc::clone(&hits);
        let stop_thread = Arc::clone(&stop);
        std::thread::spawn(move || {
            while !stop_thread.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => count_post(stream, &hits_thread),
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Err(_) => break,
                }
            }
        });
        Self { port, hits, stop }
    }

    fn dsn(&self) -> String {
        format!("http://public@127.0.0.1:{}/1", self.port)
    }

    fn hits(&self) -> usize {
        std::thread::sleep(Duration::from_millis(300));
        self.hits.load(Ordering::Relaxed)
    }
}

impl Drop for Sink {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn count_post(mut stream: TcpStream, hits: &AtomicUsize) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let mut buf = Vec::new();
    let mut tmp = [0_u8; 4096];
    loop {
        match stream.read(&mut tmp) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if buf.windows(4).any(|window| window == b"\r\n\r\n") || buf.len() > 65_536 {
                    break;
                }
            }
        }
    }
    if buf.starts_with(b"POST ") {
        hits.fetch_add(1, Ordering::Relaxed);
    }
    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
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
    let sent = sink.hits();
    assert!(sent > 0, "a fresh home with a destination must send");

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
    assert!(sink.hits() > sent, "later runs still send");

    let before_off = sink.hits();
    let off = run(
        home,
        &["telemetry", "off"],
        &[("SKILL_STUDIO_SENTRY_DSN", dsn.as_str())],
    );
    assert_eq!(text(&off.stdout), "off\n");
    assert_eq!(settings(home)["telemetry_enabled"], false);
    assert_eq!(
        sink.hits(),
        before_off,
        "telemetry off must not send one last trace"
    );

    let still = run(
        home,
        &["telemetry", "status"],
        &[("SKILL_STUDIO_SENTRY_DSN", dsn.as_str())],
    );
    assert_eq!(text(&still.stdout), "off\n");
    assert_eq!(sink.hits(), before_off);

    let ci_false = run(
        home,
        &["telemetry", "on"],
        &[("SKILL_STUDIO_SENTRY_DSN", dsn.as_str()), ("CI", "false")],
    );
    assert_eq!(text(&ci_false.stdout), "off (CI)\n");
    assert_eq!(settings(home)["telemetry_enabled"], true);
    assert_eq!(sink.hits(), before_off, "CI=false must send nothing");

    let ci_empty = run(
        home,
        &["telemetry", "status"],
        &[("SKILL_STUDIO_SENTRY_DSN", dsn.as_str()), ("CI", "")],
    );
    assert_eq!(text(&ci_empty.stdout), "off (CI)\n");
    assert_eq!(sink.hits(), before_off, "an empty CI must send nothing");

    let tracked = run(
        home,
        &["telemetry", "status"],
        &[
            ("SKILL_STUDIO_SENTRY_DSN", dsn.as_str()),
            ("DO_NOT_TRACK", "1"),
        ],
    );
    assert_eq!(text(&tracked.stdout), "off (DO_NOT_TRACK=1)\n");
    assert_eq!(sink.hits(), before_off);

    let env_off = run(
        home,
        &["telemetry", "status"],
        &[
            ("SKILL_STUDIO_SENTRY_DSN", dsn.as_str()),
            ("SKILL_STUDIO_TELEMETRY", "0"),
        ],
    );
    assert_eq!(text(&env_off.stdout), "off (SKILL_STUDIO_TELEMETRY=0)\n");
    assert_eq!(sink.hits(), before_off);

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
        sink.hits(),
        before_off,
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
        sink.hits() > before_off,
        "once the notice can be saved, the next run sends"
    );
}
