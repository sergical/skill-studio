import { expect, it } from "vitest";

import { KEPT } from "./example-skills";
import { rain } from "./layouts";

it("fills a wide screen without repeating a name or losing a kept skill", () => {
  const { chips } = rain(
    {
      width: 2560,
      height: 816,
      floor: -555,
      left: 668,
      right: 1892,
      titleLeft: 890,
      titleRight: 1670,
      pocket: 1280,
      dockHeight: 278,
      logoSize: 82,
      font: 13,
      chipH: 34,
      still: false,
      targets: KEPT.map(() => ({ x: 1280, y: 110, width: 150, iconX: 18 })),
    },
    930,
  );

  const names = new Set(chips.map((chip) => chip.name));
  expect(names.size).toBe(chips.length);
  expect(
    chips
      .filter((chip) => chip.slot)
      .map((chip) => chip.name)
      .sort(),
  ).toEqual(KEPT.map((skill) => skill.name).sort());
});
