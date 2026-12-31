// ============================================================================
// PacksView - The Packs place: one row per source that ships installed
// skills, from the core's `pack_list`, grouped by the tool that installed it.
// Each change (add, update, remove) opens PackPlanDialog, which shows the plan
// before it runs anything. Adding skills from a repo goes through the Add
// Skill sheet, the one add flow.
// ============================================================================

import { useId, useState } from "react";
import type { ReactNode } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { distinctProjectNames } from "../../lib/skill-lifecycle-target";
import { invokeErrorMessage } from "../../lib/skill-command-error";
import { ChevronRight, Plus, RefreshCw } from "lucide-react";
import { Button, cn } from "@skill-studio/ui";
import type { Pack, PackReport } from "@skill-studio/lib";
import { PageSection } from "../Shell/PageSection";
import { PageShell } from "../Shell/PageShell";
import { ROW_CLASS } from "../SkillList/skill-row-format";
import { useLoad } from "../../hooks/useLoad";
import { useAppStore } from "../../store/appStore";
import type { PackIntent } from "../../store/appStore";
import { CopyTextButton } from "../ui/CopyTextButton";
import { ClippedTooltip } from "../ui/RichTooltip";
import { PackForkDialog } from "./PackForkDialog";
import { checkResult, plural } from "./pack-check-result";
import { PackPlanDialog } from "./PackPlanDialog";

type PackChoice = PackIntent | { kind: "choose-fork"; source: string };

/** Groups in page order: the tools Skill Studio runs first, then the ones that change elsewhere. */
const KIND_ORDER = ["skills_sh", "dotagents", "npm", "plugin"] satisfies Pack["kind"][];

const KIND_TITLE = {
  skills_sh: "skills.sh",
  dotagents: "dotagents",
  npm: "npm",
  plugin: "Plugins",
} satisfies Record<Pack["kind"], string>;

/** Why Skill Studio does not change this group's packs; absent when it does. */
const OWNER_NOTE = {
  skills_sh: null,
  dotagents: null,
  npm: "Update the npm package, then run npx skills sync",
  plugin: "The agent updates and removes these",
} satisfies Record<Pack["kind"], string | null>;

/** Source, details, actions: every row of a group shares the columns through `subgrid`. */
const PACK_LIST_GRID =
  "grid [grid-template-columns:minmax(13rem,1fr)_fit-content(14rem)_max-content] gap-x-4";
const PACK_ROW_GRID = "col-span-full grid-cols-subgrid px-3";

const isManagedElsewhere = (pack: Pack) => OWNER_NOTE[pack.kind] !== null;

/** The project folders a pack reaches, by name; empty when it is installed globally only. */
function projectNames(pack: Pack): string[] {
  return pack.scopes.flatMap((scope) =>
    scope.scope === "project" ? [scope.project.split("/").pop() ?? scope.project] : [],
  );
}

