//! Tells the Codex sessions that are already open to read `config.toml`
//! again, so a skill switch reaches them without a restart.
//!
//! Codex terminal sessions share one background server. It listens on a Unix
//! socket in the Codex home and speaks JSON messages over WebSocket. A
//! `config/batchWrite` with no edits and `reloadUserConfig` makes every open
//! session use the settings on disk from its next message. It adds nothing to
//! a conversation. Skill Studio never starts the server.

use std::io::{BufRead, BufReader, Error, ErrorKind, Read, Result, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use skill_studio_core::ports::CodexReload;

/// Most time a switch waits for Codex, from connecting to the last answer.
const TOTAL_LIMIT: Duration = Duration::from_secs(2);
/// Codex's answers here are under 1 KB. The server can also send this client
/// news about open sessions, which is larger.
const MESSAGE_LIMIT: u64 = 1024 * 1024;
const HANDSHAKE_LIMIT: u64 = 16 * 1024;

const FINAL: u8 = 0x80;
const MASKED: u8 = 0x80;
const CONTINUATION: u8 = 0;
const TEXT: u8 = 1;
const PING: u8 = 9;
const PONG: u8 = 10;

/// In place of a length: the length follows in 2 or in 8 bytes.
const LENGTH_IN_2_BYTES: u8 = 126;
const LENGTH_IN_8_BYTES: u8 = 127;

/// The shared server of the Codex sessions on this machine.
#[derive(Debug, Default, Clone, Copy)]
pub struct CodexSharedServer;

impl CodexReload for CodexSharedServer {
    fn reload_settings(&self, codex_home: &Path) -> bool {
        ask_to_reload(codex_home).is_ok()
    }
}

fn ask_to_reload(codex_home: &Path) -> Result<()> {
    let socket = codex_home.join("app-server-control/app-server-control.sock");
    let stream = UnixStream::connect(socket.canonicalize()?)?;
    let mut server = BufReader::new(TimedStream {
        stream,
        until: Instant::now() + TOTAL_LIMIT,
    });
    open_websocket(&mut server)?;
    let client = json!({ "name": "skill-studio", "version": env!("CARGO_PKG_VERSION") });
    request(
        &mut server,
        1,
        "initialize",
        &json!({ "clientInfo": client }),
    )?;
    send_json(&mut server, &json!({ "method": "initialized" }))?;
    request(
        &mut server,
        2,
        "config/batchWrite",
        &json!({ "edits": [], "reloadUserConfig": true }),
    )
}

/// A stream whose reads and writes all end at one point in time.
struct TimedStream {
    stream: UnixStream,
    until: Instant,
}

impl TimedStream {
    fn left(&self) -> Result<Duration> {
        self.until
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
            .ok_or_else(|| ErrorKind::TimedOut.into())
    }
}

impl Read for TimedStream {
    fn read(&mut self, buffer: &mut [u8]) -> Result<usize> {
        self.stream.set_read_timeout(Some(self.left()?))?;
        self.stream.read(buffer)
    }
}

impl Write for TimedStream {
    fn write(&mut self, bytes: &[u8]) -> Result<usize> {
        self.stream.set_write_timeout(Some(self.left()?))?;
        self.stream.write(bytes)
    }

    fn flush(&mut self) -> Result<()> {
        self.stream.flush()
    }
}

fn open_websocket(server: &mut BufReader<TimedStream>) -> Result<()> {
    // The key only stops web caches from replaying an answer. No cache sits
    // on a local socket, so a fixed key does.
    server.get_mut().write_all(
        b"GET / HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
          Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: c2tpbGwtc3R1ZGlvLWtleQ==\r\n\r\n",
    )?;
    let mut head = server.by_ref().take(HANDSHAKE_LIMIT);
    let mut status = String::new();
    head.read_line(&mut status)?;
    if status.split(' ').nth(1) != Some("101") {
        return Err(Error::other("Codex did not open a WebSocket"));
    }
    loop {
        let mut line = String::new();
        if head.read_line(&mut line)? == 0 {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        if line.trim_end().is_empty() {
            return Ok(());
        }
    }
}

/// Sends one request and waits for its answer. An error answer is an error.
fn request(
    server: &mut BufReader<TimedStream>,
    id: u64,
    method: &str,
    params: &Value,
) -> Result<()> {
    send_json(
        server,
        &json!({ "id": id, "method": method, "params": params }),
    )?;
    loop {
        let message: Value = serde_json::from_slice(&read_message(server)?)?;
        // The server's own requests carry ids too, and a `method`.
        if message["id"] == id && message.get("method").is_none() {
            return match message.get("result") {
                Some(_) => Ok(()),
                None => Err(Error::other(format!("Codex refused {method}"))),
            };
        }
    }
}

fn send_json(server: &mut BufReader<TimedStream>, message: &Value) -> Result<()> {
    send_frame(server, TEXT, message.to_string().as_bytes())
}

fn send_frame(server: &mut BufReader<TimedStream>, kind: u8, payload: &[u8]) -> Result<()> {
    let mut frame = vec![FINAL | kind];
    match u8::try_from(payload.len()) {
        Ok(short) if short < LENGTH_IN_2_BYTES => frame.push(MASKED | short),
        _ => {
            let long = u16::try_from(payload.len()).map_err(Error::other)?;
            frame.push(MASKED | LENGTH_IN_2_BYTES);
            frame.extend(long.to_be_bytes());
        }
    }
    // A client must mask its frames. The mask protects web proxies, so on a
    // local socket a mask of zeros, which leaves the bytes as they are, does.
    frame.extend([0; 4]);
    frame.extend(payload);
    server.get_mut().write_all(&frame)
}

/// The next text message, joined when it came in parts.
fn read_message(server: &mut BufReader<TimedStream>) -> Result<Vec<u8>> {
    let mut message = Vec::new();
    loop {
        let [first, second] = read_array(server)?;
        let length = match second {
            LENGTH_IN_2_BYTES => u64::from(u16::from_be_bytes(read_array(server)?)),
            LENGTH_IN_8_BYTES => u64::from_be_bytes(read_array(server)?),
            // A server never masks, so a masked length is refused here too.
            short => u64::from(short),
        };
        if second & MASKED != 0 || length > MESSAGE_LIMIT - message.len() as u64 {
            return Err(ErrorKind::InvalidData.into());
        }
        let mut payload = vec![0; length as usize];
        server.read_exact(&mut payload)?;
        match first & 0x0f {
            TEXT | CONTINUATION => {
                message.extend(payload);
                if first & FINAL != 0 {
                    return Ok(message);
                }
            }
            PING => send_frame(server, PONG, &payload)?,
            PONG => {}
            _ => return Err(ErrorKind::ConnectionAborted.into()),
        }
    }
}

fn read_array<const N: usize>(server: &mut BufReader<TimedStream>) -> Result<[u8; N]> {
    let mut bytes = [0; N];
    server.read_exact(&mut bytes)?;
    Ok(bytes)
}
