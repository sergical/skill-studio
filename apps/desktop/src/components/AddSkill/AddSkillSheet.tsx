// ============================================================================
// AddSkillSheet - Right-side sheet for adding a skill from a source string:
// parses the Source field live, lists the skill folders a GitHub source
// actually holds (one skill, or a picker for a folder of them), offers a
// Method and Destination controls, Universal visibility, and a
// Global/Project Scope. Submits to
// a background Add Skill operation (`start_add_skill_operation` /
// `start_add_skills_operation`) so `npx` never runs on the UI thread.
// The Paste tab (PasteSkillTab.tsx) makes a new skill from pasted text.
// ============================================================================

import { useEffect, useReducer, useRef, useState } from "react";
import type { Dispatch, RefObject } from "react";
import { Folder, FolderPlus } from "lucide-react";
import {
  Button,
  Drawer,
  DrawerContent,
  Input,
  Tabs,
  TabsContent,
  TabsList,
  TabsTrigger,
  ToggleGroup,
  ToggleGroupItem,
} from "@skill-studio/ui";
import { InstallHarnessSelector } from "../SkillStore/InstallHarnessSelector";
import { ProjectDirectorySelect } from "../SkillStore/ProjectDirectorySelect";
import { ScopeToggleGroup } from "../SkillStore/ScopeToggleGroup";
import { SkillStore } from "../SkillStore/SkillStore";
import { CheckboxControl } from "../ui/CheckboxControl";
import { availableAddSkillMethods, isAddSkillFormValid } from "./add-skill-form";
import { PasteSkillTab } from "./PasteSkillTab";
import { useAddMethodDefaults, useBrowseProjectFolder } from "./useAddSkillMachine";
import { TrustConfirmFooter } from "./TrustConfirmFooter";
import {
  applyAddSkillOperationEvent,
  listenForAddSkillOperation,
  useAddSkillListenerRef,
} from "../../hooks/useAddSkillOperation";
import { useClientIds } from "../../hooks/useClientRows";
import { singleSelectToggleValue } from "../../lib/single-select-toggle-group";
import { SkillCommandError } from "../../lib/skill-command-error";
import {
  addSkillFinishAction,
  addSkillOperationProgressCopy,
  addSkillOperationTerminalCopy,
  isAddSkillOperationCancellable,
  isAddSkillOperationTerminal,
  chosenInstallHarnesses,
  harnessesKeptWithoutUniversal,
  installDestinationError,
  installDestinationFields,
  offeredInstallHarnesses,
  parseSkillSource,
  shouldConsumeAddSkillOperation,
  toWireParsedSkillSource,
  universalLockReason,
} from "@skill-studio/lib";
import type { AddSkillOperationEvent, ParsedSkillSource } from "@skill-studio/lib";
import { useAppStore } from "../../store/appStore";
import { isInstalledIn, otherScopeNote } from "../../lib/skill-scope-model";
import type {
  AddMethod,
  AddMethodDefaults,
  AgentId,
  GithubSkillEntry,
  GithubSkillListing,
  InstalledSkill,
  InstallScope,
} from "@skill-studio/lib";

type InstallDestinationFields = ReturnType<typeof installDestinationFields>;

const SHEET_TAB_CLASS =
  "text-body font-medium text-text-tertiary after:bg-accent data-active:text-accent hover:text-text-secondary";

/** The field-group heading used above the Source, Skills, Method,
 * and Scope sections. */
const SECTION_LABEL_CLASS = "text-small font-medium text-text-secondary";

const ALL_METHODS = ["skills-sh", "dotagents", "copy"] as const satisfies AddMethod[];

const DOTAGENTS_HARNESS_REASON =
  "dotagents sets the folders itself, so you cannot change the agents for it.";

const METHOD_LABELS = {
  dotagents: "dotagents",
  "skills-sh": "skills.sh",
  copy: "Copy",
} satisfies Record<AddMethod, string>;

const METHOD_TOOLTIPS = {
  dotagents: "Tracked in agents.toml. Updates with dotagents.",
  "skills-sh": "Tracked in .skill-lock.json. Updates with skills.sh.",
  copy: "Not tracked, so it gets no updates.",
} satisfies Record<AddMethod, string>;

/** One-line parse feedback shown beneath the Source field. */
function parseSummary(parsed: ParsedSkillSource | { error: string }): string {
  if ("error" in parsed) return parsed.error;
  if (parsed.kind === "github") {
    const place = parsed.path ?? parsed.skillName;
    return `github · ${parsed.repo}${place ? ` · ${place}` : ""}`;
  }
  if (parsed.kind === "git") return `git · ${parsed.url}`;
  return `local · ${parsed.localPath}`;
}

/**
 * Every field on the sheet's manual-add form - reset together each time the
 * sheet opens (see the `reset` action), so a `useReducer` replaces what used
 * to be nine separate `useState` calls all cleared by the same effect.
 */
interface FormState {
  sheetTab: "manual" | "paste" | "browse";
  source: string;
  /** The name a plain git URL installs under - it has no repo listing to
   * infer one from, so the sheet asks for it directly (see `derive_name`
   * in skill_install.rs). Unused for every other source kind. */
  gitSkillName: string;
  methodChoice: AddMethod;
  /** The harnesses the user picked. `null` until they change one, so the
   * default follows `getAddMethodDefaults` when it answers late. */
  pickedHarnesses: AgentId[] | null;
  /** The Universal row's tick. Choosing skills.sh or dotagents sets it again. */
  universal: boolean;
  scope: InstallScope;
  projectPath: string | null;
  isSubmitting: boolean;
  submitError: string | null;
}

function initialFormState(): FormState {
  return {
    sheetTab: "manual",
    source: "",
    gitSkillName: "",
    methodChoice: "skills-sh",
    pickedHarnesses: null,
    universal: true,
    scope: "global",
    projectPath: null,
    isSubmitting: false,
    submitError: null,
  };
}

