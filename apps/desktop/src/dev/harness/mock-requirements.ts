// ============================================================================
// Skill Studio - Dev Harness Requirements
// `?missing=node,git,gh,offline` answers `check_requirements` as a Mac without
// those tools (or without a network), with the core's own fix lines. With no
// parameter every requirement is ready.
// ============================================================================

import type { RequirementCheck } from "@skill-studio/lib";

const NODE_MISSING = "Node.js is not installed. Install it from nodejs.org, then try again.";
const GIT_MISSING =
  "Git is not installed. Install Apple's command line developer tools (run xcode-select --install in Terminal), then try again.";

export function mockRequirements(search: string): RequirementCheck[] {
  const missing = new Set(
    (new URLSearchParams(search).get("missing") ?? "").split(",").filter(Boolean),
  );
  const node: RequirementCheck = missing.has("node")
    ? { ...NODE, state: "missing", fix: NODE_MISSING }
    : { ...NODE, state: "ready", version: "22.11.0" };
  const git: RequirementCheck = missing.has("git")
    ? { ...GIT, state: "missing", fix: GIT_MISSING }
    : { ...GIT, state: "ready", version: "2.47.1" };
  const gh: RequirementCheck = missing.has("gh")
    ? { ...GH, state: "missing", fix: "Install it with brew install gh, then run gh auth login." }
    : { ...GH, state: "ready" };
  // Like the core: ready only when both npm and GitHub could be tried and answered.
  const network: RequirementCheck = missing.has("offline")
    ? {
        ...NETWORK,
        state: "unreachable",
        fix: "Could not reach npm or GitHub. Check your connection, or ask whoever runs your network to allow it.",
      }
    : missing.has("node") || missing.has("gh")
      ? { ...NETWORK, state: "not_checked" }
      : { ...NETWORK, state: "ready" };
  return [node, git, gh, network];
}

const NODE = {
  id: "node",
  label: "Node.js",
  needed_for: "Installing, updating and removing skills, and the MCP server",
} as const;
const GIT = {
  id: "git",
  label: "Git",
  needed_for: "Packs, and seeing what changed upstream",
} as const;
const GH = {
  id: "github_cli",
  label: "GitHub CLI (gh)",
  needed_for: "Update checks, and Fork and Pull upstream",
} as const;
const NETWORK = {
  id: "network",
  label: "Network access to npm and GitHub",
  needed_for: "Installs, update checks and the Skill Store",
} as const;
