import { seededRandom } from "./skill-pile-data";
import { KEPT, unused, type SkillKind } from "./example-skills";

// Window-relative coordinates in CSS pixels, with y increasing up from the title bar.
export interface Stage {
  still: boolean;
  chipH: number;
  font: number;
  width: number;
  height: number;
  floor: number;
  left: number;
  right: number;
  pocket: number;
  dockHeight: number;
  logoSize: number;
  titleLeft: number;
  titleRight: number;
  targets: { x: number; y: number; width: number; iconX: number }[];
}

export function rain(stage: Stage, seed: number) {
  const random = seededRandom(seed);
  const between = (a: number, b: number) => a + (b - a) * random();
  const { width, left, right, pocket, height, floor, titleLeft, titleRight } = stage;
  const span = right - left;
  const compact = span < 540;
  const { chipH, font } = stage;
  // The kept chips use their actual grid cells. Other names need the same
  // monospace advance, status icon and padding.
  const chipWidth = (name: string) => Math.ceil(name.length * font * 0.58 + (font < 13 ? 44 : 48));
  const area = width * (height - floor) + span * Math.min(0, floor);
  const averageArea =
    unused.reduce((sum, name) => sum + chipWidth(name) * chipH, 0) / unused.length;
  const capacity = Math.min(180, Math.round((area * 0.46) / averageArea));
  const take = <T>(pool: T[]) => pool.splice(Math.floor(random() * pool.length), 1)[0];
  const deck: { name: string; kind: SkillKind; row: number | null }[] = KEPT.map(
    ({ name, result }, row) => ({ name, kind: result === "fixed" ? "broken" : "outdated", row }),
  );
  const pool = [...unused];
  while (deck.length < capacity && pool.length) {
    const roll = random();
    const kind = roll < 0.4 ? "broken" : roll < 0.8 ? "outdated" : "idle";
    deck.push({ name: take(pool), kind, row: null });
  }
  const count = deck.length;
  const bias = between(0.42, 0.58);
  const archive = { x: pocket, y: stage.dockHeight - stage.logoSize / 2 };
  const chips = Array.from({ length: count }, (_, i) => {
    const { name, kind, row } = take(deck);
    const slot = row === null ? null : { ...stage.targets[row], row };
    const w = slot?.width ?? chipWidth(name);
    // A horizontal chip can bridge a narrow gutter. Let the first pair
    // drop end-first, one on either side, before the rest land on the rim.
    const side = floor < 0 && left < 180 && i < 2;
    const half = w / 2 + 2;
    let x = between(half, width - half);
    if (side) {
      x = i === 0 ? left / 2 : (right + width) / 2;
    } else if (Math.min(titleLeft, width - titleRight) > 160 && random() < 0.4) {
      x =
        random() > bias
          ? between(Math.min(width - half, titleRight + half), width - half)
          : between(half, Math.max(half, titleLeft - half));
    }
    // Reduced motion shows a still of the flood without simulating the whole fall on click.
    const bottom = x + half < left || x - half > right ? floor : Math.max(0, floor);
    const y = stage.still
      ? between(bottom + half, height - half)
      : height + half + (side ? 0 : between(16, 130));
    const vx = side ? 0 : between(-1, 1) * (compact ? 155 : 330);
    const vy = side ? -600 : -between(180, 500);
    const angle = side ? Math.PI / 2 : between(-1.35, 1.35);
    return {
      name,
      w,
      slot,
      x,
      y,
      vx,
      vy,
      kind,
      angle,
      spin: side ? between(-0.16, 0.16) : between(-6.5, 6.5),
      release: stage.still ? 0 : ((i + random()) * 1.36) / count,
      travel: between(0.48, 0.68),
    };
  });
  return { chips, archive };
}