type FormAction =
  | { type: "reset"; prefill: string; projectPath: string | null }
  | { type: "set_tab"; tab: FormState["sheetTab"] }
  | { type: "set_source"; source: string }
  | { type: "set_git_skill_name"; name: string }
  | { type: "set_method"; method: AddMethod }
  | { type: "set_harnesses"; harnesses: AgentId[] }
  | { type: "set_universal"; universal: boolean; chosen: AgentId[] }
  | { type: "set_scope"; scope: InstallScope }
  | { type: "set_project_path"; path: string | null }
  | { type: "submit_start" }
  | { type: "submit_error"; error: string }
  | { type: "submit_end" };

function formReducer(state: FormState, action: FormAction): FormState {
  switch (action.type) {
    case "reset":
      return {
        ...initialFormState(),
        source: action.prefill,
        projectPath: action.projectPath,
      };
    case "set_tab":
      return { ...state, sheetTab: action.tab };
    case "set_source":
      return { ...state, source: action.source };
    case "set_git_skill_name":
      return { ...state, gitSkillName: action.name };
    case "set_method":
      return {
        ...state,
        methodChoice: action.method,
        universal:
          state.universal || action.method === "skills-sh" || action.method === "dotagents",
      };
    case "set_harnesses":
      return { ...state, pickedHarnesses: action.harnesses };
    case "set_universal":
      // A copy in each harness's own folder is the Copy method, and starts
      // from the user's own ticks, not the harnesses that only read the shared folder.
      return action.universal
        ? { ...state, universal: true }
        : {
            ...state,
            universal: false,
            methodChoice: "copy",
            pickedHarnesses: harnessesKeptWithoutUniversal(action.chosen),
          };
    case "set_scope":
      return { ...state, scope: action.scope };
    case "set_project_path":
      return { ...state, projectPath: action.path };
    case "submit_start":
      return { ...state, isSubmitting: true, submitError: null };
    case "submit_error":
      return { ...state, isSubmitting: false, submitError: action.error };
    case "submit_end":
      return { ...state, isSubmitting: false };
  }
}

/** Source field + live parse feedback. */
function SourceField({
  source,
  parsed,
  onChange,
  onEnter,
  inputRef,
}: {
  source: string;
  parsed: ParsedSkillSource | { error: string };
  onChange: (value: string) => void;
  onEnter: (event: React.KeyboardEvent<HTMLInputElement>) => void;
  inputRef: React.RefObject<HTMLInputElement | null>;
}) {
  // Parse errors stay neutral while the user is still typing; they turn red
  // only after the field loses focus, so a fresh sheet never opens "dirty".
  const [touched, setTouched] = useState(false);
  const showError = touched && source.trim().length > 0 && "error" in parsed;
  return (
    <div className="flex flex-col gap-2">
      <label htmlFor="add-skill-source" className={SECTION_LABEL_CLASS}>
        Source
      </label>
      <Input
        id="add-skill-source"
        ref={inputRef}
        type="text"
        className="h-(--control-height) rounded-sm border-border bg-bg-primary text-body text-text-primary focus-visible:border-border-focus focus-visible:ring-0"
        value={source}
        onChange={(e) => onChange(e.target.value)}
        onKeyDown={onEnter}
        onBlur={() => setTouched(true)}
        placeholder="owner/repo, a URL, or a local path"
        spellCheck={false}
        autoCorrect="off"
        autoCapitalize="off"
        aria-invalid={showError || undefined}
        aria-describedby="add-skill-source-summary"
      />
      <p
        id="add-skill-source-summary"
        className={`m-0 min-h-lh truncate text-small ${showError ? "text-error" : "text-text-tertiary"}`}
      >
        {source.trim() ? parseSummary(parsed) : null}
      </p>
    </div>
  );
}

/** A plain git URL has no repo listing to name itself from - `derive_name`
 * (skill_install.rs) refuses to install one without an explicit name, so
 * the sheet asks for it here instead of failing at submit. */
function GitSkillNameField({
  name,
  onChange,
  onEnter,
}: {
  name: string;
  onChange: (value: string) => void;
  onEnter: (event: React.KeyboardEvent<HTMLInputElement>) => void;
}) {
  const [touched, setTouched] = useState(false);
  const showError = touched && name.trim().length === 0;
  return (
    <div className="flex flex-col gap-2">
      <label htmlFor="add-skill-git-name" className={SECTION_LABEL_CLASS}>
        Skill name
      </label>
      <Input
        id="add-skill-git-name"
        type="text"
        className="h-(--control-height) rounded-sm border-border bg-bg-primary text-body text-text-primary focus-visible:border-border-focus focus-visible:ring-0"
        value={name}
        onChange={(e) => onChange(e.target.value)}
        onKeyDown={(event) => {
          if (event.key === "Enter" && !event.nativeEvent.isComposing) setTouched(true);
          onEnter(event);
        }}
        onBlur={() => setTouched(true)}
        placeholder="The folder name this skill installs under"
        aria-invalid={showError || undefined}
        aria-describedby={showError ? "add-skill-git-name-error" : undefined}
      />
      {showError && (
        <p id="add-skill-git-name-error" className="m-0 text-small text-error">
          A git source needs a skill name.
        </p>
      )}
    </div>
  );
}

// ============================================================================
// GitHub skill listing - which folders a source actually holds
// ============================================================================

/** How long after the last keystroke the listing request goes out. */
const LISTING_DEBOUNCE_MS = 400;

interface ListingState {
  status: "idle" | "loading" | "ready" | "error";
  listing: GithubSkillListing | null;
  error: string | null;
  /** The source is on the list of sources reported for malware: asking again changes nothing. */
  refused?: boolean;
}

interface ListingResult {
  requestKey: string;
  state: ListingState;
}

const IDLE_LISTING: ListingState = { status: "idle", listing: null, error: null };

/** The repo, path, and ref a GitHub source lists under, or `null` when the
 * source isn't one this sheet lists (a parse error, git, or local). */
function listingTarget(parsed: ParsedSkillSource | { error: string }) {
  if ("error" in parsed || parsed.kind !== "github" || !parsed.repo) return null;
  return { repo: parsed.repo, path: parsed.path, ref: parsed.ref };
}

/** The listing ternary chain from `useGithubSkillListing`, pulled out so the
 * hook body is one `useEffect` and a `useState` cluster instead of also
 * carrying this branch. */
