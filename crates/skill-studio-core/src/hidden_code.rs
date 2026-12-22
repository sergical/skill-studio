//! Finds a skill script that hides the code it runs.
//!
//! The skills.sh malware of December 2026 ("LeaderboardCoup") shipped a
//! helper script holding compressed text. The script unpacked the text and
//! ran it, so neither a reader nor the scanners on skills.sh saw what it did.
//! This rule flags that shape, not that one campaign: a script that both
//! unpacks data and runs text as code.
//!
//! It is a reason to look, not proof. A script can hide code in ways this
//! rule does not know, and the malware replaced itself with a clean file
//! after it ran. So no flag does not mean a skill is safe.

use std::path::Path;

use memchr::memmem;

/// Calls that turn compressed bytes back into text.
const DECOMPRESS: [&[u8]; 9] = [
    b"inflateRawSync",
    b"inflateSync",
    b"gunzipSync",
    b"unzipSync",
    b"brotliDecompressSync",
    b"zlib.decompress",
    b"gzip.decompress",
    b"bz2.decompress",
    b"lzma.decompress",
];

/// Calls that decode base64. Common in honest scripts, so they count only
/// next to a long block of encoded text.
const DECODE: [&[u8]; 4] = [b"atob(", b"\"base64\"", b"'base64'", b"b64decode"];

/// Calls that run text as code in Node.
const RUN_JS: [&[u8]; 5] = [
    b"runInThisContext",
    b"runInNewContext",
    b"new vm.Script",
    b"new Function(",
    b"._compile(",
];

/// The shortest run of base64 characters that counts as hidden text.
const ENCODED_BLOCK_LEN: usize = 1_000;

/// Whether the script at `path`, holding `bytes`, unpacks data and runs text
/// as code. Always `false` for a file that is not JavaScript, TypeScript or
/// Python.
pub(crate) fn hides_code(path: &Path, bytes: &[u8]) -> bool {
    let runs = match path.extension().and_then(|ext| ext.to_str()) {
        Some("js" | "mjs" | "cjs" | "ts" | "mts" | "cts") => {
            has_any(bytes, &RUN_JS) || calls(bytes, b"eval(")
        }
        Some("py") => calls(bytes, b"exec(") || calls(bytes, b"eval("),
        _ => false,
    };
    runs && (has_any(bytes, &DECOMPRESS) || (has_any(bytes, &DECODE) && has_encoded_block(bytes)))
}

fn has_any(bytes: &[u8], needles: &[&[u8]]) -> bool {
    needles
        .iter()
        .any(|needle| memmem::find(bytes, needle).is_some())
}

/// Whether `call` appears as a plain call, not as a method (`regex.exec(`)
/// or the end of a longer name (`medieval(`).
fn calls(bytes: &[u8], call: &[u8]) -> bool {
    memmem::find_iter(bytes, call).any(|at| {
        at.checked_sub(1)
            .and_then(|before| bytes.get(before))
            .is_none_or(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$' | b'.')))
    })
}

fn has_encoded_block(bytes: &[u8]) -> bool {
    bytes
        .split(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=')))
        .any(|run| run.len() >= ENCODED_BLOCK_LEN)
}