/** What the row says about the pack, from the structured report, never its one-line summary. */
function PackDetails({ pack }: { pack: Pack }) {
  const skillCount = new Set(pack.skills.map((skill) => skill.name)).size;
  const projects = projectNames(pack);
  const global = pack.scopes.some((scope) => scope.scope === "global");
  const where = projects.length === 0 ? null : [...(global ? ["Global"] : []), ...projects];
  const parts: ReactNode[] = [
    <span key="count" className="shrink-0">
      {plural(skillCount, "skill")}
    </span>,
  ];
  if (where) {
    parts.push(
      <ClippedTooltip key="where" content={where.join(", ")}>
        <span className="min-w-0 truncate">{where.join(", ")}</span>
      </ClippedTooltip>,
    );
  }
  if (pack.edited_count > 0) {
    parts.push(
      <span key="edited" className="shrink-0 text-warning">
        {pack.edited_count} edited
      </span>,
    );
  }
  const { remote } = pack;
  if (remote.state === "checked" && pack.behind_count > 0) {
    parts.push(
      <span key="behind" className="shrink-0 text-text-primary">
        {pack.behind_count} behind
      </span>,
    );
  } else if (remote.state === "pinned_to_commit") {
    parts.push(
      <span key="pinned" className="shrink-0">
        Pinned to a commit
      </span>,
    );
  } else if (remote.state === "failed") {
    parts.push(
      <ClippedTooltip key="failed" content={remote.reason}>
        <span className="min-w-0 truncate text-error">Check failed: {remote.reason}</span>
      </ClippedTooltip>,
    );
  }
  const { original } = pack;
  if (original) {
    parts.push(
      <ClippedTooltip key="moved" content={original.source} mono>
        <span className="min-w-0 truncate">Moved from {original.source}</span>
      </ClippedTooltip>,
    );
    if (original.remote.state === "failed") {
      parts.push(
        <ClippedTooltip key="original-failed" content={original.remote.reason}>
          <span className="min-w-0 truncate text-error">
            Original check failed: {original.remote.reason}
          </span>
        </ClippedTooltip>,
      );
    }
  }
  return (
    <span className="flex min-w-0 items-baseline gap-1.5 text-small text-text-secondary tabular-nums">
      {parts.flatMap((part, index) =>
        index === 0
          ? [part]
          : [
              <span
                key={`dot-${index}`}
                aria-hidden="true"
                className="shrink-0 text-text-quaternary"
              >
                ·
              </span>,
              part,
            ],
      )}
    </span>
  );
}

/** Row actions that only matter on the row in hand show on hover or keyboard focus. */
const REVEAL = "opacity-0 group-hover/row:opacity-100 group-focus-within/row:opacity-100";

function PackActions({ pack, onAct }: { pack: Pack; onAct: (intent: PackChoice) => void }) {
  if (isManagedElsewhere(pack)) {
    const command = pack.update_commands[0];
    return command ? (
      <span className={REVEAL}>
        <CopyTextButton
          text={command}
          label="Copy update command"
          variant="ghost"
          namesText
          className="-mr-2 rounded-sm px-2 text-text-secondary"
        />
      </span>
    ) : null;
  }
  const behind = pack.behind_count > 0;
  const target = `${pack.kind === "skills_sh" ? "skills.sh" : "dotagents"}:${pack.source}`;
  // Add runs the skills installer. It needs a clone address, whereas Update
  // and Remove select the installed row, including its host and pin.
  const addSource =
    pack.kind === "dotagents"
      ? shareSource(pack.git_url ?? "")?.replace(
          /^https:\/\/github\.com\/([^/]+\/[^/]+?)(?:\.git)?$/,
          "$1",
        )
      : pack.source;
  return (
    <>
      {addSource && pack.new_upstream.length > 0 && (
        <Button
          variant="outline"
          size="sm"
          className="rounded-sm px-2 text-text-secondary"
          onClick={() =>
            onAct({
              kind: "add",
              source: addSource,
              skills: pack.new_upstream,
              refPin: pack.ref_pin,
            })
          }
        >
          Add {pack.new_upstream.length} new
        </Button>
      )}
      {/* Update stays on screen only once a check shows the pack is behind; Update all covers the rest. */}
      <Button
        variant={behind ? "outline" : "ghost"}
        size="sm"
        className={`rounded-sm px-2 text-text-secondary ${behind ? "" : REVEAL}`}
        onClick={() => onAct({ kind: "update", source: pack.source, target })}
      >
        Update
      </Button>
      {pack.kind === "skills_sh" && (
        <Button
          variant="ghost"
          size="sm"
          className={`rounded-sm px-2 text-text-secondary ${REVEAL}`}
          onClick={() => onAct({ kind: "choose-fork", source: pack.source })}
        >
          Move to fork
        </Button>
      )}
      <Button
        variant="ghost"
        size="sm"
        className={`-mr-2 rounded-sm px-2 text-text-secondary ${REVEAL}`}
        onClick={() => onAct({ kind: "remove", source: pack.source, target })}
      >
        Remove
      </Button>
    </>
  );
}

