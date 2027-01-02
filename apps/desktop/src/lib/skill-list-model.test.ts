// ============================================================================
// skill-list-model tests
// Guards that grouping skills into the state buckets accounts for every skill
// exactly once, in priority order, before the virtualizer trims what's painted.
// ============================================================================

import * as fc from "fast-check";
import { describe, expect, it } from "vitest";
import { attentionBySkill, collectDashboardIssues, usesIn30DaysBySkill } from "@skill-studio/lib";
import { buildHarnessSnapshot } from "../dev/harness/skill-fixture";
import { sortRows } from "../components/SkillList/skill-row-format";
import { ROW_GROUP_ORDER } from "../components/SkillList/skill-row-state";
import { groupSkillRows, listItems } from "./skill-list-model";

const snapshot = buildHarnessSnapshot(400);
const uses = usesIn30DaysBySkill(snapshot.invocations);

describe("groupSkillRows", () => {
  it("puts every skill in exactly one state bucket, and an open list shows each bucket once, most serious first", () => {
    return fc.assert(
      fc.property(
        fc.subarray(snapshot.skills),
        fc.constantFrom("name", "used", "size"),
        (skills, sort) => {
          const attention = attentionBySkill(skills, collectDashboardIssues(skills));
          const buckets = groupSkillRows(skills, sort, uses, attention);
          const bucketed = ROW_GROUP_ORDER.flatMap((group) => buckets[group]);
          const items = listItems(buckets, attention, new Map(), true, false);
          const shown = items.flatMap((item) => (item.kind === "row" ? [item.skill] : []));
          expect(shown).toEqual(bucketed);
          // Each part of a group, which its header or fold line names, is in the chosen order.
          const inOrder = sortRows(skills, sort, uses);
          for (const section of new Set(
            items.flatMap((i) => (i.kind === "row" ? i.section : [])),
          )) {
            const part = items.flatMap((i) =>
              i.kind === "row" && i.section === section ? [i.skill] : [],
            );
            expect(part).toEqual(inOrder.filter((skill) => part.includes(skill)));
          }
          expect([...bucketed].sort(byName)).toEqual([...skills].sort(byName));
        },
      ),
    );
  });
});

function byName(a: { name: string }, b: { name: string }): number {
  return a.name < b.name ? -1 : a.name > b.name ? 1 : 0;
}
