// ============================================================================
// SkillListTable - Searchable, sortable skill rows, rendered by SkillsView
// with whatever it has already filtered down (scope, harness, source,
// attention, issue)
// ============================================================================

import { useEffect, useRef, useState } from "react";
import type { CSSProperties } from "react";
import { defaultRangeExtractor } from "@tanstack/react-virtual";
import type { InstalledSkill, SkillAttention, SkillListFilterScope } from "@skill-studio/lib";
import { groupSkillRows, listItems } from "../../lib/skill-list-model";
import type { ListItem, SectionId } from "../../lib/skill-list-model";
import { useHeldLayout } from "../../lib/held-layout";
import type { SortMode } from "../../lib/skill-list-sort";
import { useActiveUpdateAll } from "../../hooks/skillBatchUpdates";
import { useListVirtualizer } from "../../hooks/useListVirtualizer";
import { useRowCursor, useRowCursorWindowEntry } from "../../hooks/useRowCursor";
import { RichTooltipScope } from "../ui/RichTooltip";
import { SkillListEmptyState } from "./SkillListEmptyState";
import { SkillListGroup } from "./SkillListGroup";
import { SkillListRow } from "./SkillListRow";
import { SkillListSelectionBar } from "./SkillListSelectionBar";
import { UpdateAllButton } from "./UpdateAllButton";
import { useSkillListAct } from "./useSkillListAct";
import { useSkillListScrollMargin } from "./useSkillListScrollMargin";
import { useSkillListSelection } from "./useSkillListSelection";
import { sortRows } from "./skill-row-format";
import { OPEN_ACTION, ROW_GROUP_LABEL, ROW_GROUP_ORDER, rowState } from "./skill-row-state";
import type { RowGroup } from "./skill-row-state";

const skillName = (skill: InstalledSkill) => skill.name;

/** Fixed row/header sizes for the virtualizer - `GroupHead`'s `h-7` and `ROW_CLASS`'s `h-8`, both
 * border-box so their border doesn't add to these. No `measureElement`: every row and header is
 * the same height. */
const HEADER_HEIGHT = 28;
const ROW_HEIGHT = 32;
/** Overscan past the visible range, in items. */
const OVERSCAN = 8;

const itemHeight = (item: ListItem) => (item.kind === "header" ? HEADER_HEIGHT : ROW_HEIGHT);

/** Where each group starts in the list and how tall it is, to size its container. */
function groupExtents(items: readonly ListItem[]) {
  const extents = new Map<RowGroup, { start: number; height: number }>();
  let start = 0;
  for (const item of items) {
    const extent = extents.get(item.group) ?? { start, height: 0 };
    extents.set(item.group, { ...extent, height: extent.height + itemHeight(item) });
    start += itemHeight(item);
  }
  return extents;
}

/** "+ 14 in Warnings": the skills Update all reaches that are listed in a worse group. */
function updatesElsewhere(
  updates: readonly InstalledSkill[],
  attention: ReadonlyMap<string, SkillAttention>,
): string[] {
  return (["broken", "warning"] as const).flatMap((category) => {
    const count = updates.filter(({ name }) => attention.get(name)?.category === category).length;
    return count > 0 ? [`+ ${count} in ${ROW_GROUP_LABEL[category]}`] : [];
  });
}

