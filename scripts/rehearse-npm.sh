#!/usr/bin/env bash
# Rehearses the npm release of the CLI on this Mac, without publishing.
#
# Usage: scripts/rehearse-npm.sh <path to a built skill-studio binary> [release version]
#
# Copies the three packages under packages/npm to a temp dir, puts the binary
# into the platform package for this Mac's CPU, packs all three, checks that
# the packed binary keeps its exec bit, installs the platform and main
# tarballs into a temp prefix with a temp HOME, and runs
# `skill-studio --help` and an MCP handshake through the JS launcher. It also
# checks that SIGINT to the launcher stops the native `skill-studio mcp`
# child. Nothing touches the real HOME, ~/.npm or the global npm prefix.
set -euo pipefail

if [[ $# -lt 1 || $# -gt 2 ]]; then
  echo "usage: $0 <path to skill-studio binary> [release version]" >&2
  exit 1
fi

binary="$1"
if [[ ! -f "$binary" ]]; then
  echo "no file at $binary" >&2
  exit 1
fi

case "$(uname -m)" in
  arm64) platform="cli-darwin-arm64" ;;
  x86_64) platform="cli-darwin-x64" ;;
  *)
    echo "unsupported CPU $(uname -m); the CLI ships for arm64 and x86_64 Macs only" >&2
    exit 1
    ;;
esac

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

cp -R "$repo_root/packages/npm" "$work/src"
mkdir -p "$work/src/$platform/bin"
cp "$binary" "$work/src/$platform/bin/skill-studio"
chmod 755 "$work/src/$platform/bin/skill-studio"

runtime_node="$(node -p 'process.execPath')"
export PATH="$(dirname "$runtime_node"):$PATH"
export HOME="$work/home"
export npm_config_cache="$work/npm-cache"
export npm_config_prefix="$work/prefix"
export npm_config_update_notifier=false
mkdir -p "$HOME" "$work/packs"

