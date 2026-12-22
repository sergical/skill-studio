// ============================================================================
// SkillListFilterBar - The Skills view's one filter row: scope, attention,
// harness, source, coverage toggle, and the result count. Filters live here,
// not in the sidebar - see the design rule in spec-ux-1.md section C.
// ============================================================================

import { useEffect, useRef } from "react";
import type { KeyboardEvent } from "react";
import { ClipboardList, ChevronDown, LayoutGrid, List, ListFilter, Search, X } from "lucide-react";
import { ask } from "@tauri-apps/plugin-dialog";
import { Button, Input, ToggleGroup, ToggleGroupItem } from "@skill-studio/ui";
import {
  ATTENTION_ANY_LABEL,
  ATTENTION_LABEL,
  ATTENTION_ORDER,
  agentDisplayName,
  HARNESS_CATALOG,
  deploymentDisplayName,
  harnessesPresent,
} from "@skill-studio/lib";
import { isProjectScope, type SkillListFilter } from "@skill-studio/lib";
import { shortProjectPath } from "@skill-studio/lib";
import type {
  AgentId,
  AttentionCounts,
  AttentionFilter,
  InstalledSkill,
  SkillSnapshot,
  SkillSourceKind,
} from "@skill-studio/lib";
import { SOURCE_KIND_LABELS } from "@skill-studio/lib";
import { HarnessIcon, harnessIdFromLabel } from "../ui/HarnessIcon";
import {
  MenuControl,
  MenuItem,
  MenuRadioGroup,
  MenuRadioItem,
  MenuSeparator,
  MenuSub,
} from "../ui/MenuControl";
import { SelectControl } from "../ui/SelectControl";
import { TooltipControl } from "../ui/TooltipControl";
import { SORT_ITEMS, isSortMode } from "../../lib/skill-list-sort";
import type { SortMode } from "../../lib/skill-list-sort";
import { singleSelectToggleValue } from "../../lib/single-select-toggle-group";
import { useAppStore } from "../../store/appStore";

// No "plugin" here: plugin-shipped skills have their own place (PluginSkillsView).
const SOURCE_KINDS: SkillSourceKind[] = ["dotagents", "skills-sh", "in-repo", "manual", "fork"];

const SOURCE_OPTIONS: { value: string; label: string }[] = [
  { value: "", label: "Any source" },
  ...SOURCE_KINDS.map((source) => ({ value: source, label: SOURCE_KIND_LABELS[source] })),
];

const INVOCATION_LABELS = {
  both: "You or the model",
  "model-only": "Model only",
  "user-only": "You only",
} as const satisfies Record<InstalledSkill["invocation"], string>;

const USAGE_LABELS = {
  "used-30d": "Used in 30 days",
  "unused-30d": "Not used in 30 days",
} as const satisfies Record<NonNullable<SkillListFilter["usage"]>, string>;

/** The project menu's two-line rows (name + full path) - `MenuItem`'s baked-in default is a single line. */
const MENU_RADIO_ITEM_CLASS =
  "flex h-auto flex-col items-start gap-0.5 rounded-sm px-2.5 py-1.5 text-body text-text-secondary data-highlighted:bg-bg-hover data-highlighted:text-text-primary";
/** The Scope group's project trigger sits after the ToggleGroup, styled the same as its items. */
const SEGMENTED_TRIGGER_CLASS =
  "inline-flex h-(--control-height) max-w-48 items-center gap-1 whitespace-nowrap @max-[44rem]:max-w-28 rounded-r-sm border-y border-r border-border bg-transparent px-3 text-body text-text-tertiary transition-colors duration-150 hover:bg-bg-hover hover:text-text-secondary aria-expanded:bg-bg-tertiary aria-expanded:text-text-primary";

interface SkillSearchProps {
  value: string;
  onChange: (query: string) => void;
  placeholder: string;
  className: string;
}

export function SkillSearch({ value, onChange, placeholder, className }: SkillSearchProps) {
  const searchInputRef = useRef<HTMLInputElement>(null);
  const searchFocusRequest = useAppStore((state) => state.skillSearchFocusRequest);
  useEffect(() => {
    if (searchFocusRequest > 0) searchInputRef.current?.focus();
  }, [searchFocusRequest]);

  function handleSearchKeyDown(e: KeyboardEvent<HTMLInputElement>) {
    if (e.key === "Escape") {
      onChange("");
      searchInputRef.current?.blur();
    }
  }

  return (
    <Input
      ref={searchInputRef}
      className={className}
      value={value}
      onChange={(e) => onChange(e.target.value)}
      onKeyDown={handleSearchKeyDown}
      placeholder={placeholder}
      aria-label="Filter skills"
    />
  );
}

