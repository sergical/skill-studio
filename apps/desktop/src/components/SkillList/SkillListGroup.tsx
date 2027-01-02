// ============================================================================
// SkillListGroup - One state group in SkillListTable: a sticky header plus
// the virtualized folds and rows that belong to it, sized and positioned in
// the virtualizer's flat coordinate space.
// ============================================================================

import type { ComponentProps, CSSProperties, ReactNode } from "react";
import type { VirtualItem } from "@tanstack/react-virtual";
import { Collapsible } from "@skill-studio/ui";
import type { ListItem, SectionId } from "../../lib/skill-list-model";
import { FoldHead, GroupHead } from "./GroupHead";

interface SkillListGroupProps extends ComponentProps<typeof GroupHead> {
  open: boolean;
  /** This group's offset and total size in the flat `ListItem[]` coordinate space. */
  start: number;
  height: number;
  items: ListItem[];
  virtualItems: VirtualItem[];
  scrollMargin: number;
  onToggle: (section: SectionId, isOpen: boolean) => void;
  renderRow: (item: Extract<ListItem, { kind: "row" }>, style: CSSProperties) => ReactNode;
}

/** A group's header plus its rows: push-style sticky headers stay scoped to this group, since
 * only the virtual items that belong to it render here, absolutely positioned within it, so
 * the next group's header pushes this one up exactly as it did unvirtualized. */
export function SkillListGroup({
  open,
  start,
  height,
  items,
  virtualItems,
  scrollMargin,
  onToggle,
  renderRow,
  ...head
}: SkillListGroupProps) {
  const { group } = head;
  return (
    <Collapsible
      role="rowgroup"
      data-group={group}
      open={open}
      onOpenChange={(isOpen) => onToggle(group, isOpen)}
      style={{ position: "relative", height }}
    >
      {/* Sticky here, not only inside `GroupHead`: a sticky element sticks within its
          parent, and this row is the header's parent. The group container is the
          next header's parent, so that header pushes this one up. */}
      <div role="row" className="sticky top-0 z-2">
        <div role="gridcell">
          <GroupHead {...head} />
        </div>
      </div>
      {virtualItems.map((virtualItem) => {
        const item = items[virtualItem.index];
        if (item.group !== group || item.kind === "header") return null;
        const style: CSSProperties = {
          position: "absolute",
          top: 0,
          left: 0,
          width: "100%",
          transform: `translateY(${virtualItem.start - scrollMargin - start}px)`,
        };
        if (item.kind === "row") return renderRow(item, style);
        return (
          <div key={item.id} role="row" style={style}>
            <div role="gridcell">
              <FoldHead {...item} onToggle={() => onToggle(item.id, !item.isOpen)} />
            </div>
          </div>
        );
      })}
    </Collapsible>
  );
}
