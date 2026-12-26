// ============================================================================
// Skill Studio - skill-activity totals
// The rule at the top of skill-activity.ts, for any history: the calendar, a
// day's details, the window overview, the skill rows and the filter menus are
// different splits of the same uses, so they must add up to one another.
// ============================================================================

import * as fc from "fast-check";
import { describe, expect, it } from "vitest";
import {
  ALL_ACTIVITY,
  dayDetail,
  dayTotals,
  historyByHarness,
  historyByTrigger,
  skillRows,
  statsInRange,
  TRIGGERS,
  windowSummary,
} from "./skill-activity";
import { heatmapDateRangeLocal, USAGE_WINDOWS } from "./skill-stats";
import type { SkillInvocationStats, SkillUseHour } from "./skill-types";

const NOW = new Date("2026-11-04T15:20:00Z");
const NOW_HOUR = Math.floor(NOW.getTime() / 3_600_000);
const HARNESSES = ["claude-code", "codex", "opencode"];

const bucket: fc.Arbitrary<SkillUseHour> = fc.record({
  // Past both ends of the 30-day calendar, across the end of daylight-saving time.
  hour: fc.integer({ min: NOW_HOUR - 32 * 24, max: NOW_HOUR + 24 }),
  harness: fc.constantFrom(...HARNESSES),
  trigger: fc.constantFrom(...TRIGGERS.map((trigger) => trigger.id)),
  project_path: fc.constantFrom(null, "/src/a", "/src/b"),
  count: fc.integer({ min: 1, max: 5 }),
});

/** `constructor` is a valid skill name, and a name every plain object already answers to. */
const skillName = fc.oneof(fc.stringMatching(/^[a-z]{1,4}$/), fc.constant("constructor"));

const history: fc.Arbitrary<SkillInvocationStats[]> = fc
  .uniqueArray(fc.tuple(skillName, fc.array(bucket, { maxLength: 12 })), {
    maxLength: 5,
    selector: ([name]) => name,
  })
  .map((skills) =>
    skills.map(([skill, by_hour]) => ({
      skill,
      last_24_hours: 0,
      last_7_days: 0,
      last_14_days: 0,
      last_30_days: 0,
      last_used: null,
      by_project_30_days: {},
      by_day: {},
      by_harness_30_days: {},
      by_trigger_30_days: { user: 0, agent: 0, file_read: 0 },
      by_hour,
    })),
  );

const filter = fc.record({
  harness: fc.constantFrom("all", ...HARNESSES),
  trigger: fc.constantFrom("all" as const, ...TRIGGERS.map((trigger) => trigger.id)),
});

const sum = (counts: Record<string, number | undefined>) =>
  Object.values(counts).reduce<number>((total, n) => total + (n ?? 0), 0);

describe("Activity counts, for any history", () => {
  it("each day's splits add up to the calendar's count for that day", () => {
    const range = heatmapDateRangeLocal(NOW);
    return fc.assert(
      fc.property(history, filter, (raw, only) => {
        const stats = statsInRange(raw, range);
        const days = dayTotals(stats, only);
        for (const day of Object.keys(days)) expect(range.dates).toContain(day);
        for (const day of range.dates) {
          const detail = dayDetail(stats, day, only);
          expect(detail.total).toBe(days[day] ?? 0);
          expect(sum(detail.bySkill)).toBe(detail.total);
          expect(sum(detail.byHarness)).toBe(detail.total);
          expect(sum(detail.byTrigger)).toBe(detail.total);
          expect(detail.byHour.reduce((total, n) => total + n, 0)).toBe(detail.total);
        }
        if (only.harness === ALL_ACTIVITY.harness)
          expect(sum(historyByHarness(stats, only.trigger))).toBe(sum(days));
        if (only.trigger === ALL_ACTIVITY.trigger)
          expect(sum(historyByTrigger(stats, only.harness))).toBe(sum(days));
      }),
    );
  });

  it("the skill rows add up to the window's total, and a longer window never counts fewer", () => {
    return fc.assert(
      fc.property(history, filter, (stats, only) => {
        let shorter = 0;
        for (const { id } of USAGE_WINDOWS) {
          const summary = windowSummary(stats, id, only, NOW);
          expect(sum(summary.bySkill)).toBe(summary.total);
          const rows = skillRows(stats, id, only, NOW);
          expect(rows.reduce((total, row) => total + row.count, 0)).toBe(summary.total);
          for (const row of rows) expect(summary.bySkill[row.skill]).toBe(row.count);
          expect(summary.total).toBeGreaterThanOrEqual(shorter);
          shorter = summary.total;
        }
      }),
    );
  });
});
