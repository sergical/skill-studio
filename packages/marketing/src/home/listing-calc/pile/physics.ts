import { Box, MouseJoint, Polygon, Vec2, World } from "planck";
import { rain, type Stage } from "./layouts";

const PX = 36;
const GRAVITY = 1890;
const STEP = 1 / 90;
export const IMPACT = 0.58;
const point = (x: number, y: number) => new Vec2(x / PX, y / PX);

export function simulation(stage: Stage, seed: number) {
  const { width, height, floor, left, right, chipH } = stage;
  const { chips: drops, archive } = rain(stage, seed);
  const world = new World(point(0, -GRAVITY));
  const ground = world.createBody();
  const wall = (l: number, b: number, r: number, t: number) => {
    ground.createFixture(
      new Box((r - l) / (2 * PX), (t - b) / (2 * PX), point((l + r) / 2, (b + t) / 2), 0),
      { friction: 0.62 },
    );
  };
  const top = height + 1000;
  wall(-30, floor - 40, width + 30, floor);
  wall(-30, floor, 0, top);
  wall(width, floor, width + 30, top);
  if (floor < 0) wall(left, floor, right, 0);

  const chips = drops.map((drop) => {
    const { w, x, y, vx, vy, angle, spin } = drop;
    const body = world.createDynamicBody({
      position: point(x, y),
      angle,
      active: false,
      linearVelocity: point(vx, vy),
      angularVelocity: spin,
      angularDamping: 0.64,
      linearDamping: 0.15,
    });
    // One convex outline prevents interlocked contacts when drops touch at birth.
    const r = chipH / 2;
    const half = w / 2 - r;
    const end = half + r * 0.9;
    const capsule = new Polygon([
      point(-half, -r),
      point(half, -r),
      point(end, -r / 2),
      point(end, r / 2),
      point(half, r),
      point(-half, r),
      point(-end, r / 2),
      point(-end, -r / 2),
    ]);
    const fixture = body.createFixture(capsule, { density: 1, friction: 0.38, restitution: 0.27 });
    return {
      ...drop,
      body,
      fixture,
      flipped: false,
      waveAt: 0,
    };
  });

  let elapsed = 0;
  let jump = -1;
  let requested = false;
  let settleAt = 2.85;
  let accumulator = 0;
  let joint: MouseJoint | null = null;
  function release() {
    if (!joint) return;
    world.destroyJoint(joint);
    joint = null;
    settleAt = Math.max(settleAt, elapsed + 1.5);
  }
  function step() {
    elapsed += STEP;
    if (jump >= 0) {
      jump += STEP;
      return;
    }
    if (requested && elapsed >= 2.15) {
      // Freeze the pile at takeoff. The wave travels from the mascot's feet
      // to each chip's actual resting place, including the two gutters.
      jump = 0;
      const speed = Math.max(width / 2, 350) / 0.45;
      for (const chip of chips) {
        const pos = chip.body.getPosition();
        const dx = pos.x * PX - archive.x;
        const dy = pos.y * PX - archive.y + stage.logoSize / 2;
        chip.waveAt = Math.min(0.5, Math.hypot(dx, dy) / speed);
      }
      return;
    }
    for (const chip of chips) {
      if (elapsed >= chip.release && !chip.body.isActive()) chip.body.setActive(true);
    }
    world.step(STEP, 4, 3);
    for (const chip of chips) {
      const { body } = chip;
      if (!body.isActive()) continue;
      // Once a skill settles, read it upright. Keep the same face through a spin.
      if (Math.abs(body.getAngularVelocity()) < 0.3 && Math.abs(Math.cos(body.getAngle())) > 0.2) {
        chip.flipped = Math.cos(body.getAngle()) < 0;
      }
    }
  }
  return {
    chips,
    archive,
    stage,
    get resting() {
      return !requested && !joint && elapsed >= settleAt;
    },
    get elapsed() {
      return elapsed;
    },
    get sorting() {
      return jump - IMPACT;
    },
    get phase() {
      if (jump < 0) return "pile" as const;
      return jump < IMPACT + 1.4 ? ("sorting" as const) : ("clean" as const);
    },
    advance(seconds: number) {
      accumulator += seconds;
      while (accumulator >= STEP) {
        step();
        accumulator -= STEP;
      }
    },
    tidy() {
      if (requested) return;
      release();
      requested = true;
    },
    grab(x: number, y: number) {
      if (requested || joint) return false;
      const cursor = point(x, y);
      const chip = chips.find((c) => c.body.isActive() && c.fixture.testPoint(cursor));
      if (!chip) return false;
      chip.body.setAwake(true);
      joint = world.createJoint(
        new MouseJoint(
          {
            maxForce: 920 * chip.body.getMass(),
            frequencyHz: 9,
            dampingRatio: 0.78,
            collideConnected: true,
          },
          ground,
          chip.body,
          cursor,
        ),
      );
      return true;
    },
    move(x: number, y: number) {
      joint?.setTarget(point(x, y));
    },
    release,
  };
}
export type Scene = ReturnType<typeof simulation>;
export { PX };