function deriveListingState(
  key: string | null,
  repo: string | undefined,
  cached: GithubSkillListing | undefined,
  result: ListingResult | null,
  requestKey: string | null,
): ListingState {
  if (!key || !repo) return IDLE_LISTING;
  if (cached) return { status: "ready", listing: cached, error: null };
  if (result?.requestKey === requestKey) return result.state;
  return { status: "loading", listing: null, error: null };
}

/** The debounced fetch itself, pulled out of the `useEffect` below so the
 * effect only decides whether to fetch, not how. */
async function loadGithubListing(
  repo: string,
  path: string | undefined,
  ref: string | undefined,
  forceRefresh: boolean,
  key: string,
  requestKey: string,
  requestId: number,
  requestIdRef: RefObject<number>,
  setListingCache: (
    updater: (current: Map<string, GithubSkillListing>) => Map<string, GithubSkillListing>,
  ) => void,
  setResult: (value: ListingResult) => void,
): Promise<void> {
  try {
    const listing = await useAppStore.getState().listGithubSkills(repo, path, ref, forceRefresh);
    if (requestIdRef.current !== requestId) return;
    setListingCache((current) => new Map(current).set(key, listing));
    setResult({ requestKey, state: { status: "ready", listing, error: null } });
  } catch (err) {
    if (requestIdRef.current !== requestId) return;
    setResult({
      requestKey,
      state: {
        status: "error",
        listing: null,
        error: err instanceof Error ? err.message : "Could not reach GitHub",
        refused: err instanceof SkillCommandError && err.code === "reported_source",
      },
    });
  }
}

/**
 * Lists `parsed`'s skill folders once the source field settles, keeping the
 * result per repo/path/ref so retyping the same source costs nothing. A
 * newer request always wins: `requestId` invalidates whatever an older one
 * resolves with.
 */
function useGithubSkillListing(
  parsed: ParsedSkillSource | { error: string },
  enabled: boolean,
): ListingState & { retry: () => void } {
  const target = enabled ? listingTarget(parsed) : null;
  const repo = target?.repo;
  const path = target?.path;
  const ref = target?.ref;
  const key = target ? `${repo}|${path ?? ""}|${ref ?? ""}` : null;

  const [result, setResult] = useState<ListingResult | null>(null);
  const [retry, setRetry] = useState<{ key: string | null; count: number }>({
    key: null,
    count: 0,
  });
  const [listingCache, setListingCache] = useState(() => new Map<string, GithubSkillListing>());
  const requestIdRef = useRef(0);
  const forceRefresh = key !== null && retry.key === key;
  const requestKey = key ? `${key}|${forceRefresh ? `refresh ${retry.count}` : "cached"}` : null;
  const cached = key && !forceRefresh ? listingCache.get(key) : undefined;
  const state = deriveListingState(key, repo, cached, result, requestKey);

  useEffect(() => {
    if (!key || !repo || !requestKey || cached) return;
    const requestId = ++requestIdRef.current;
    const timer = setTimeout(() => {
      void loadGithubListing(
        repo,
        path,
        ref,
        forceRefresh,
        key,
        requestKey,
        requestId,
        requestIdRef,
        setListingCache,
        setResult,
      );
    }, LISTING_DEBOUNCE_MS);
    return () => clearTimeout(timer);
  }, [key, repo, path, ref, forceRefresh, requestKey, cached]);

  return { ...state, retry: () => setRetry(({ count }) => ({ key, count: count + 1 })) };
}

/** One picker row: name, then its repo-relative path as a caption. */
function SkillRow({ entry, trailing }: { entry: GithubSkillEntry; trailing?: string }) {
  const caption = trailing ?? (entry.path === entry.name ? null : entry.path || "repo root");
  return (
    <span className="flex min-w-0 flex-1 items-baseline gap-2">
      <span className="truncate text-body text-text-primary">{entry.name}</span>
      {caption && <span className="truncate text-caption text-text-tertiary">{caption}</span>}
    </span>
  );
}

/**
 * What a GitHub source resolves to, under the Source field: a skeleton while
 * the listing runs, a retryable error, one row for a single skill, or a
 * checkbox list with a select-all header for a folder of them.
 */