interface SkillListTableProps {
  scope: SkillListFilterScope;
  skills: InstalledSkill[];
  /** Each skill's uses in 30 days by the kept agents (`usesIn30DaysBySkill`), for the row count and the "Most used" sort. */
  usesBySkill: ReadonlyMap<string, number>;
  /** `attentionBySkill` over `skills`: which of Broken, Warnings and Updates each skill is in. */
  attention: ReadonlyMap<string, SkillAttention>;
  /** The skills Update all runs on: every one in the list's scope that has an update, also those
   * listed under Broken or Warnings. */
  updates: InstalledSkill[];
  /** The list is narrowed by a search or one category, so it starts with every row in view. */
  isNarrowed: boolean;
  /** Sort order - the Sort select lives in `SkillListFilterBar`; the search box there narrows `skills` before it reaches this table. It applies inside each state group, not across the whole list. */
  sort: SortMode;
  onSelectSkill: (name: string, deploymentPath?: string) => void;
  selectedSkillName?: string | null;
  /** The skill whose page Escape/back just closed, so the cursor returns to that row instead of
   * resetting to the first one. */
  initialCursorSkillName?: string | null;
  /** Whether Skills is the view on screen right now - `false` while it's kept mounted but hidden
   * behind an open skill's page, so its window-level j/k/arrow shortcuts don't fire for a list the
   * user can't see. */
  active: boolean;
  /** Resolves which deployment a row's click should open in the detail drawer, when the caller knows it. */
  deploymentPathForSkill?: (skill: InstalledSkill) => string | undefined;
  /** False when the caller's underlying list (before any filter) is empty, for the right empty state. */
  hasAnySkills?: boolean;
  /** Resets the caller's filter, for the "No skills match" empty state. */
  onClearFilters?: () => void;
  /** Opens the add-skill sheet, for the "You haven't added a skill yet" empty state. */
  onAddSkill?: () => void;
  /** Changes when the caller's filter changes: the list then lays out fresh, dropping the rows
   * an action held in place. */
  resetKey?: string;
  /** Finds a skill outside `skills`, so a row an action took out of the caller's filter (an update
   * under "Update available") stays in its slot with fresh data until the filter changes. */
  latestSkill?: (name: string) => InstalledSkill | undefined;
  /** The skill with every copy, plugin copies too, for the row's agent icons: an agent that
   * loads a plugin copy reads the skill even when the row lists only the user's own copies. */
  readerSkill?: (name: string) => InstalledSkill | undefined;
}

/**
 * A grid of skill rows split into sticky-headed state groups (Broken,
 * Warnings, Updates, all others, Parked), most serious first. Checking a row's slot selects it - no separate
 * selection mode - and the selection bar shows once anything is checked.
 */