if [[ $# -eq 2 ]]; then
  for package in cli-darwin-arm64 cli-darwin-x64 skill-studio; do
    node -e '
      const fs = require("node:fs");
      const [path, version] = process.argv.slice(1);
      const manifest = JSON.parse(fs.readFileSync(path, "utf8"));
      manifest.version = version;
      if (manifest.optionalDependencies) {
        manifest.optionalDependencies = Object.fromEntries(Object.keys(manifest.optionalDependencies).map(name => [name, version]));
      }
      fs.writeFileSync(path, JSON.stringify(manifest, null, 2) + "\n");
    ' "$work/src/$package/package.json" "$2"
  done
fi

for package in cli-darwin-arm64 cli-darwin-x64 skill-studio; do
  (cd "$work/packs" && npm pack "$work/src/$package" --silent > /dev/null)
done

platform_tgz="$(ls "$work/packs/skill-studio-$platform-"*.tgz)"
main_tgz="$(ls "$work/packs"/skill-studio-[0-9]*.tgz)"

check_executable() {
  local tgz="$1" path="$2" mode
  mode="$(tar -tvf "$tgz" "package/$path" | awk '{print $1}')"
  if [[ "$mode" != -rwx* ]]; then
    echo "FAIL: $path in $(basename "$tgz") has mode '$mode', expected -rwxr-xr-x" >&2
    exit 1
  fi
  echo "ok: $path in $(basename "$tgz") is $mode"
}
check_executable "$platform_tgz" bin/skill-studio
check_executable "$main_tgz" bin/skill-studio.js

# --omit=optional: the main package pins platform packages that are not on
# npm yet at this version. The platform tarball installs beside it in the
# global prefix, which is where the launcher's require.resolve finds it.
npm install --global --omit=optional --no-audit --no-fund --silent "$platform_tgz" "$main_tgz"

cli="$npm_config_prefix/bin/skill-studio"
python3 "$repo_root/scripts/verify/run.py" --cli-only --binary "$cli" \
  --path "$(dirname "$runtime_node"):/usr/bin:/bin" \
  --out "$repo_root/.gate/out/npm-smoke"
if ! "$cli" --help > "$work/help.txt"; then
  echo "FAIL: skill-studio --help exited with an error" >&2
  exit 1
fi
head -n 5 "$work/help.txt"
echo "ok: skill-studio --help ran through the npm launcher"

set +e
"$cli" no-such-command > /dev/null 2>&1
status=$?
set -e
if [[ $status -eq 0 ]]; then
  echo "FAIL: an unknown command exited 0; the launcher is not forwarding the exit code" >&2
  exit 1
fi
echo "ok: an unknown command exits $status through the launcher"

# MCP clients spawn the launcher, not the binary, and stop it with a signal,
# so the stdio pipe and the signal forwarding both need a real round trip.
node - "$cli" "$work" <<'JS'
"use strict";
const { spawn, execFileSync } = require("node:child_process");
const { closeSync, openSync } = require("node:fs");
const { constants } = require("node:os");
const { setTimeout: sleep } = require("node:timers/promises");
const [cli, work] = process.argv.slice(2);

function fail(message) {
  console.error(`FAIL: ${message}`);
  process.exit(1);
}

function startServer() {
  const proc = spawn(cli, ["mcp"], { stdio: ["pipe", "pipe", "inherit"] });
  const replies = new Map();
  const waiters = new Map();
  let pending = "";
  proc.stdout.on("data", (chunk) => {
    pending += chunk;
    let end;
    while ((end = pending.indexOf("\n")) >= 0) {
      const line = pending.slice(0, end).trim();
      pending = pending.slice(end + 1);
      if (!line) continue;
      const message = JSON.parse(line);
      replies.set(message.id, message);
      waiters.get(message.id)?.(message);
    }
  });
  const exited = new Promise((resolve) => proc.on("exit", (code, signal) => resolve({ code, signal })));
  return {
    proc,
    exited,
    send: (message) => proc.stdin.write(`${JSON.stringify(message)}\n`),
    reply: (id) =>
      replies.has(id)
        ? Promise.resolve(replies.get(id))
        : new Promise((resolve) => {
            waiters.set(id, resolve);
            setTimeout(() => fail(`no MCP reply to request ${id} within 10 s`), 10000).unref();
          }),
  };
}

const initialize = {
  jsonrpc: "2.0",
  id: 1,
  method: "initialize",
  params: { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "rehearse-npm", version: "0" } },
};

async function handshake() {
  const server = startServer();
  server.send(initialize);
  server.send({ jsonrpc: "2.0", method: "notifications/initialized" });
  server.send({ jsonrpc: "2.0", id: 2, method: "tools/list" });
  const name = (await server.reply(1)).result?.serverInfo?.name;
  if (name !== "skill-studio") fail(`initialize returned serverInfo.name ${JSON.stringify(name)}`);
  const tools = ((await server.reply(2)).result?.tools ?? []).map((tool) => tool.name);
  for (const expected of ["skill_usage", "park", "unpark"]) {
    if (!tools.includes(expected)) fail(`tools/list has no ${expected}: ${tools.join(", ")}`);
  }
  server.proc.stdin.end();
  const { code } = await server.exited;
  if (code !== 0) fail(`skill-studio mcp exited ${code} after stdin closed`);
  console.log(`ok: MCP handshake through the launcher lists ${tools.length} tools`);
}

async function sigint() {
  // Node destroys a child's stdin pipe when the child exits, so behind a pipe
  // the native server would read EOF and stop by itself even when the
  // launcher forwards nothing. A FIFO held open read-write never hits EOF.
  const fifo = `${work}/mcp-stdin`;
  execFileSync("mkfifo", [fifo]);
  const stdin = openSync(fifo, "r+");
  const launcher = spawn(cli, ["mcp"], { stdio: [stdin, "ignore", "inherit"] });
  const exited = new Promise((resolve) => launcher.on("exit", (code, signal) => resolve({ code, signal })));
  let child = 0;
  for (let attempt = 0; attempt < 50 && !child; attempt += 1) {
    await sleep(100);
    try {
      child = Number(execFileSync("pgrep", ["-P", String(launcher.pid)]).toString().split("\n")[0]);
    } catch {}
  }
  if (!child) fail("the launcher did not start the native skill-studio within 5 s");
  launcher.kill("SIGINT");
  const exit = await Promise.race([exited, sleep(5000).then(() => null)]);
  if (!exit) {
    launcher.kill("SIGKILL");
    fail("the launcher still runs 5 s after SIGINT");
  }
  await sleep(200);
  try {
    process.kill(child, 0);
    process.kill(child, "SIGKILL");
    fail(`the native child ${child} still runs after SIGINT to the launcher`);
  } catch (error) {
    if (error.code !== "ESRCH") throw error;
  }
  closeSync(stdin);
  const status = exit.signal ? 128 + constants.signals[exit.signal] : exit.code;
  if (status === 0) fail("the launcher exited 0 after SIGINT");
  console.log(`ok: SIGINT to the launcher stops skill-studio mcp (exit status ${status})`);
}

handshake()
  .then(sigint)
  .catch((error) => fail(error.message));
JS

# An npx start in the minutes after a release (#759): npm serves skill-studio
# before its binary package, skips the optional binary with no error, and npx
# keeps that install. The next start, once npm serves the binary, must repair
# the install and answer MCP. A local registry serves the packed tarballs and
# lists no binary version while $work/hide-binary exists. It sends npm's
# five-minute Cache-Control, so the repair also proves it skips npm's cached
# version list.
version="$(node -p 'require(process.argv[1]).version' "$work/src/skill-studio/package.json")"
touch "$work/hide-binary"
node - "$work" > "$work/registry.log" 2>&1 <<'JS' &
"use strict";
const crypto = require("node:crypto");
const fs = require("node:fs");
const http = require("node:http");
const path = require("node:path");
const work = process.argv[2];
const packages = new Map();
for (const dir of ["cli-darwin-arm64", "cli-darwin-x64", "skill-studio"]) {
  const manifest = JSON.parse(fs.readFileSync(path.join(work, "src", dir, "package.json"), "utf8"));
  const tgz = path.join(work, "packs", fs.readdirSync(path.join(work, "packs")).find((file) =>
    file.startsWith(`${manifest.name.replace("@", "").replace("/", "-")}-${manifest.version}`)));
  const bytes = fs.readFileSync(tgz);
  packages.set(manifest.name, { manifest, bytes });
}
const server = http.createServer((req, res) => {
  const url = decodeURIComponent(req.url);
  const tarball = url.match(/^\/tarballs\/(.+)\.tgz$/);
  if (tarball && packages.has(tarball[1])) {
    res.writeHead(200, { "content-type": "application/octet-stream" });
    return res.end(packages.get(tarball[1]).bytes);
  }
  const entry = packages.get(url.slice(1));
  if (!entry) {
    res.writeHead(404, { "content-type": "application/json" });
    return res.end("{}");
  }
  const { manifest, bytes } = entry;
  const hidden = manifest.name.startsWith("@skill-studio/cli-") && fs.existsSync(path.join(work, "hide-binary"));
  const dist = {
    tarball: `http://127.0.0.1:${server.address().port}/tarballs/${manifest.name}.tgz`,
    integrity: `sha512-${crypto.createHash("sha512").update(bytes).digest("base64")}`,
    shasum: crypto.createHash("sha1").update(bytes).digest("hex"),
  };
  const versions = hidden ? {} : { [manifest.version]: { ...manifest, dist } };
  res.writeHead(200, { "content-type": "application/json", "cache-control": "public, max-age=300" });
  res.end(JSON.stringify({ name: manifest.name, "dist-tags": hidden ? {} : { latest: manifest.version }, versions }));
});
server.listen(0, "127.0.0.1", () => fs.writeFileSync(path.join(work, "registry.port"), String(server.address().port)));
JS
registry_pid=$!
trap 'kill "$registry_pid" 2> /dev/null || true; rm -rf "$work"' EXIT
for _ in $(seq 50); do
  [[ -s "$work/registry.port" ]] && break
  sleep 0.1
done
registry="http://127.0.0.1:$(cat "$work/registry.port")/"

# The registries are set in the .npmrc of the project npx starts from, as a
# company mirror would be. npx passes `registry` on to the launcher but not
# `@skill-studio:registry`, and the user .npmrc points that scope at a dead
# registry. A repair that loses the project's choice fails instead of passing.
# npx starts in a workspace package folder of that project, where
# `npm config get` refuses to run without the project root.
mkdir -p "$work/project/packages/app"
printf 'registry=%s\n@skill-studio:registry=%s\n' "$registry" "$registry" > "$work/project/.npmrc"
echo '{"name":"project","private":true,"workspaces":["packages/*"]}' > "$work/project/package.json"
echo '{"name":"app","version":"0.0.0"}' > "$work/project/packages/app/package.json"
echo "@skill-studio:registry=http://127.0.0.1:9/" > "$work/dead-registry.npmrc"
npx_start() {
  local initialize='{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"rehearse-npm","version":"0"}}}'
  { echo "$initialize"; sleep 2; } |
    (cd "$work/project/packages/app" &&
      env -u NPM_CONFIG_REGISTRY -u npm_config_registry npm_config_userconfig="$work/dead-registry.npmrc" \
        npm_config_prefix="$work/npx-prefix" npx -y "skill-studio@$version" mcp 2> "$work/npx.stderr")
}

set +e
first="$(npx_start)"
status=$?
set -e
if [[ $status -ne 69 || "$first" == *'"name":"skill-studio"'* ]]; then
  echo "FAIL: a missing platform package must exit 69 with no MCP reply (exit $status)" >&2
  exit 1
fi
if ! grep -q "could not install @skill-studio/$platform@$version" "$work/npx.stderr"; then
  echo "FAIL: the first npx start did not say it could not install the binary:" >&2
  cat "$work/npx.stderr" >&2
  exit 1
fi
echo "ok: an npx start without the binary package says how to repair it"

rm "$work/hide-binary"
set +e
second="$(npx_start)"
status=$?
set -e
# Every stdout line must be a JSON-RPC message: the repair's npm output on
# stdout would break the client's MCP stream.
if [[ $status -ne 0 ]] || ! node -e '
  const lines = process.argv[1].split("\n").filter(Boolean);
  const messages = lines.map((line) => JSON.parse(line));
  const reply = messages.find((message) => message.id === 1);
  if (reply?.result?.serverInfo?.name !== "skill-studio") process.exit(1);
' "$second"; then
  echo "FAIL: the next npx start, once the registry serves the binary, did not exit 0 with only MCP on stdout and an initialize reply (exit $status):" >&2
  printf '%s\n' "$second" >&2
  cat "$work/npx.stderr" >&2
  exit 1
fi
echo "ok: the next npx start repairs the install and answers MCP initialize"

echo "Rehearsal passed for $platform."