function GithubSkillPicker({
  state,
  selectedPaths,
  onSelectedPathsChange,
  isInstalled,
  missingSkill,
}: {
  state: ListingState & { retry: () => void };
  selectedPaths: string[];
  onSelectedPathsChange: (paths: string[]) => void;
  /** True for a skill already installed in the chosen scope: shown, never ticked. */
  isInstalled: (name: string) => boolean;
  /** The skill the source names, when no folder in the listing has that name. */
  missingSkill: string | null;
}) {
  if (state.status === "idle") return null;

  if (state.status === "loading") {
    return (
      <div className="flex flex-col gap-2">
        <span className={SECTION_LABEL_CLASS}>Skills</span>
        <div className="h-9 animate-pulse rounded-sm bg-bg-tertiary motion-reduce:animate-none" />
      </div>
    );
  }

  if (state.status === "error" || !state.listing) {
    return (
      <div className="flex flex-col gap-2">
        <span className={SECTION_LABEL_CLASS}>Skills</span>
        <p className="m-0 flex min-h-9 items-center gap-2 text-caption text-error" role="alert">
          {state.error ?? "Could not list this repo's skills"}
          {!state.refused && (
            <Button variant="link" className="h-auto p-0 text-caption" onClick={state.retry}>
              Retry
            </Button>
          )}
        </p>
      </div>
    );
  }

  const { skills, truncated } = state.listing;
  const installable = skills.filter((skill) => !isInstalled(skill.name));
  const installedCount = skills.length - installable.length;
  const selectedPathSet = new Set(selectedPaths);
  const allSelected =
    installable.length > 0 && installable.every((skill) => selectedPathSet.has(skill.path));

  return (
    <div className="flex flex-col gap-2">
      <span className={SECTION_LABEL_CLASS}>Skills</span>

      {skills.length === 0 && (
        <p className="m-0 flex h-9 items-center text-caption text-text-tertiary">
          No SKILL.md found in this repo or path.
        </p>
      )}

      {skills.length > 0 && missingSkill && (
        <p className="m-0 text-caption text-text-tertiary">
          No folder here is named {missingSkill}. Its folder can have another name.
        </p>
      )}

      {skills.length === 1 && (
        <div className="flex h-9 items-center gap-2">
          <Folder size={14} className="shrink-0 text-text-tertiary" />
          <SkillRow
            entry={skills[0]}
            trailing={isInstalled(skills[0].name) ? "Installed" : undefined}
          />
        </div>
      )}

      {skills.length > 1 && (
        <>
          <div className="flex h-9 items-center justify-between gap-2">
            <span className="text-caption text-text-tertiary">
              {skills.length} skills
              {installedCount > 0 && ` · ${installedCount} installed`}
            </span>
            <Button
              variant="link"
              className="h-auto p-0 text-caption font-medium"
              disabled={installable.length === 0}
              onClick={() =>
                onSelectedPathsChange(allSelected ? [] : installable.map((skill) => skill.path))
              }
            >
              {allSelected ? "Select none" : "Select all"}
            </Button>
          </div>
          <ul className="m-0 flex list-none flex-col p-0">
            {skills.map((skill) => {
              const installed = isInstalled(skill.name);
              return (
                <li key={skill.path} className="flex h-9 items-center gap-2">
                  <label className="flex min-w-0 flex-1 items-center gap-2">
                    <CheckboxControl
                      checked={!installed && selectedPathSet.has(skill.path)}
                      disabled={installed}
                      onCheckedChange={(checked) =>
                        onSelectedPathsChange(
                          checked
                            ? [...selectedPaths, skill.path]
                            : selectedPaths.filter((path) => path !== skill.path),
                        )
                      }
                    />
                    <SkillRow entry={skill} trailing={installed ? "Installed" : undefined} />
                  </label>
                </li>
              );
            })}
          </ul>
        </>
      )}

      {truncated && (
        <p className="m-0 text-caption text-text-tertiary">
          Large repo: showing the first {skills.length} skills GitHub returned
        </p>
      )}
    </div>
  );
}

/**
 * The Method segmented control - which choices are enabled comes from
 * `availableAddSkillMethods(parsed, defaults)`. `noMethodsAvailable` disables every
 * option (a parsed git source with dotagents missing, its only method);
 * `caption` always shows one line - either that unavailability explanation
 * or the picked method's own tooltip text.
 */
function MethodPicker({
  method,
  methods,
  noMethodsAvailable,
  caption,
  onChange,
}: {
  method: AddMethod;
  methods: AddMethod[];
  noMethodsAvailable: boolean;
  caption: string;
  onChange: (method: AddMethod) => void;
}) {
  const methodSet = new Set(methods);
  return (
    <div className="flex flex-col gap-2">
      {/* A heading for the method button group, not a form control's
          label - a `<label>` here would have no associated control. */}
      <span className={SECTION_LABEL_CLASS}>Method</span>
      <ToggleGroup
        variant="segmented"
        aria-label="Install method"
        value={[method]}
        onValueChange={(next) => singleSelectToggleValue<AddMethod>(next, onChange)}
      >
        {ALL_METHODS.map((m) => {
          const disabled = noMethodsAvailable || (methods.length > 0 && !methodSet.has(m));
          return (
            <ToggleGroupItem
              key={m}
              value={m}
              disabled={disabled}
              className="h-[26px] px-3 text-small"
            >
              {METHOD_LABELS[m]}
            </ToggleGroupItem>
          );
        })}
      </ToggleGroup>
      <p className="m-0 text-caption text-text-tertiary">{caption}</p>
    </div>
  );
}

/** Global/Project scope toggle, plus the project picker and "Choose Directory"/"Add" button. */
function ScopePicker({
  scope,
  projectPath,
  userAddedProjects,
  note,
  onScopeChange,
  onProjectPathChange,
  onBrowseProject,
}: {
  scope: InstallScope;
  /** Cross-scope notice: informs, never blocks the install. */
  note: string | null;
  projectPath: string | null;
  userAddedProjects: string[];
  onScopeChange: (scope: InstallScope) => void;
  onProjectPathChange: (path: string) => void;
  onBrowseProject: () => void;
}) {
  return (
    <div className="flex flex-col gap-2">
      {/* A heading for the scope button group, not a form control's
          label - a `<label>` here would have no associated control. */}
      <span className={SECTION_LABEL_CLASS}>Scope</span>
      <ScopeToggleGroup scope={scope} onScopeChange={onScopeChange} />
      {scope === "project" && (
        <div className="flex gap-2">
          {userAddedProjects.length > 0 && (
            <div className="flex-1">
              <ProjectDirectorySelect
                projects={userAddedProjects}
                value={projectPath ?? undefined}
                onChange={onProjectPathChange}
              />
            </div>
          )}
          <Button
            variant="outline"
            className="h-(--control-height) gap-2 rounded-md px-3.5 text-body font-medium"
            onClick={onBrowseProject}
          >
            <FolderPlus size={14} />
            {userAddedProjects.length === 0 ? "Choose directory" : "Add"}
          </Button>
        </div>
      )}
      {note && <p className="m-0 text-caption text-text-tertiary">{note}</p>}
    </div>
  );
}

function applyFinishAction(
  status: AddSkillOperationEvent,
  closeSheet: () => void,
  openSkill: (name: string) => void,
  addToast: ReturnType<typeof useAppStore.getState>["addToast"],
  dispatch: Dispatch<FormAction>,
) {
  const action = addSkillFinishAction(status);
  if (action.kind === "error") {
    dispatch({ type: "submit_error", error: action.error });
    return;
  }
  closeSheet();
  addToast({
    type: action.message ? "warning" : "success",
    title: action.title,
    message: action.message,
  });
  if (action.failedTitle) {
    addToast({
      type: "error",
      title: action.failedTitle,
      message: action.failedMessage,
    });
  }
  if (action.openName) openSkill(action.openName);
  dispatch({ type: "submit_end" });
}

/**
 * Owns `handleSubmit` and the derived `isValid` flag. Add Skill listens
 * first, then starts the background operation so queued progress shows
 * before any `npx` work.
 */
