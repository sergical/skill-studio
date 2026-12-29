// ============================================================================
// Skill Studio - scanned-deployment
// Builds `Deployment` rows in the shapes the scanner produces, for tests and
// the dev harness. `candidateIdentity` mirrors the scanner's classification
// in crates/skill-studio-core/src/ops.rs (`process_entries`, `deployment_id`):
// the id, destination, and backing
// all follow from where the entry sits and how it reaches the Universal
// folder.
// ============================================================================

import { HARNESS_CATALOG } from "@skill-studio/lib";
import type { AgentMatrixLabel, Deployment, UpdateAllItem } from "@skill-studio/lib";

/** What core `ops.rs`'s `harness_slot` returns for each root label. */
const SLOT_FOR_ROOT_LABEL = new Map<string, string>([
  ...HARNESS_CATALOG.map(({ label, id }) => [label, id] as const),
  ["shared", "universal"],
  ["universal", "universal"],
  ["parked", "universal"],
]);

/** A harness root label, as the scanner writes it into `Deployment.agent`. */
type HarnessLabel = AgentMatrixLabel;

/** The identity inputs of one scanned entry - `DeploymentCandidate` in Rust. */
interface DeploymentCandidate {
  name: string;
  agent: string;
  scope: string;
  path: string;
  project_path?: string | null;
  is_symlink: boolean;
  symlink_target?: string | null;
  resolved_path?: string | null;
  shared_via_whole_dir_link: boolean;
}

type CandidateIdentity = Pick<Deployment, "id" | "destination" | "backing">;