/** Share remote locations without local paths, URL credentials or signed queries. */
function shareSource(source: string) {
  const prefix = source.startsWith("git:") ? "git:" : "";
  const remote = source.slice(prefix.length);
  if (/^[a-zA-Z0-9_-][a-zA-Z0-9_.-]*\/[a-zA-Z0-9_.-]+$/.test(remote)) return source;
  if (/^git@[a-zA-Z0-9.-]+:[^?#\s]+$/.test(remote)) return source;
  let url: URL;
  try {
    url = new URL(remote);
  } catch {
    return null;
  }
  if (!["https:", "http:", "ssh:"].includes(url.protocol) || !url.host) return null;
  url.username = url.protocol === "ssh:" && url.username === "git" ? "git" : "";
  url.password = "";
  url.search = "";
  url.hash = "";
  return prefix + url.href;
}

function packShare(pack: Pack) {
  if (pack.kind !== "dotagents") {
    return pack.install_command
      ? { label: "Copy install command", text: pack.install_command, details: null }
      : null;
  }
  // Only the core's verified host and repository are shareable. A Git
  // address may also contain credentials, signed queries or private paths.
  // The ref after the first @ can contain more, as the tag kit@1.2.0 does.
  const [source, ...ref] = pack.source.split("@");
  const pin = ref.length ? ref.join("@") : undefined;
  if (!pack.git_url || pin !== (pack.ref_pin ?? undefined) || pack.skills.every((s) => s.forked))
    return null;
  if (
    !/^[a-z0-9.-]+\.[a-z0-9-]+(?::[0-9]+)?(?:\/[a-zA-Z0-9][a-zA-Z0-9._-]*)+\/[a-zA-Z0-9._][a-zA-Z0-9._-]*$/.test(
      source,
    )
  )
    return null;
  if (pin && (!/^[a-zA-Z0-9._@-]+(?:\/[a-zA-Z0-9._@-]+)*$/.test(pin) || pin.includes("..")))
    return null;
  // Two plugins can supply the same skill. Collect their names before deduplicating.
  const plugins = [...new Set(pack.skills.flatMap((skill) => skill.plugin_name ?? []))].sort();
  const skills = [...new Set(pack.skills.map((skill) => skill.name))].sort();
  if ([...skills, ...plugins].some((name) => !/^[a-zA-Z0-9][a-zA-Z0-9._-]*$/.test(name)))
    return null;
  const details = {
    source,
    ref: pack.ref_pin ?? undefined,
    skills,
    plugins: plugins.length ? plugins : undefined,
  };
  return { label: "Copy pack details", text: JSON.stringify(details), details };
}

function PackRow({ pack, onAct }: { pack: Pack; onAct: (intent: PackChoice) => void }) {
  const share = packShare(pack);
  const [expanded, setExpanded] = useState(false);
  const previewId = useId();
  const preview = expanded && share?.details;
  const changes = pack.skills.filter((skill) => skill.invocation_change);
  const projects = distinctProjectNames(
    changes.flatMap(({ scope }) => (scope.scope === "project" ? [scope.project] : [])),
  );
  const subagents = pack.subagents_not_installed ?? [];
  const comparison = pack.original?.remote.state === "checked" ? pack.original : null;
  const changed =
    comparison && (comparison.differs.length > 0 || comparison.not_in_source.length > 0);
  return (
    <li
      className={cn(
        ROW_CLASS,
        PACK_ROW_GRID,
        (preview || changed || subagents.length > 0 || changes.length > 0) &&
          "h-auto min-h-8 gap-y-1 py-1",
      )}
      aria-label={pack.source}
    >
      {share?.details ? (
        <Button
          variant="ghost"
          size="sm"
          className="-mx-2 min-w-0 justify-start px-2 text-body font-normal text-text-primary"
          aria-label={`Preview pack details for ${pack.source}`}
          aria-expanded={expanded}
          aria-controls={expanded ? previewId : undefined}
          onClick={() => setExpanded((open) => !open)}
        >
          <ChevronRight aria-hidden className={cn("text-text-tertiary", expanded && "rotate-90")} />
          <span className="truncate">{pack.source}</span>
        </Button>
      ) : (
        <ClippedTooltip content={pack.source} mono>
          <span className="min-w-0 truncate text-body text-text-primary">{pack.source}</span>
        </ClippedTooltip>
      )}
      <PackDetails pack={pack} />
      <span className="flex items-center justify-end gap-1.5">
        {share && (
          <span className={REVEAL}>
            <CopyTextButton
              text={share.text}
              label={share.label}
              variant="ghost"
              className="rounded-sm px-2 text-text-secondary"
            />
          </span>
        )}
        <PackActions pack={pack} onAct={onAct} />
      </span>
      {preview && (
        <dl
          id={previewId}
          aria-label="Pack details to copy"
          className="col-span-full grid min-w-0 grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-1 pb-2 text-small wrap-anywhere text-text-primary select-text"
        >
          <dt className="text-text-secondary">Repository</dt>
          <dd>{preview.source}</dd>
          {preview.ref && (
            <>
              <dt className="text-text-secondary">Ref</dt>
              <dd>{preview.ref}</dd>
            </>
          )}
          <dt className="text-text-secondary">Skills</dt>
          <dd>{preview.skills.join(", ")}</dd>
          {preview.plugins && (
            <>
              <dt className="text-text-secondary">Plugins</dt>
              <dd>{preview.plugins.join(", ")}</dd>
            </>
          )}
        </dl>
      )}
      {changes.map(({ name, scope, invocation_change }) => (
        <span
          key={JSON.stringify([name, scope])}
          className="col-span-full break-words text-small text-warning"
        >
          {name}
          {pack.scopes.length > 1 &&
            ` · ${scope.scope === "global" ? "Global" : projects.get(scope.project)}`}{" "}
          · {invocation_change}
        </span>
      ))}
      {subagents.length > 0 && (
        <details className="col-span-full text-small text-text-secondary">
          <summary>{plural(subagents.length, "subagent")} outside the skills.sh install</summary>
          <p className="my-1">
            Look for <code>agents/&lt;name&gt;.md</code> in{" "}
            <code>{shareSource(pack.git_url ?? pack.source) ?? "this pack"}</code>
            {pack.ref_pin && (
              <>
                {" "}
                at <code>{pack.ref_pin}</code>
              </>
            )}
            . dotagents manages these subagents through <code>[[subagents]]</code> in{" "}
            <code>agents.toml</code>.
          </p>
          <ul aria-label="Subagents">
            {subagents.map((name) => (
              <li key={name}>{name}</li>
            ))}
          </ul>
        </details>
      )}
      {changed && (
        <details className="col-span-full text-small text-text-secondary">
          <summary>Differences from {comparison.source}</summary>
          {comparison.differs.length > 0 && (
            <p>Changed in the fork or original: {comparison.differs.join(", ")}</p>
          )}
          {comparison.not_in_source.length > 0 && (
            <p>Only in the original: {comparison.not_in_source.join(", ")}</p>
          )}
        </details>
      )}
    </li>
  );
}

type ListState =
  | { kind: "loading" }
  | { kind: "ready"; report: PackReport; remote: boolean }
  | { kind: "error"; message: string };

export function PacksView() {
  const listPacks = useAppStore((s) => s.listPacks);
  const addToast = useAppStore((s) => s.addToast);
  const openAddSkillSheet = useAppStore((s) => s.openAddSkillSheet);
  const addSheetOpen = useAppStore((s) => s.addSkillSheet.open);
  const [checking, setChecking] = useState(false);
  const [intent, setIntent] = useState<PackChoice | null>(null);
  // Stays on after the first "Check upstream", so later lists keep asking each source what is new.
  const [remote, setRemote] = useState(false);
  // Each result keeps whether it asked the sources, so the page states a check's result only
  // for a list that made one.
  const packList = useLoad(
    "packs",
    () => listPacks(remote).then((report) => ({ report, remote })),
    {
      onLoaded: () => setChecking(false),
      onFailed: () => setChecking(false),
    },
  );
  const list: ListState =
    packList.error !== null
      ? { kind: "error", message: packList.error }
      : packList.data
        ? { kind: "ready", ...packList.data }
        : { kind: "loading" };
  // The sheet may have added skills from a new source: list again once it closes.
  const [sheetWasOpen, setSheetWasOpen] = useState(addSheetOpen);
  if (sheetWasOpen !== addSheetOpen) {
    setSheetWasOpen(addSheetOpen);
    if (!addSheetOpen) packList.reload();
  }

  const selectProject = async () => {
    try {
      const project = await open({
        directory: true,
        multiple: false,
        title: "Restore project packs",
      });
      if (project) setIntent({ kind: "restore", project });
    } catch (error) {
      addToast({
        type: "error",
        title: "Couldn't open project folder",
        message: invokeErrorMessage(error),
      });
    }
  };

  const checkUpstream = () => {
    setChecking(true);
    setRemote(true);
    packList.reload();
  };

  const closeDialog = () => {
    setIntent(null);
    packList.reload();
  };

  const packs = list.kind === "ready" ? list.report.packs : [];
  const canUpdateAll = packs.some((pack) => !isManagedElsewhere(pack));
  const groups = KIND_ORDER.map((kind) => ({
    kind,
    packs: packs.filter((pack) => pack.kind === kind),
  })).filter((group) => group.packs.length > 0);

  return (
    <PageShell
      title="Packs"
      actions={
        <>
          {list.kind === "ready" && list.remote && !checking && (
            <span role="status" className="mr-1.5 text-small text-text-secondary tabular-nums">
              {checkResult(packs)}
            </span>
          )}
          {packs.length > 0 && (
            <>
              <Button
                variant="outline"
                size="sm"
                className="rounded-sm px-2 text-text-secondary"
                busy={checking}
                onClick={checkUpstream}
              >
                <RefreshCw size={12} />
                Check upstream
              </Button>
              <Button
                variant="outline"
                size="sm"
                className="rounded-sm px-2 text-text-secondary"
                disabled={!canUpdateAll}
                onClick={() => setIntent({ kind: "update", source: null })}
              >
                Update all
              </Button>
            </>
          )}
          <Button
            variant="outline"
            size="sm"
            className="rounded-sm px-2 text-text-secondary"
            onClick={selectProject}
          >
            Restore project packs
          </Button>
          <Button
            variant="outline"
            size="sm"
            className="rounded-sm px-2 text-text-secondary"
            onClick={() => openAddSkillSheet()}
          >
            <Plus size={12} />
            Add from a repo
          </Button>
        </>
      }
    >
      {list.kind === "loading" ? (
        <p className="m-0 text-small text-text-secondary">Loading packs…</p>
      ) : list.kind === "error" ? (
        <p role="alert" className="m-0 text-small text-error">
          Couldn't list packs: {list.message}
        </p>
      ) : packs.length === 0 ? (
        <p className="m-0 text-small text-text-secondary">
          No installed skill comes from a pack yet.
        </p>
      ) : (
        <div className="flex flex-col gap-8">
          {groups.map((group) => (
            <PageSection
              key={group.kind}
              title={
                <>
                  {KIND_TITLE[group.kind]}{" "}
                  <span className="ml-1 font-normal text-text-tertiary tabular-nums">
                    {group.packs.length}
                  </span>
                </>
              }
              meta={OWNER_NOTE[group.kind] ?? undefined}
            >
              <ul
                aria-label={KIND_TITLE[group.kind]}
                className={`m-0 list-none p-0 ${PACK_LIST_GRID}`}
              >
                {group.packs.map((pack) => (
                  <PackRow key={`${pack.kind}:${pack.source}`} pack={pack} onAct={setIntent} />
                ))}
              </ul>
            </PageSection>
          ))}
        </div>
      )}
      {intent?.kind === "choose-fork" ? (
        <PackForkDialog
          source={intent.source}
          onClose={() => setIntent(null)}
          onPlan={(to) => setIntent({ kind: "move", source: intent.source, to })}
        />
      ) : (
        intent && <PackPlanDialog intent={intent} onClose={closeDialog} checkedPacks={packs} />
      )}
    </PageShell>
  );
}