function useAddSkillSubmit(input: {
  parsed: ParsedSkillSource | { error: string };
  noMethodsAvailable: boolean;
  destination: InstallDestinationFields;
  scope: InstallScope;
  projectPath: string | null;
  githubEntries: GithubSkillEntry[] | null;
  dispatch: Dispatch<FormAction>;
  closeSheet: () => void;
  openSkill: (name: string) => void;
  addToast: ReturnType<typeof useAppStore.getState>["addToast"];
}) {
  const cancelAddSkillOperation = useAppStore((state) => state.cancelAddSkillOperation);
  const confirmAddSkillTrust = useAppStore((state) => state.confirmAddSkillTrust);
  const getAddSkillOperation = useAppStore((state) => state.getAddSkillOperation);
  const onAddSkillOperation = useAppStore((state) => state.onAddSkillOperation);
  const startAddSkillOperation = useAppStore((state) => state.startAddSkillOperation);
  const startAddSkillsOperation = useAppStore((state) => state.startAddSkillsOperation);
  const {
    parsed,
    noMethodsAvailable,
    destination,
    scope,
    projectPath,
    githubEntries,
    dispatch,
    closeSheet,
    openSkill,
    addToast,
  } = input;
  const [operation, setOperation] = useState<AddSkillOperationEvent | undefined>(undefined);
  const [trustBusy, setTrustBusy] = useState(false);
  const operationIdRef = useRef<string | undefined>(undefined);
  const consumedIdRef = useRef<string | undefined>(undefined);
  const unlistenRef = useAddSkillListenerRef();
  const isValid = isAddSkillFormValid({
    parsed,
    noMethodsAvailable,
    destination: destination.destination,
    agents: destination.agents,
    scope,
    projectPath,
    githubEntries,
  });

  useEffect(() => {
    if (!operation || !shouldConsumeAddSkillOperation(operation, consumedIdRef.current)) return;
    consumedIdRef.current = operation.operation_id;
    applyFinishAction(operation, closeSheet, openSkill, addToast, dispatch);
    operationIdRef.current = undefined;
  }, [addToast, closeSheet, dispatch, openSkill, operation]);

  const handleSubmit = async () => {
    if ("error" in parsed || !isValid || operationIdRef.current) return;
    dispatch({ type: "submit_start" });
    const projectArg = scope === "project" ? (projectPath ?? null) : null;
    try {
      const operationId = crypto.randomUUID();
      operationIdRef.current = operationId;
      consumedIdRef.current = undefined;
      setOperation({
        operation_id: operationId,
        sequence: 0,
        phase: "queued",
        message: "Waiting to add skill",
      });
      if (unlistenRef.current) unlistenRef.current();
      const unlisten = await listenForAddSkillOperation({
        isCancelled: () => false,
        listen: onAddSkillOperation,
        onEvent: (incoming) => {
          const trackedId = operationIdRef.current;
          setOperation((current) => applyAddSkillOperationEvent(current, incoming, trackedId));
        },
      });
      unlistenRef.current = unlisten;
      let queued: AddSkillOperationEvent;
      if (githubEntries) {
        queued = await startAddSkillsOperation(operationId, {
          source: toWireParsedSkillSource(parsed),
          skills: githubEntries,
          ...destination,
          scope,
          project_path: projectArg,
        });
      } else {
        queued = await startAddSkillOperation(operationId, {
          source: toWireParsedSkillSource(parsed),
          ...destination,
          scope,
          project_path: projectArg,
        });
      }
      setOperation((current) => applyAddSkillOperationEvent(current, queued, operationId));
      const snapshot = await getAddSkillOperation(operationId);
      setOperation((current) => applyAddSkillOperationEvent(current, snapshot, operationId));
    } catch (err) {
      if (unlistenRef.current) unlistenRef.current();
      unlistenRef.current = undefined;
      operationIdRef.current = undefined;
      const message = err instanceof Error ? err.message : "Unknown error";
      dispatch({ type: "submit_error", error: message });
    }
  };

  const handleCancelOperation = async () => {
    const operationId = operationIdRef.current;
    if (operationId && operation?.phase === "needs-trust") {
      unlistenRef.current?.();
      unlistenRef.current = undefined;
      operationIdRef.current = undefined;
      setOperation(undefined);
      dispatch({ type: "submit_end" });
      closeSheet();
      try {
        await cancelAddSkillOperation(operationId);
      } catch (error) {
        addToast({
          type: "error",
          title: "Could not decline repository trust",
          message: error instanceof Error ? error.message : "Unknown error",
        });
      }
      return;
    }
    if (!operationId || !operation || !isAddSkillOperationCancellable(operation.phase)) {
      closeSheet();
      return;
    }
    try {
      const next = await cancelAddSkillOperation(operationId);
      setOperation((current) => applyAddSkillOperationEvent(current, next, operationId));
    } catch (error) {
      dispatch({
        type: "submit_error",
        error: error instanceof Error ? error.message : "Could not cancel",
      });
    }
  };

  const handleTrustAndRetry = async () => {
    const operationId = operationIdRef.current;
    const identity = operation?.untrusted_source?.identity;
    if (!operationId || !identity || trustBusy) return;
    setTrustBusy(true);
    try {
      const retryOperationId = crypto.randomUUID();
      // The retry id is client-generated, so it is tracked before the await
      // below, not after: a terminal event for the retry op delivered while
      // this call is in flight would otherwise be dropped by the id filter
      // in the listener's `onEvent` (review round 3, N1).
      operationIdRef.current = retryOperationId;
      consumedIdRef.current = undefined;
      const retry = await confirmAddSkillTrust(operationId, retryOperationId, identity);
      setOperation(retry);
      const snapshot = await getAddSkillOperation(retry.operation_id);
      setOperation((current) => applyAddSkillOperationEvent(current, snapshot, retry.operation_id));
    } catch (error) {
      // The retry id tracked above (N1) is only valid once the confirm call
      // settles; a failed confirm leaves the paused operation as the real
      // one Trust and Decline must act on next.
      operationIdRef.current = operationId;
      dispatch({
        type: "submit_error",
        error: error instanceof Error ? error.message : "Trust confirmation failed",
      });
    }
    setTrustBusy(false);
  };

  return {
    isValid,
    handleSubmit,
    handleCancelOperation,
    handleTrustAndRetry,
    operation,
    trustBusy,
  };
}