interface SkillListFilterBarProps {
  filter: SkillListFilter;
  onChange: (filter: SkillListFilter) => void;
  projects: string[];
  onAddProject: () => void;
  /** Stops tracking `path` - "Stop tracking" on the project menu's row for the selected project. */
  onRemoveProject: (path: string) => void | Promise<void>;
  review?: { active: boolean; select: (active: boolean) => void };
  showCoverage: boolean;
  onToggleCoverage: (show: boolean) => void;
  resultCount: number;
  /** How many skills each attention pick lists under the other filters, for its menu item. */
  attentionCounts: AttentionCounts;
  /** Sort order, applied by `SkillListTable`. */
  sort: SortMode;
  onSortChange: (sort: SortMode) => void;
  /** For the harness chips - harnesses at least one deployment gives coverage for (see `harnessesPresent`). */
  snapshot: SkillSnapshot | undefined;
}

/** The project menu's basename label, e.g. "/Users/x/my-app" -> "my-app". */
function basename(path: string): string {
  return path.split("/").filter(Boolean).pop() ?? path;
}

/** The project scope button's label: the folder name of the selected project, else "Project". */
function projectScopeLabel(filter: SkillListFilter): string {
  if (!isProjectScope(filter.scope)) return "Project";
  return basename(filter.scope.project);
}

/** One removable chip in the active-filters row: a label and an "×" that clears that field. */
function ActiveChip({ label, onClear }: { label: string; onClear: () => void }) {
  return (
    <Button
      variant="ghost"
      size="xs"
      className="gap-1.5 rounded-sm bg-accent-soft px-2 text-text-secondary hover:bg-accent-softer"
      onClick={onClear}
    >
      {label}
      <X size={11} />
    </Button>
  );
}

/**
 * How many of `filter`'s optional fields are set, not counting the query -
 * the search box already shows the query, but every other active filter needs
 * a chip: invocation and usage are only ever set from Home and have no control of
 * their own in this bar.
 */
function activeFilterCount(filter: SkillListFilter): number {
  let count = filter.scope !== "all" ? 1 : 0;
  if (filter.harness) count += 1;
  if (filter.source) count += 1;
  if (filter.attention) count += 1;
  if (filter.issue) count += 1;
  if (filter.invocation) count += 1;
  if (filter.usage) count += 1;
  if (filter.usedBy) count += 1;
  if (filter.notUsedBy) count += 1;
  return count;
}

/** How many of the Filter menu's own fields are set, for its trigger badge. */
function filterMenuCount(filter: SkillListFilter): number {
  return [filter.attention, filter.harness, filter.source, filter.usedBy, filter.notUsedBy].filter(
    Boolean,
  ).length;
}

/** The attention filter's chip and menu label. */
function attentionLabel(attention: AttentionFilter): string {
  return attention === "any" ? ATTENTION_ANY_LABEL : ATTENTION_LABEL[attention];
}

/** The attention picks, most serious first, then all three together. */
const ATTENTION_OPTIONS: AttentionFilter[] = [...ATTENTION_ORDER, "any"];

/** The two picks by an agent's uses, in menu order. */
const USED_BY_FIELDS = [
  ["usedBy", "Used by"],
  ["notUsedBy", "Not used by"],
] as const;

/** The agents whose history holds a use, in catalog order: only they can be told apart by use. */
function agentsWithUses(snapshot: SkillSnapshot | undefined): AgentId[] {
  return HARNESS_CATALOG.flatMap(({ id }) =>
    snapshot?.invocations.some((stats) => (stats.by_harness_30_days[id] ?? 0) > 0) ? [id] : [],
  );
}

/** One menu item's label and the number of skills it lists, on the item's right edge. */
function CountedLabel({ label, count }: { label: string; count: number }) {
  return (
    <>
      {label}
      <span className="ml-auto pl-4 text-text-tertiary tabular-nums">{count}</span>
    </>
  );
}

