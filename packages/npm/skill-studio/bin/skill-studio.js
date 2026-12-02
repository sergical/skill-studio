#!/usr/bin/env node
// Runs the native skill-studio binary from the platform package that npm
// installed through optionalDependencies (@skill-studio/cli-<os>-<arch>).
"use strict";

const { spawn, spawnSync } = require("node:child_process");
const fs = require("node:fs");
const { constants } = require("node:os");
const path = require("node:path");

const platformPackage = `@skill-studio/cli-${process.platform}-${process.arch}`;
const pinnedVersion = require("../package.json").optionalDependencies?.[platformPackage];

function resolveBinary() {
  try {
    return require.resolve(`${platformPackage}/bin/skill-studio`);
  } catch {
    return undefined;
  }
}

// The folder npx installed this package into, or undefined for any other
// install. npx keeps each install in <npm cache>/_npx/<hash>/node_modules.
function npxInstallFolder() {
  const nodeModules = path.resolve(__dirname, "..", "..");
  const installFolder = path.dirname(nodeModules);
  if (path.basename(nodeModules) !== "node_modules") return undefined;
  if (path.basename(path.dirname(installFolder)) !== "_npx") return undefined;
  return installFolder;
}

function npmCommand() {
  const execPath = process.env.npm_execpath;
  if (execPath && execPath.endsWith("npm-cli.js")) {
    return { command: process.execPath, args: [execPath] };
  }
  const besideNode = path.join(path.dirname(process.execPath), "npm");
  return { command: fs.existsSync(besideNode) ? besideNode : "npm", args: [] };
}

// npm run in the npx folder reads only the user and global .npmrc, not the
// .npmrc of the project npx started from, and npx passes on `registry` but not
// `@skill-studio:registry`. Read both as npm sees them here, so a project that
// sends npm through its own mirror keeps that mirror. `npm config get` refuses
// to run in an npm workspace folder, so it reads from the project root npx
// chose (npm_config_local_prefix).
// Returns undefined when npm cannot say, and the repair then does not run.
function registryFlags(npm) {
  const scopeRegistry = `${platformPackage.split("/")[0]}:registry`;
  const projectRoot = process.env.npm_config_local_prefix;
  const prefix = projectRoot ? ["--prefix", projectRoot] : [];
  const result = spawnSync(
    npm.command,
    [...npm.args, "config", "get", ...prefix, "registry", scopeRegistry],
    {
      cwd: process.cwd(),
      encoding: "utf8",
      stdio: ["ignore", "pipe", 2],
      timeout: 30_000,
    },
  );
  if (result.status !== 0) return undefined;
  const flags = [];
  for (const line of result.stdout.split("\n")) {
    const separator = line.indexOf("=");
    const value = line.slice(separator + 1).trim();
    if (separator > 0 && value && value !== "undefined") {
      flags.push(`--${line.slice(0, separator)}=${value}`);
    }
  }
  return flags.length > 0 ? flags : undefined;
}

// npm skips an optional dependency it cannot download, with no error, and npx
// then reuses that install on every start. This happens when a session starts
// in the minutes after a release, before npm serves the platform package.
// Install the missing package into the same npx folder, so the next start (or
// this one, once npm serves it) works without the user deleting a cache.
function repairNpxInstall(installFolder) {
  const npm = npmCommand();
  const registries = registryFlags(npm);
  if (!registries) return undefined;
  // stdout goes to stderr: `skill-studio mcp` speaks MCP on stdout.
  const result = spawnSync(
    npm.command,
    [
      ...npm.args,
      "install",
      "--no-save",
      "--no-audit",
      "--no-fund",
      "--include=optional",
      // npm caches a package's version list for minutes; a list cached
      // before the release would not have this version.
      "--prefer-online",
      ...registries,
      `${platformPackage}@${pinnedVersion}`,
    ],
    { cwd: installFolder, stdio: ["ignore", 2, 2], timeout: 120_000 },
  );
  return result.status === 0 ? resolveBinary() : undefined;
}

let binaryPath = resolveBinary();
const installFolder = npxInstallFolder();
if (!binaryPath && pinnedVersion && installFolder) {
  process.stderr.write(
    `skill-studio: ${platformPackage}@${pinnedVersion} is missing; installing it.\n`,
  );
  binaryPath = repairNpxInstall(installFolder);
}

if (!binaryPath) {
  if (!pinnedVersion) {
    process.stderr.write(
      `skill-studio: there is no ${platformPackage}.\n` +
        "skill-studio runs on macOS only, on Apple silicon (arm64) and Intel (x64) Macs.\n",
    );
  } else if (installFolder) {
    process.stderr.write(
      `skill-studio: could not install ${platformPackage}@${pinnedVersion}. ` +
        "If this version came out in the last few minutes, npm may not serve it yet; start skill-studio again in a few minutes.\n" +
        `To repair the install by hand, delete ${installFolder} and start skill-studio again.\n`,
    );
  } else {
    process.stderr.write(
      `skill-studio: could not find ${platformPackage}@${pinnedVersion}. ` +
        "Install skill-studio again without skipping optional packages:\n" +
        "  npm install -g skill-studio --include=optional\n",
    );
  }
  process.exit(69);
}

// Async spawn, not spawnSync: `skill-studio mcp` is a long-lived stdio server,
// and the launcher must stay responsive to forward signals to it.
const child = spawn(binaryPath, process.argv.slice(2), { stdio: "inherit" });

const forwardedSignals = ["SIGINT", "SIGTERM", "SIGHUP"];
for (const signal of forwardedSignals) {
  process.on(signal, () => child.kill(signal));
}

child.on("error", (error) => {
  process.stderr.write(`skill-studio: could not start ${binaryPath}: ${error.message}\n`);
  process.exit(69);
});

child.on("exit", (code, signal) => {
  if (signal) {
    // Die from the same signal so the caller sees the real cause. The
    // forwarding handlers must go first, or they would swallow it. Node
    // ignores some signals (SIGPIPE), so also set the shell's 128+N code.
    for (const forwarded of forwardedSignals) process.removeAllListeners(forwarded);
    process.exitCode = 128 + (constants.signals[signal] ?? 0);
    process.kill(process.pid, signal);
    return;
  }
  process.exit(code ?? 1);
});