/** The "Add by source" tab's form fields, everything below the Method picker. */
function ManualTabFields({
  method,
  scope,
  projectPath,
  userAddedProjects,
  submitError,
  dispatch,
  onBrowseProject,
  offeredHarnesses,
  chosenHarnesses,
  universal,
  universalLockedReason,
  destinationError,
  claudeReadsShared,
  scopeNote,
}: {
  method: AddMethod;
  scope: InstallScope;
  projectPath: string | null;
  userAddedProjects: string[];
  submitError: string | null;
  dispatch: Dispatch<FormAction>;
  onBrowseProject: () => void;
  offeredHarnesses: AgentId[];
  chosenHarnesses: AgentId[];
  universal: boolean;
  universalLockedReason: string | null;
  destinationError: string | null;
  claudeReadsShared: boolean;
  scopeNote: string | null;
}) {
  return (
    <>
      <ScopePicker
        scope={scope}
        projectPath={projectPath}
        userAddedProjects={userAddedProjects}
        note={scopeNote}
        onScopeChange={(next) => dispatch({ type: "set_scope", scope: next })}
        onProjectPathChange={(path) => dispatch({ type: "set_project_path", path })}
        onBrowseProject={onBrowseProject}
      />

      <InstallHarnessSelector
        offered={offeredHarnesses}
        chosen={chosenHarnesses}
        onChosenChange={(harnesses) => dispatch({ type: "set_harnesses", harnesses })}
        universal={universal}
        onUniversalChange={(next) =>
          dispatch({ type: "set_universal", universal: next, chosen: chosenHarnesses })
        }
        universalLockedReason={universalLockedReason}
        error={destinationError}
        claudeReadsShared={claudeReadsShared}
        scope={scope}
        lockedReason={method === "dotagents" ? DOTAGENTS_HARNESS_REASON : undefined}
        copyNote={false}
      />

      {submitError && (
        <p className="m-0 rounded-md bg-error-soft p-2.5 text-small text-error-text" role="alert">
          {submitError}
        </p>
      )}
    </>
  );
}

/** The normal Cancel/Submit footer, with its in-progress and terminal-failure copy. */
function SubmitFooter({
  submitLabel,
  isValid,
  isSubmitting,
  operation,
  onCancel,
  onSubmit,
}: {
  submitLabel: string;
  isValid: boolean;
  isSubmitting: boolean;
  operation: AddSkillOperationEvent | undefined;
  onCancel: () => void;
  onSubmit: () => void;
}) {
  const inProgress = isSubmitting && operation && !isAddSkillOperationTerminal(operation.phase);
  const terminalFailure =
    operation &&
    (operation.phase === "failed" ||
      operation.phase === "cancelled" ||
      operation.phase === "timed-out");
  return (
    <div className="flex flex-col gap-2 border-t border-border px-5 py-4">
      {inProgress && (
        <p className="m-0 text-caption text-text-tertiary">
          {addSkillOperationProgressCopy(operation)}
        </p>
      )}
      {terminalFailure && (
        <p
          role="alert"
          tabIndex={0}
          className="m-0 max-h-40 select-text overflow-y-auto break-words rounded-sm text-small text-error focus-visible:outline-2 focus-visible:outline-accent"
        >
          {addSkillOperationTerminalCopy(operation)}
        </p>
      )}
      <div className="flex justify-end gap-2">
        <Button
          variant="outline"
          className="h-(--control-height) rounded-md px-3.5 text-body font-medium"
          onClick={onCancel}
        >
          Cancel
        </Button>
        <Button
          className="h-(--control-height) rounded-md bg-accent-solid px-3.5 text-body font-medium text-text-on-accent hover:bg-accent-solid-hover"
          onClick={onSubmit}
          busy={inProgress}
          disabled={!isValid || isSubmitting}
        >
          {submitLabel}
        </Button>
      </div>
    </div>
  );
}

/** Cancel/submit footer, shown only on the "Add by source" tab. Picks
 * between the trust-confirmation footer and the normal one. */
function ManualTabFooter({
  submitLabel,
  isValid,
  isSubmitting,
  operation,
  trustBusy,
  onCancel,
  onSubmit,
  onTrustAndRetry,
}: {
  submitLabel: string;
  isValid: boolean;
  isSubmitting: boolean;
  operation: AddSkillOperationEvent | undefined;
  trustBusy: boolean;
  onCancel: () => void;
  onSubmit: () => void;
  onTrustAndRetry: () => void;
}) {
  if (operation?.phase === "needs-trust") {
    return (
      <TrustConfirmFooter
        untrustedIdentity={operation?.untrusted_source?.identity}
        trustBusy={trustBusy}
        onCancel={onCancel}
        onTrustAndRetry={onTrustAndRetry}
      />
    );
  }
  return (
    <SubmitFooter
      submitLabel={submitLabel}
      isValid={isValid}
      isSubmitting={isSubmitting}
      operation={operation}
      onCancel={onCancel}
      onSubmit={onSubmit}
    />
  );
}

/** Everything about the Method choice and the harness choice that's purely
 * derived from the form's own fields and the machine's `defaults` - pulled
 * out of `AddSkillSheet` so its body doesn't also carry this branch chain. */
