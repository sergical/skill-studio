"use strict";
// Regression for #851: when the optional platform package is missing, the
// launcher exits 69 instead of hanging or exiting 0.
const { spawnSync } = require("node:child_process");
const assert = require("node:assert/strict");
const path = require("node:path");
const { test } = require("node:test");

void test("the npm launcher exits 69 when the native binary is missing", () => {
  const launcher = path.join(__dirname, "skill-studio.js");
  const preload = path.join(__dirname, "force-missing-binary.cjs");
  const result = spawnSync(process.execPath, ["--require", preload, launcher, "--help"], {
    encoding: "utf8",
  });
  assert.equal(result.status, 69, result.stderr);
  // macOS has a pinned optional package ("could not find"); Linux has none ("there is no").
  assert.match(result.stderr, /(could not find|there is no) @skill-studio\/cli-/);
});