function encodeIdPath(path: string): string {
  return path.replace(/%/g, "%25").replace(/\//g, "%2F");
}

function isUnderUniversalSkills(path: string): boolean {
  const parts = path.split("/").filter(Boolean);
  return parts.some((part, i) => part === ".agents" && parts[i + 1] === "skills");
}

function deploymentId(
  name: string,
  scope: string,
  destination: Deployment["destination"],
  slot: string,
  projectPath: string | null | undefined,
  lexicalEntry: string,
): string {
  const project = projectPath ? encodeIdPath(projectPath) : "-";
  return `dep:v1/${scope}/${slot}/${destination}/${name}/${project}/${encodeIdPath(lexicalEntry)}`;
}

/** The core scanner's id, destination and backing rules. */
function candidateIdentity(candidate: DeploymentCandidate): CandidateIdentity {
  const { name, agent, scope, path, project_path } = candidate;
  if (agent === "shared" || agent === "universal" || scope === "parked") {
    return {
      id: deploymentId(name, scope, "universal", "universal", project_path, path),
      destination: "universal",
      backing: { kind: "canonical" },
    };
  }
  const slot = SLOT_FOR_ROOT_LABEL.get(agent) ?? "other";
  const linked =
    candidate.shared_via_whole_dir_link ||
    (candidate.is_symlink &&
      candidate.symlink_target != null &&
      isUnderUniversalSkills(candidate.symlink_target));
  if (linked) {
    const canonicalPath = candidate.resolved_path ?? candidate.symlink_target ?? path;
    return {
      id: deploymentId(name, scope, "universal", slot, project_path, path),
      destination: "universal",
      backing: {
        kind: "linked-to",
        deployment_id: deploymentId(
          name,
          scope,
          "universal",
          "universal",
          project_path,
          canonicalPath,
        ),
      },
    };
  }
  return {
    id: deploymentId(name, scope, "per-harness", slot, project_path, path),
    destination: "per-harness",
    backing: { kind: "independent" },
  };
}

/** The skill name the scanner uses for an entry: its folder name. */
function entryName(path: string): string {
  return path.slice(path.lastIndexOf("/") + 1);
}

/** The owner id the scanner gives a skills.sh or dotagents copy: core `ops.rs` `owner_id`. */
export function scannerOwnerId(
  scope: string,
  projectPath: string | null | undefined,
  name: string,
): string {
  if (scope === "global") return `owner:v1/global/${name}`;
  return `owner:v1/project/${projectPath ? encodeIdPath(projectPath) : "-"}/${name}`;
}

/**
 * Why the desktop refuses to update `copy` of `skillName` for `ownerId`, or `null`: the owner id
 * must be the scanner's for this copy (`skill_ownership.rs` `parse_owner_id`), and the copy's id
 * must still encode its scope and destination (`skill_lifecycle.rs` `revalidate_deployment`).
 */
export function updateTargetRefusal(
  copy: Deployment,
  skillName: string,
  ownerId: string | null | undefined,
): NonNullable<UpdateAllItem["error"]> | null {
  if (!copy.id.startsWith("dep:v1/"))
    return { code: "stale_proposal", message: `Not a copy id: ${copy.id}`, path: null };
  // The scanner derives a copy's id from where it sits, so an id that names another project,
  // agent or folder can never reach the desktop.
  const scanned = candidateIdentity({ ...copy, name: entryName(copy.path) }).id;
  if (copy.id !== scanned)
    return {
      code: "stale_proposal",
      message: `Copy id drifted: expected ${scanned}, found ${copy.id}`,
      path: null,
    };
  const [idScope, , idDestination] = copy.id.slice("dep:v1/".length).split("/");
  if (idScope !== copy.scope) {
    return {
      code: "stale_proposal",
      message: `Copy scope drifted: id has ${idScope}, snapshot has ${copy.scope}`,
      path: null,
    };
  }
  if (idDestination !== copy.destination) {
    return {
      code: "stale_proposal",
      message: `Copy destination drifted: id has ${idDestination}, snapshot has ${copy.destination}`,
      path: null,
    };
  }
  if (ownerId != null && ownerId !== scannerOwnerId(copy.scope, copy.project_path, skillName)) {
    return {
      code: "ownership_changed",
      message: `Update refused: ${ownerId} is not the owner of ${copy.path}`,
      path: null,
    };
  }
  return null;
}

/** Fields that do not take part in identity, with the scanner's defaults. */
const ROW_DEFAULTS = {
  owner_kind: "manual",
  mutability: "mutable",
  symlink_is_broken: false,
  content_hash: "v1",
  disabled: false,
  disabled_by: null,
  codex_implicit_invocation: null,
  invocation: "both",
  spec_violations: [],
} satisfies Partial<Deployment>;

/** Core `ops_agent_off.rs` `turn_off_way` for the copy in an agent's own folder. */
function ownCopyTurnOffWay({ agent, scope }: Deployment): Deployment["turn_off_way"] {
  if (agent === "Codex") return "setting";
  const byName = ["Claude Code", "OpenCode", "pi", "Grok Build"].includes(agent);
  return byName && scope === "global" ? "setting" : "park";
}

/** Recomputes `id`, `destination`, `backing` and `turn_off_way` from the row's own fields. */
export function withScannerIdentity(deployment: Deployment): Deployment {
  const identity = candidateIdentity({ ...deployment, name: entryName(deployment.path) });
  const own =
    identity.destination === "per-harness" && !deployment.is_symlink && !deployment.plugin;
  return {
    ...deployment,
    ...identity,
    ...(own && { turn_off_way: ownCopyTurnOffWay(deployment) }),
  };
}

type RowFields = Partial<Omit<Deployment, "id" | "destination" | "backing">>;

function row(candidate: Omit<DeploymentCandidate, "name">, fields: RowFields): Deployment {
  return withScannerIdentity({
    id: "",
    destination: "universal",
    backing: { kind: "canonical" },
    ...ROW_DEFAULTS,
    ...candidate,
    ...fields,
  });
}

interface LayoutInput {
  /** The Universal folder entry, e.g. `/home/.agents/skills/find-bugs`. */
  universalPath: string;
  scope?: "global" | "project";
  project_path?: string | null;
}

/** The canonical folder in `.agents/skills`. */
export function universalDeployment(input: LayoutInput, fields: RowFields = {}): Deployment {
  return row(
    {
      agent: "shared",
      scope: input.scope ?? "global",
      path: input.universalPath,
      project_path: input.project_path ?? null,
      is_symlink: false,
      shared_via_whole_dir_link: false,
    },
    { owner_kind: "dotagents", ...fields },
  );
}

/** A per-skill link in a real harness folder: `<root>/<name> -> .agents/skills/<name>`. */
export function perSkillLinkDeployment(
  input: LayoutInput & { agent: HarnessLabel; path: string },
  fields: RowFields = {},
): Deployment {
  return row(
    {
      agent: input.agent,
      scope: input.scope ?? "global",
      path: input.path,
      project_path: input.project_path ?? null,
      is_symlink: true,
      symlink_target: input.universalPath,
      resolved_path: input.universalPath,
      shared_via_whole_dir_link: false,
    },
    fields,
  );
}

/** An entry read through a whole-folder link: `<root> -> .agents/skills`. */
export function wholeFolderDeployment(
  input: LayoutInput & { agent: HarnessLabel; path: string },
  fields: RowFields = {},
): Deployment {
  return row(
    {
      agent: input.agent,
      scope: input.scope ?? "global",
      path: input.path,
      project_path: input.project_path ?? null,
      is_symlink: false,
      resolved_path: input.universalPath,
      shared_via_whole_dir_link: true,
    },
    fields,
  );
}

/** A real folder of the harness's own, independent of the Universal folder. */
export function realCopyDeployment(
  input: {
    agent: HarnessLabel;
    path: string;
    scope?: "global" | "project";
    project_path?: string | null;
  },
  fields: RowFields = {},
): Deployment {
  return row(
    {
      agent: input.agent,
      scope: input.scope ?? "global",
      path: input.path,
      project_path: input.project_path ?? null,
      is_symlink: false,
      shared_via_whole_dir_link: false,
    },
    fields,
  );
}
