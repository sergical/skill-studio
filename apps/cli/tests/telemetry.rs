#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Opting out of telemetry stops a running `watch` from sending.

use crate::test_home;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::Output;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

struct Sink {
    port: u16,
    hits: Arc<AtomicUsize>,
    /// When set, each accepted POST waits here before the response is written,
    /// so a test can opt out while envelopes are still queued behind an
    /// in-flight request.
    hold: Option<Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>>,
    in_flight: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
}

impl Sink {
    fn start_holding_responses() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let port = listener.local_addr().expect("addr").port();
        let hits = Arc::new(AtomicUsize::new(0));
        let hold = Some(Arc::new((
            std::sync::Mutex::new(true),
            std::sync::Condvar::new(),
        )));
        let in_flight = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let hits_thread = Arc::clone(&hits);
        let hold_thread = hold.clone();
        let in_flight_thread = Arc::clone(&in_flight);
        let stop_thread = Arc::clone(&stop);
        std::thread::spawn(move || {
            while !stop_thread.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        count_post(
                            stream,
                            &hits_thread,
                            &in_flight_thread,
                            hold_thread.as_ref(),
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

    /// Returns once every request that reached the sink before this call is
    /// counted. The sink answers one connection at a time, in the order they
    /// came, so its answer here means that it is done with the earlier ones.
    /// Call it after the sending process exits.
    fn drain(&self) {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).expect("connect to the sink");
        stream
            .write_all(b"GET /drained HTTP/1.1\r\nContent-Length: 0\r\n\r\n")
            .expect("ask the sink");
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).expect("the sink answers");
        assert!(!answer.is_empty(), "the sink must answer");
    }

    fn dsn(&self) -> String {
        format!("http://public@127.0.0.1:{}/1", self.port)
    }

    fn hits(&self) -> usize {
        self.drain();
        self.hits.load(Ordering::Relaxed)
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

fn count_post(
    mut stream: TcpStream,
    hits: &AtomicUsize,
    in_flight: &AtomicUsize,
    hold: Option<&Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>>,
) {
    // macOS inherits the listener's nonblocking mode. Without a blocking read
    // the receiver can reply before the client sends its first byte.
    stream.set_nonblocking(false).expect("blocking reads");
    // Read the body by Content-Length: the client keeps the connection open
    // while it waits for a held response. One that exits closes it.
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
        in_flight.fetch_add(1, Ordering::Relaxed);
        hits.fetch_add(1, Ordering::Relaxed);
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
        in_flight.fetch_sub(1, Ordering::Relaxed);
    }
    let response = b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let _ = stream.write_all(response);
}

/// The CLI gives a request two seconds, then drops it, and a busy machine can
/// take longer. With this set it waits for the sink's answer, however late.
const WAIT_FOR_SENDS: (&str, &str) = ("SKILL_STUDIO_TELEMETRY_WAIT_FOR_SENDS", "1");

/// Turns a `watch` that never scans or never sends into a failure instead of a
/// hang. No passing test comes near it.
const HANG: Duration = Duration::from_mins(5);

/// A running `watch`. The test interrupts it once it has seen the scans it
/// needs, and a failed test kills it.
struct Watch {
    child: std::process::Child,
    scans: std::sync::mpsc::Receiver<()>,
}

impl Watch {
    fn start(home: &Path, dsn: &str) -> Self {
        let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_skill-studio"))
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", home)
            .env("SKILL_STUDIO_SENTRY_DSN", dsn)
            .env(WAIT_FOR_SENDS.0, WAIT_FOR_SENDS.1)
            .args(["watch", "--json", "--time"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("spawn watch");
        let stderr = child.stderr.take().expect("piped stderr");
        let (scan_done, scans) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if line.starts_with("scan ") && line.contains("....") {
                    let _ = scan_done.send(());
                }
            }
        });
        Self { child, scans }
    }

    /// `--time` prints one `scan .... N ms` line per finished scan. Fails when
    /// `watch` exits first.
    fn wait_for_scans(&self, count: usize) {
        for scan in 1..=count {
            assert!(
                self.scans.recv_timeout(HANG).is_ok(),
                "watch exited or hung before it finished scan {scan} of {count}"
            );
        }
    }

    fn wait_for_open_request(&mut self, sink: &Sink) {
        let started = std::time::Instant::now();
        while sink.in_flight.load(Ordering::Relaxed) == 0 {
            assert!(
                self.child.try_wait().expect("poll watch").is_none(),
                "watch exited before it opened a request"
            );
            assert!(started.elapsed() < HANG, "watch opened no request");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Ctrl-C, then waits until `watch` has sent what it still had to send.
    fn interrupt(mut self) {
        let sent = std::process::Command::new("/bin/kill")
            .args(["-INT", &self.child.id().to_string()])
            .status()
            .expect("interrupt watch");
        assert!(sent.success());
        let status = self.child.wait().expect("wait for watch");
        assert_eq!(status.code(), Some(130), "Ctrl-C ends watch with 130");
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn run(home: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_skill-studio"));
    command
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", home)
        .env(WAIT_FOR_SENDS.0, WAIT_FOR_SENDS.1)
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

    // The first scan opens the held request; the second queues behind it. Wait
    // for both so opt-out lands after an envelope is already queued.
    let mut watch = Watch::start(home, &dsn);
    watch.wait_for_open_request(&sink);
    let hits_while_held = sink.hits.load(Ordering::Relaxed);
    watch.wait_for_scans(2);
    // Same lease directory `telemetry off` uses when HOME is this fixture:
    // `~/.local/share/skill-studio/leases`.
    let leases = home.join(".local/share/skill-studio/leases");
    skill_studio_host::telemetry::save_telemetry_enabled(home, &leases, false)
        .expect("save telemetry off");
    sink.release_hold();

    // `watch` queues its closing trace after the opt-out, so that is held to it too.
    watch.interrupt();
    assert_eq!(
        sink.hits(),
        hits_while_held,
        "telemetry off must drop envelopes queued behind an in-flight request"
    );
}