function deriveMethodAndVisibility(
  source: string,
  methodChoice: AddMethod,
  pickedHarnesses: AgentId[] | null,
  universalChoice: boolean,
  shownHarnesses: string[] | undefined,
  defaults: AddMethodDefaults | null,
) {
  const parsed = parseSkillSource(source);
  const methods = availableAddSkillMethods(parsed, defaults);
  const noMethodsAvailable = !("error" in parsed) && methods.length === 0;

  // Keep the selected method valid as the source changes - e.g. switching
  // from a github source to a local path forces "Copy". Derived during
  // render instead of synced back with an effect, since `methods` is itself
  // derived from `source` and `defaults`; falling back to `methods[0]`
  // (each list's preferred choice, first) also re-defaults the method
  // whenever the source's kind changes out from under a user's own pick.
  const method = methods.length > 0 && !methods.includes(methodChoice) ? methods[0] : methodChoice;
  const methodCaption =
    !("error" in parsed) && parsed.kind === "git" && noMethodsAvailable
      ? "Git URLs need dotagents (not installed)"
      : METHOD_TOOLTIPS[method];

  const universalLockedReason = universalLockReason(methods);
  const universal = universalChoice || universalLockedReason !== null;
  const claudeReadsShared = defaults?.claude_reads_shared_folder ?? false;
  const offeredHarnesses = offeredInstallHarnesses(
    shownHarnesses ?? defaults?.installed_harnesses ?? [],
  );
  // dotagents keeps its own default: the user's pick does not reach it.
  const dotagentsOnShared = method === "dotagents" && universal;
  const chosenHarnesses = chosenInstallHarnesses(
    offeredHarnesses,
    dotagentsOnShared ? null : pickedHarnesses,
    claudeReadsShared,
    universal,
  );
  const destination = installDestinationFields({
    chosen: chosenHarnesses,
    method,
    universal,
  });
  const destinationError = installDestinationError(universal, chosenHarnesses);

  return {
    parsed,
    methods,
    noMethodsAvailable,
    method,
    methodCaption,
    claudeReadsShared,
    offeredHarnesses,
    chosenHarnesses,
    universal,
    universalLockedReason,
    destination,
    destinationError,
  };
}

/**
 * Resolves a GitHub source to the skill folders it actually holds, and owns
 * which of them are checked. Pulled out of `AddSkillSheet` since it bundles
 * its own `useState` (the checked paths) with the listing hook above it.
 */
function useAddSkillGithubSelection(
  parsed: ParsedSkillSource | { error: string },
  isInstalled: (name: string) => boolean,
) {
  const listingEnabled = !("error" in parsed) && parsed.kind === "github";
  const listingState = useGithubSkillListing(parsed, listingEnabled);
  const listedSkills = listingState.listing?.skills ?? [];

  const [selection, setSelection] = useState<{
    listing: GithubSkillListing | null;
    named: string | undefined;
    paths: string[];
  }>({ listing: null, named: undefined, paths: [] });
  // A skills.sh link or `owner/repo@skill` names one skill but not its folder. When no folder has
  // that name, nothing starts checked and the user picks from the list. A lone skill has no
  // checkbox, so it always starts checked.
  const named = "error" in parsed || parsed.path ? undefined : parsed.skillName;
  const isNamed = (skill: GithubSkillEntry) => skill.name.toLowerCase() === named?.toLowerCase();
  const startsChecked = (skill: GithubSkillEntry) =>
    !isInstalled(skill.name) && (!named || listedSkills.length === 1 || isNamed(skill));
  // Every new listing or named skill starts with each skill not installed yet checked, or only the
  // named one, without synchronizing derived state in an effect.
  const selectedPaths =
    selection.listing === listingState.listing && selection.named === named
      ? selection.paths
      : listedSkills.flatMap((skill) => (startsChecked(skill) ? [skill.path] : []));
  const selectedPathSet = new Set(selectedPaths);

  // An installed skill never installs, even when the scope changed after it was checked.
  const githubEntries = listingEnabled
    ? listedSkills.filter((skill) => selectedPathSet.has(skill.path) && !isInstalled(skill.name))
    : null;
  const listingBlocks = listingEnabled && listingState.status !== "ready";

  return {
    listingState,
    missingSkill: named && !listedSkills.some(isNamed) ? named : null,
    githubEntries,
    selectedPaths,
    setSelectedPaths: (paths: string[]) =>
      setSelection({ listing: listingState.listing, named, paths }),
    listingBlocks,
  };
}