export function SkillListFilterBar({
  filter,
  onChange,
  projects,
  onAddProject,
  onRemoveProject,
  review,
  showCoverage,
  onToggleCoverage,
  resultCount,
  attentionCounts,
  sort,
  onSortChange,
  snapshot,
}: SkillListFilterBarProps) {
  const usedAgents = agentsWithUses(snapshot);
  const harnesses = snapshot ? harnessesPresent(snapshot) : [];

  function setScope(scope: SkillListFilter["scope"]) {
    onChange({ ...filter, scope });
  }

  async function handleStopTracking(path: string) {
    const folder = basename(path);
    const confirmed = await ask(`Stop tracking ${folder}? Skills stay on disk.`, {
      title: "Stop tracking project",
      kind: "warning",
    });
    if (!confirmed) return;
    await onRemoveProject(path);
  }

  const selectedProject = isProjectScope(filter.scope) ? filter.scope.project : undefined;
  return (
    // At the narrowest window (900px) the search box shrinks, the project name truncates and the
    // count is read only by screen readers, so Sort and the view toggles stay on screen.
    <div className="@container flex w-full items-center gap-2">
      <div className="flex min-w-0 items-center gap-2">
        <div className="relative flex w-48 min-w-20 items-center text-text-tertiary">
          <Search size={12} className="pointer-events-none absolute left-2.5" />
          <SkillSearch
            className="h-(--control-height) w-full pr-2 pl-7"
            value={filter.query}
            onChange={(query) => onChange({ ...filter, query })}
            placeholder={review ? "Filter…" : "Filter skills…"}
          />
        </div>

        <div className="flex shrink-0" role="group" aria-label="Scope">
          <ToggleGroup
            variant="segmented"
            className="h-(--control-height) rounded-r-none"
            value={filter.scope === "all" || filter.scope === "global" ? [filter.scope] : []}
            onValueChange={(next) => singleSelectToggleValue<"all" | "global">(next, setScope)}
          >
            <ToggleGroupItem value="all" className="h-full px-2.5 text-body">
              All
            </ToggleGroupItem>
            <ToggleGroupItem value="global" className="h-full px-2.5 text-body">
              Global
            </ToggleGroupItem>
          </ToggleGroup>
          <MenuControl
            triggerClassName={SEGMENTED_TRIGGER_CLASS}
            triggerAriaLabel={`Project: ${projectScopeLabel(filter)}`}
            trigger={
              <>
                <span className="truncate">{projectScopeLabel(filter)}</span>
                <ChevronDown size={12} className="shrink-0" />
              </>
            }
          >
            {projects.length === 0 && (
              <p className="px-2.5 py-1.5 text-pretty text-small text-text-tertiary">
                No projects tracked yet
              </p>
            )}
            <MenuRadioGroup
              value={selectedProject ?? null}
              onValueChange={(value) => {
                // SAFETY: every MenuRadioItem in this group carries a string project path.
                setScope({ project: value as string });
              }}
            >
              {projects.map((path) => (
                <MenuRadioItem
                  key={path}
                  value={path}
                  closeOnClick
                  className={MENU_RADIO_ITEM_CLASS}
                >
                  <span className="truncate">{basename(path)}</span>
                  <span className="block text-caption text-text-tertiary">
                    {shortProjectPath(path)}
                  </span>
                </MenuRadioItem>
              ))}
            </MenuRadioGroup>
            {selectedProject && (
              <>
                <MenuSeparator />
                <MenuItem closeOnClick onClick={() => handleStopTracking(selectedProject)}>
                  Stop tracking {basename(selectedProject)}…
                </MenuItem>
              </>
            )}
            <MenuSeparator />
            <MenuItem closeOnClick onClick={onAddProject}>
              Add project…
            </MenuItem>
          </MenuControl>
        </div>

        <MenuControl
          triggerClassName="inline-flex h-(--control-height) cursor-pointer items-center gap-1.5 rounded-sm border border-border bg-transparent px-2.5 text-body text-text-tertiary transition-colors hover:bg-bg-hover hover:text-text-secondary"
          triggerAriaLabel={`Filter, ${filterMenuCount(filter)} active`}
          // Scaling this tall menu moves the last two agent filters under the pointer.
          popupClassName="animate-none!"
          trigger={
            <>
              <ListFilter size={13} />
              Filter
              {filterMenuCount(filter) > 0 && (
                <span className="rounded-full bg-accent-soft px-1.5 text-caption tabular-nums text-accent">
                  {filterMenuCount(filter)}
                </span>
              )}
            </>
          }
        >
          <p className="m-0 px-2.5 pt-1.5 pb-0.5 text-caption font-medium text-text-tertiary">
            Status
          </p>
          <MenuRadioGroup
            value={filter.attention ?? ""}
            onValueChange={(value) => {
              // SAFETY: every MenuRadioItem in this group carries "" (Any) or an AttentionFilter.
              onChange({ ...filter, attention: (value as AttentionFilter | "") || undefined });
            }}
          >
            <MenuRadioItem value="" closeOnClick>
              Any status
            </MenuRadioItem>
            {ATTENTION_OPTIONS.map((option) => (
              <MenuRadioItem key={option} value={option} closeOnClick>
                <CountedLabel label={attentionLabel(option)} count={attentionCounts[option]} />
              </MenuRadioItem>
            ))}
          </MenuRadioGroup>
          <MenuSeparator />
          {harnesses.length > 1 && (
            <>
              <p className="m-0 px-2.5 pt-1.5 pb-0.5 text-caption font-medium text-text-tertiary">
                Agent
              </p>
              <MenuRadioGroup
                value={filter.harness ?? ""}
                onValueChange={(value) => {
                  // SAFETY: every MenuRadioItem in this group carries a string - "" (Any) or a harness label.
                  onChange({ ...filter, harness: (value as string) || undefined });
                }}
              >
                <MenuRadioItem value="" closeOnClick>
                  Any agent
                </MenuRadioItem>
                {harnesses.map((harness) => {
                  const harnessId = harnessIdFromLabel(harness);
                  return (
                    <MenuRadioItem key={harness} value={harness} closeOnClick>
                      {harnessId && <HarnessIcon harness={harnessId} size={13} />}
                      {deploymentDisplayName(harness)}
                    </MenuRadioItem>
                  );
                })}
              </MenuRadioGroup>
              <MenuSeparator />
            </>
          )}
          <p className="m-0 px-2.5 pt-1.5 pb-0.5 text-caption font-medium text-text-tertiary">
            Source
          </p>
          <MenuRadioGroup
            value={filter.source ?? ""}
            onValueChange={(value) => {
              // SAFETY: every value here comes from SOURCE_OPTIONS - "" or a SkillSourceKind literal.
              onChange({
                ...filter,
                source: ((value as string) || undefined) as SkillSourceKind | undefined,
              });
            }}
          >
            {SOURCE_OPTIONS.map((option) => (
              <MenuRadioItem key={option.value} value={option.value} closeOnClick>
                {option.value === "" ? "Any source" : option.label}
              </MenuRadioItem>
            ))}
          </MenuRadioGroup>
          {usedAgents.length > 0 && (
            <>
              <MenuSeparator />
              {USED_BY_FIELDS.map(([field, label]) => {
                const picked = filter[field];
                return (
                  <MenuSub key={field} label={label} value={picked && agentDisplayName(picked)}>
                    <MenuRadioGroup
                      aria-label={label}
                      value={picked ?? ""}
                      onValueChange={(value) => {
                        // SAFETY: every MenuRadioItem in this group carries "" (Any) or an AgentId.
                        onChange({ ...filter, [field]: (value as AgentId | "") || undefined });
                      }}
                    >
                      <MenuRadioItem value="" closeOnClick>
                        Any agent
                      </MenuRadioItem>
                      {usedAgents.map((agent) => (
                        <MenuRadioItem key={agent} value={agent} closeOnClick>
                          <HarnessIcon harness={agent} size={13} />
                          {agentDisplayName(agent)}
                        </MenuRadioItem>
                      ))}
                    </MenuRadioGroup>
                  </MenuSub>
                );
              })}
            </>
          )}
        </MenuControl>
      </div>

      <div className="ml-auto flex items-center gap-2">
        <span
          role="status"
          className="whitespace-nowrap text-small tabular-nums text-text-tertiary @max-[44rem]:sr-only"
        >
          {resultCount} skill{resultCount !== 1 ? "s" : ""}
        </span>

        <SelectControl
          value={sort}
          onValueChange={(v) => {
            if (isSortMode(v)) onSortChange(v);
          }}
          items={SORT_ITEMS}
          ariaLabel="Sort"
          triggerPrefix="Sort:"
        />

        <SkillViewToggle
          review={review}
          showCoverage={showCoverage}
          onToggleCoverage={onToggleCoverage}
        />
      </div>
    </div>
  );
}