export function SkillListTable({
  scope,
  skills,
  usesBySkill,
  attention,
  updates,
  isNarrowed,
  sort,
  onSelectSkill,
  selectedSkillName: selectedSkillNameProp,
  initialCursorSkillName: initialCursorSkillNameProp,
  active,
  deploymentPathForSkill,
  hasAnySkills: hasAnySkillsProp,
  onClearFilters,
  onAddSkill,
  resetKey = "",
  latestSkill,
  readerSkill,
}: SkillListTableProps) {
  const selectedSkillName = selectedSkillNameProp ?? null;
  const initialCursorSkillName = initialCursorSkillNameProp ?? null;
  const hasAnySkills = hasAnySkillsProp ?? true;
  /** The groups and folds the person opened or closed. */
  const [choices, setChoices] = useState<ReadonlyMap<SectionId, boolean>>(() => new Map());
  /** The roving cursor's key, mirrored here so the virtualizer's `rangeExtractor` (a plain
   * callback, not part of render) can always keep that row's item in range without depending on
   * `useRowCursor`'s return value before it exists. */
  const cursorKeyRef = useRef<string | null>(null);

  /** The deployment path this row's selection checkbox stands for - the skill's first copy, so it
   * stays put when the copy the row opens changes with a rescan. */
  const rowPath = (skill: InstalledSkill): string | undefined => skill.deployments[0]?.path;

  const grouped = groupSkillRows(skills, sort, usesBySkill, attention);
  const buckets = useHeldLayout(grouped, skillName, skillName, `${sort}\n${resetKey}`, latestSkill);
  const rows = ROW_GROUP_ORDER.flatMap((group) => buckets[group]);
  const items = listItems(buckets, attention, choices, isNarrowed, updates.length > 0);
  const extents = groupExtents(items);
  /** Row keys `useRowCursor` navigates, in rendered order - a closed group's rows drop out. */
  const visibleKeys = items.flatMap((item) => (item.kind === "row" ? [item.skill.name] : []));

  const { selectedPaths, selectSkills, clearSkillSelection, handleRowCheckboxClick } =
    useSkillListSelection(rows, rowPath);
  const { handleAct, dialog: updateDialog } = useSkillListAct(
    onSelectSkill,
    deploymentPathForSkill,
  );
  const { scrollElement, scrollMargin, setGridElement } = useSkillListScrollMargin();
  const updateAll = useActiveUpdateAll();

  const { virtualizer, virtualItems } = useListVirtualizer({
    count: items.length,
    getScrollElement: () => scrollElement,
    estimateSize: (index) => itemHeight(items[index]),
    overscan: OVERSCAN,
    scrollMargin,
    // Keeps a row scrolled to (Home/End, j/k past the rendered range) from surfacing under its
    // group's sticky header.
    scrollPaddingStart: HEADER_HEIGHT,
    // The roving cursor row is always in the range, mounted, so a Tab into the grid always lands
    // on it - `cursorKeyRef` (not `useRowCursor`'s return) since this callback outlives any one
    // render and `useRowCursor` itself isn't in scope yet at this point.
    rangeExtractor: (range) => {
      // Every fold line too: ArrowLeft in a fold closes it and moves focus to its line.
      const kept = items.flatMap((item, index) =>
        item.kind === "fold" || (item.kind === "row" && item.skill.name === cursorKeyRef.current)
          ? [index]
          : [],
      );
      return [...new Set([...defaultRangeExtractor(range), ...kept])].sort((a, b) => a - b);
    },
  });

  const setOpen = (section: SectionId, isOpen: boolean) =>
    setChoices((prev) => new Map(prev).set(section, isOpen));

  // Destructured (rather than kept as one `cursor` object) so each JSX use below is a plain
  // identifier, not a member access - oxlint's `react(refs)` check otherwise treats every property
  // read off a custom hook's return value as a potential ref read during render.
  const {
    rowRef,
    containerRef,
    tabIndexFor,
    onGridKeyDown,
    followRow,
    focusCursor,
    statusText,
    cursorKey,
  } = useRowCursor({
    keys: visibleKeys,
    // The row a just-closed skill page was opened from, so Escape back out of it returns
    // focus there instead of resetting the cursor to the first row.
    initialKey: initialCursorSkillName,
    active,
    scrollToKey: (key) => {
      const index = items.findIndex((item) => item.kind === "row" && item.skill.name === key);
      if (index !== -1) virtualizer.scrollToIndex(index, { align: "auto" });
    },
    onOpen: (key) => {
      const skill = rows.find((s) => s.name === key);
      if (skill) onSelectSkill(skill.name, deploymentPathForSkill?.(skill));
    },
    onToggle: (key) => {
      const index = rows.findIndex((s) => s.name === key);
      if (index !== -1) handleRowCheckboxClick(index, false);
    },
    onExtend: (key) => {
      const skill = rows.find((s) => s.name === key);
      const path = skill && rowPath(skill);
      if (!path) return;
      const next = new Set(selectedPaths);
      next.add(path);
      selectSkills([...next]);
    },
    onEscape: () => {
      if (selectedPaths.size > 0) clearSkillSelection();
    },
    // SAFETY: a group id only ever comes from this list's own `data-group` attributes, which are
    // always a `SectionId`.
    onCollapseGroup: (id) => setOpen(id as SectionId, false),
    // SAFETY: the same as for `onCollapseGroup`.
    onExpandGroup: (id) => setOpen(id as SectionId, true),
  });
  useRowCursorWindowEntry(active, focusCursor);

  // Mirrors `cursorKey` into a ref for the virtualizer's `rangeExtractor` above - a plain callback
  // outside render, so it reads the ref rather than closing over this render's `cursorKey`.
  useEffect(() => {
    cursorKeyRef.current = cursorKey;
  }, [cursorKey]);

  // Forwards the grid element to both `containerRef` (roving-cursor navigation) and
  // `setGridElement` (scroll-container/scrollMargin tracking) - both need the same node.
  function setGridRef(el: HTMLDivElement | null) {
    containerRef(el);
    setGridElement(el);
  }

  /** One skill row. `index` is its position among all rows, for shift-click and `aria-rowindex`;
   * `useRowCursor` (via `skill.name`) drives the roving `tabIndex` instead. */
  function renderRow(
    { skill, index, group, section }: Extract<ListItem, { kind: "row" }>,
    style: CSSProperties,
  ) {
    return (
      <SkillListRow
        key={skill.name}
        skill={skill}
        readerSkill={readerSkill?.(skill.name)}
        scope={scope}
        index={index}
        style={style}
        group={group}
        section={section}
        state={rowState(skill, attention.get(skill.name))}
        uses={usesBySkill.get(skill.name) ?? 0}
        sizeSort={sort === "size"}
        checked={selectedPaths.has(rowPath(skill) ?? "")}
        hasSelection={selectedPaths.size > 0}
        isOpenSkill={skill.name === selectedSkillName}
        tabIndex={tabIndexFor(skill.name)}
        rowRef={rowRef(skill.name)}
        onOpen={() => onSelectSkill(skill.name, deploymentPathForSkill?.(skill))}
        onAct={(label) => void handleAct(label, skill)}
        onCheckedChange={(shiftKey) => handleRowCheckboxClick(index, shiftKey)}
        busy={updateAll ? updateAll.progress.current === skill.name : undefined}
      />
    );
  }

  const batch = updateAll?.progress;
  const progress = batch?.total ? `Updating skills · ${batch.done} of ${batch.total}` : undefined;
  const elsewhere = updatesElsewhere(updates, attention);
  const hasProblems = grouped.broken.length + grouped.warning.length + grouped.update.length > 0;

  return (
    <RichTooltipScope>
      <div className="flex flex-col gap-3">
        {items.length === 0 ? (
          <SkillListEmptyState
            hasAnySkills={hasAnySkills}
            onClearFilters={onClearFilters}
            onAddSkill={onAddSkill}
          />
        ) : (
          <div
            ref={setGridRef}
            role="grid"
            aria-label="Skills"
            aria-rowcount={rows.length}
            onKeyDown={onGridKeyDown}
            onPointerDown={followRow}
            onFocus={followRow}
          >
            {items.map((item) => {
              if (item.kind !== "header") return null;
              const { group, isOpen } = item;
              return (
                <SkillListGroup
                  key={group}
                  group={group}
                  label={
                    group === "healthy" && !hasProblems ? "All skills" : ROW_GROUP_LABEL[group]
                  }
                  count={grouped[group].length}
                  note={group === "update" ? elsewhere.join(" ") : undefined}
                  progress={group === "update" ? progress : undefined}
                  isNoteLong={group === "update" && (Boolean(progress) || elsewhere.length > 1)}
                  metric={
                    sort === "size"
                      ? "Tokens"
                      : grouped[group].some(({ name }) => usesBySkill.get(name))
                        ? "30-day uses"
                        : undefined
                  }
                  hasProjects={grouped[group].some((skill) =>
                    skill.deployments.some((copy) => copy.scope === "project"),
                  )}
                  hasRows={items.some((other) => other.kind === "row" && other.group === group)}
                  extra={
                    group === "update" && (
                      <UpdateAllButton updates={sortRows(updates, sort, usesBySkill)} />
                    )
                  }
                  open={isOpen}
                  start={extents.get(group)?.start ?? 0}
                  height={extents.get(group)?.height ?? 0}
                  items={items}
                  virtualItems={virtualItems}
                  scrollMargin={scrollMargin}
                  onToggle={setOpen}
                  renderRow={renderRow}
                />
              );
            })}
          </div>
        )}
        {/* Visually-hidden live region: announces the cursor's position, debounced to the last move. */}
        <div role="status" aria-live="polite" className="sr-only">
          {statusText}
        </div>

        {selectedPaths.size > 0 && (
          <SkillListSelectionBar
            readerSkill={readerSkill}
            selectedSkills={rows.filter((skill) => selectedPaths.has(rowPath(skill) ?? ""))}
            scope={scope}
            fixFor={(skill) => {
              const action = rowState(skill, attention.get(skill.name))?.action ?? null;
              // The bar has its own Open.
              return action === OPEN_ACTION ? null : action;
            }}
            onCancel={clearSkillSelection}
            onAct={(label, skill) => void handleAct(label, skill)}
            onOpen={(skill) => onSelectSkill(skill.name, deploymentPathForSkill?.(skill))}
            onActionFinished={(hadFailures) => {
              // A failure keeps the selection so the user can retry.
              if (!hadFailures) clearSkillSelection();
            }}
          />
        )}
        {updateDialog}
      </div>
    </RichTooltipScope>
  );
}