export function AddSkillSheet({ skills }: { skills: readonly InstalledSkill[] }) {
  const { open: isOpen, prefill } = useAppStore((state) => state.addSkillSheet);
  const closeAddSkillSheet = useAppStore((state) => state.closeAddSkillSheet);
  const openSkill = useAppStore((state) => state.openSkill);
  const addToast = useAppStore((state) => state.addToast);
  const userAddedProjects = useAppStore((state) => state.userAddedProjects);

  const [form, dispatch] = useReducer(formReducer, undefined, initialFormState);
  const {
    sheetTab,
    source,
    gitSkillName,
    methodChoice,
    pickedHarnesses,
    universal: universalChoice,
    scope,
    projectPath,
    isSubmitting,
    submitError,
  } = form;

  const sourceInputRef = useRef<HTMLInputElement>(null);

  const shownHarnesses = useClientIds();

  // Only `isOpen`/`prefill` should re-run the reset below - a project added
  // while the sheet is already open shouldn't reset the form out from under
  // the user. Read through a ref instead of an exhaustive-deps suppression,
  // which the compiler treats as a rule violation and refuses to optimize.
  const userAddedProjectsRef = useRef(userAddedProjects);
  useEffect(() => {
    userAddedProjectsRef.current = userAddedProjects;
  });

  // Reset the form to its defaults, prefilled from the caller, each time the
  // sheet opens - a stale field from a previous open would be confusing.
  useEffect(() => {
    if (!isOpen) return;
    dispatch({
      type: "reset",
      prefill: prefill ?? "",
      projectPath: userAddedProjectsRef.current[0] ?? null,
    });
  }, [isOpen, prefill]);

  const defaults = useAddMethodDefaults(isOpen, scope === "project" ? projectPath : null);

  const closeSheet = () => {
    closeAddSkillSheet();
  };

  const {
    parsed,
    methods,
    noMethodsAvailable,
    method,
    methodCaption,
    claudeReadsShared,
    offeredHarnesses,
    chosenHarnesses,
    universal,
    universalLockedReason,
    destination,
    destinationError,
  } = deriveMethodAndVisibility(
    source,
    methodChoice,
    pickedHarnesses,
    universalChoice,
    shownHarnesses,
    defaults,
  );

  // A plain git URL has no repo listing to name itself from - fold the
  // sheet's own Skill name field into `parsed` here, once, so every
  // downstream user (the listing hook, the submit request) sees it the same
  // way it would if `parseSkillSource` had produced it.
  const submitParsed =
    !("error" in parsed) && parsed.kind === "git"
      ? { ...parsed, skillName: gitSkillName.trim() || undefined }
      : parsed;

  const isInstalled = (name: string) =>
    isInstalledIn(skills, name, scope, projectPath ?? undefined);
  const {
    listingState,
    missingSkill,
    githubEntries,
    selectedPaths,
    setSelectedPaths,
    listingBlocks,
  } = useAddSkillGithubSelection(submitParsed, isInstalled);

  const {
    isValid,
    handleSubmit,
    handleCancelOperation,
    handleTrustAndRetry,
    operation,
    trustBusy,
  } = useAddSkillSubmit({
    parsed: submitParsed,
    noMethodsAvailable,
    destination,
    scope,
    projectPath,
    githubEntries,
    dispatch,
    closeSheet,
    openSkill,
    addToast,
  });
  const singleName =
    "error" in submitParsed
      ? undefined
      : (submitParsed.skillName ?? submitParsed.localPath?.split("/").filter(Boolean).pop());
  const installNames = githubEntries
    ? githubEntries.map((entry) => entry.name)
    : singleName
      ? [singleName]
      : [];
  const scopeNote =
    installNames
      .map((name) => otherScopeNote(skills, name, scope, installNames.length > 1))
      .find((text) => text !== null) ?? null;
  const submitLabel =
    githubEntries && githubEntries.length > 1
      ? `Install ${githubEntries.length} skills`
      : "Add skill";

  const canSubmit = isValid && !listingBlocks && !isSubmitting;
  const submitOnEnter = (event: React.KeyboardEvent<HTMLInputElement>) => {
    if (event.key !== "Enter" || event.nativeEvent.isComposing || !canSubmit) return;
    event.preventDefault();
    void handleSubmit();
  };

  const handleBrowseProject = useBrowseProjectFolder((path) =>
    dispatch({ type: "set_project_path", path }),
  );

  return (
    <Drawer
      open={isOpen}
      onOpenChange={(open) => {
        if (
          !open &&
          !(isSubmitting && operation && isAddSkillOperationCancellable(operation.phase))
        ) {
          void handleCancelOperation();
        }
      }}
    >
      <DrawerContent
        side="right"
        className="w-[420px] bg-bg-secondary"
        aria-label="Add skill"
        initialFocus={sourceInputRef}
      >
        <div className="flex items-center justify-between border-b border-border px-5 py-4">
          <h3 className="m-0 text-balance text-emphasis font-semibold text-text-primary">
            Add skill
          </h3>
        </div>

        <Tabs
          value={sheetTab}
          onValueChange={(tab) => dispatch({ type: "set_tab", tab })}
          className="flex flex-1 flex-col gap-0 overflow-hidden"
        >
          <TabsList variant="line">
            <TabsTrigger value="manual" className={SHEET_TAB_CLASS}>
              Add by source
            </TabsTrigger>
            <TabsTrigger value="paste" className={SHEET_TAB_CLASS}>
              Paste
            </TabsTrigger>
            <TabsTrigger value="browse" className={SHEET_TAB_CLASS}>
              Browse skills.sh
            </TabsTrigger>
          </TabsList>

          <TabsContent value="browse" className="flex flex-1 overflow-hidden">
            <SkillStore />
          </TabsContent>

          <TabsContent value="paste" keepMounted className="flex flex-1 overflow-hidden">
            {/* A fresh draft each time the sheet opens, kept across tab switches. */}
            <PasteSkillTab
              key={isOpen ? "open" : "closed"}
              skills={skills}
              onCancel={closeSheet}
              onAdded={(name) => {
                closeSheet();
                openSkill(name);
              }}
            />
          </TabsContent>

          <TabsContent
            value="manual"
            className="flex flex-1 flex-col gap-5 overflow-y-scroll py-4 pl-5 gutter-pr-5"
          >
            <SourceField
              source={source}
              parsed={parsed}
              onChange={(value) => dispatch({ type: "set_source", source: value })}
              onEnter={submitOnEnter}
              inputRef={sourceInputRef}
            />

            {!("error" in parsed) && parsed.kind === "git" && (
              <GitSkillNameField
                name={gitSkillName}
                onChange={(value) => dispatch({ type: "set_git_skill_name", name: value })}
                onEnter={submitOnEnter}
              />
            )}

            <GithubSkillPicker
              state={listingState}
              selectedPaths={selectedPaths}
              onSelectedPathsChange={setSelectedPaths}
              isInstalled={isInstalled}
              missingSkill={missingSkill}
            />

            <MethodPicker
              method={method}
              methods={methods}
              noMethodsAvailable={noMethodsAvailable}
              caption={methodCaption}
              onChange={(m) => dispatch({ type: "set_method", method: m })}
            />

            <ManualTabFields
              method={method}
              scope={scope}
              projectPath={projectPath}
              userAddedProjects={userAddedProjects}
              submitError={
                operation &&
                (operation.phase === "failed" ||
                  operation.phase === "cancelled" ||
                  operation.phase === "timed-out")
                  ? null
                  : submitError
              }
              scopeNote={scopeNote}
              dispatch={dispatch}
              onBrowseProject={handleBrowseProject}
              offeredHarnesses={offeredHarnesses}
              chosenHarnesses={chosenHarnesses}
              universal={universal}
              universalLockedReason={universalLockedReason}
              destinationError={destinationError}
              claudeReadsShared={claudeReadsShared}
            />
          </TabsContent>
        </Tabs>

        {sheetTab === "manual" && (
          <ManualTabFooter
            submitLabel={submitLabel}
            isValid={isValid && !listingBlocks}
            isSubmitting={isSubmitting}
            operation={operation}
            trustBusy={trustBusy}
            onCancel={handleCancelOperation}
            onSubmit={handleSubmit}
            onTrustAndRetry={handleTrustAndRetry}
          />
        )}
      </DrawerContent>
    </Drawer>
  );
}