function SkillViewToggle({
  review,
  showCoverage,
  onToggleCoverage,
}: Pick<SkillListFilterBarProps, "review" | "showCoverage" | "onToggleCoverage">) {
  return (
    <ToggleGroup
      variant="segmented"
      className="h-(--control-height)"
      aria-label="View"
      value={[showCoverage ? "coverage" : review?.active ? "review" : "list"]}
      onValueChange={(next) =>
        singleSelectToggleValue<"list" | "coverage" | "review">(next, (selected) => {
          onToggleCoverage(selected === "coverage");
          review?.select(selected === "review");
        })
      }
    >
      {review && (
        <TooltipControl content="Review unused skills">
          <ToggleGroupItem
            value="review"
            className="h-full px-2.5"
            aria-label="Review unused skills"
          >
            <ClipboardList size={14} />
          </ToggleGroupItem>
        </TooltipControl>
      )}
      <TooltipControl content="List">
        <ToggleGroupItem value="list" className="h-full px-2.5" aria-label="List view">
          <List size={14} />
        </ToggleGroupItem>
      </TooltipControl>
      <TooltipControl content="Coverage matrix">
        <ToggleGroupItem
          value="coverage"
          className="h-full px-2.5"
          aria-label="Coverage matrix view"
        >
          <LayoutGrid size={14} />
        </ToggleGroupItem>
      </TooltipControl>
    </ToggleGroup>
  );
}

interface SkillListActiveFiltersProps {
  filter: SkillListFilter;
  onChange: (filter: SkillListFilter) => void;
  /** "Clear all" - must replace the whole filter, not merge a patch (a merge would keep the very fields being cleared). */
  onReset: () => void;
}

/**
 * The removable chip row for the Skills view's active filters. Rendered as
 * its own content row above the list (not inside the fixed-height toolbar)
 * so a wide set of active filters never clips against the toolbar's 40px
 * height.
 */
export function SkillListActiveFilters({ filter, onChange, onReset }: SkillListActiveFiltersProps) {
  const activeCount = activeFilterCount(filter);
  if (activeCount === 0) return null;

  return (
    <div className="flex flex-wrap items-center gap-1.5">
      {filter.scope !== "all" && (
        <ActiveChip
          label={
            filter.scope === "global"
              ? "Global"
              : filter.scope === "parked"
                ? "Parked"
                : projectScopeLabel(filter)
          }
          onClear={() => onChange({ ...filter, scope: "all" })}
        />
      )}
      {filter.harness && (
        <ActiveChip
          label={deploymentDisplayName(filter.harness)}
          onClear={() => onChange({ ...filter, harness: undefined })}
        />
      )}
      {filter.source && (
        <ActiveChip
          label={SOURCE_KIND_LABELS[filter.source]}
          onClear={() => onChange({ ...filter, source: undefined })}
        />
      )}
      {filter.attention && (
        <ActiveChip
          label={attentionLabel(filter.attention)}
          onClear={() => onChange({ ...filter, attention: undefined })}
        />
      )}
      {filter.issue && (
        <ActiveChip
          label={filter.issue}
          onClear={() => onChange({ ...filter, issue: undefined })}
        />
      )}
      {filter.invocation && (
        <ActiveChip
          label={INVOCATION_LABELS[filter.invocation]}
          onClear={() => onChange({ ...filter, invocation: undefined })}
        />
      )}
      {filter.usage && (
        <ActiveChip
          label={USAGE_LABELS[filter.usage]}
          onClear={() => onChange({ ...filter, usage: undefined })}
        />
      )}
      {USED_BY_FIELDS.map(([field, label]) => {
        const agent = filter[field];
        return (
          agent && (
            <ActiveChip
              key={field}
              label={`${label} ${agentDisplayName(agent)}`}
              onClear={() => onChange({ ...filter, [field]: undefined })}
            />
          )
        );
      })}
      <Button variant="ghost" size="xs" className="px-2 text-text-tertiary" onClick={onReset}>
        Clear all
      </Button>
    </div>
  );
}
