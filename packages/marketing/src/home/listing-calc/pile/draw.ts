import { PX, type Scene } from "./physics";
import { KEPT, landingDelay } from "./example-skills";

// In seconds from impact. Match the stagger of the example rows.
export const ROW_REVEAL = 1.01;

// Paths are centered on the status dot, in CSS pixels.
const marks = {
  broken: "M-2 -2L2 2M-2 2L2 -2",
  idle: "M0 -3V0L2 1.4",
  outdated: "M0 -3V.3M0 2.8V2.9",
  parked: "M-4 -3H4V-1H-4ZM-3 -1V3H3V-1M-1 1H1",
  updated: "M-3 0L0 -3L3 0M0 -3V3",
  fixed: "M1 -4A3 3 0 0 0-1 0L-4 3L-3 4L0 1A3 3 0 0 0 4 -1L2 0L0 -2Z",
};

// Bake each chip at launch and once more as the wave reaches it. Only the current
// face needs a texture, even on wide screens with hundreds of different labels.
export function renderer(canvas: HTMLCanvasElement, scene: Scene, dark: boolean) {
  const { chips, stage } = scene;
  const { chipH, font } = stage;
  const width = canvas.clientWidth,
    height = canvas.clientHeight;
  // Budget extra Retina samples only after covering every CSS pixel.
  const limit = Math.sqrt(2_000_000 / (width * height));
  const ratio = Math.max(1, Math.min(devicePixelRatio, 2, limit));
  canvas.width = Math.round(width * ratio);
  canvas.height = Math.round(height * ratio);
  const ctx = canvas.getContext("2d")!;
  const colors = dark
    ? {
        broken: ["#381e29", "#9d414f", "#ff7979"],
        outdated: ["#382b19", "#936128", "#ffc055"],
        idle: ["#201c2c", "#55486b", "#ad9acb"],
        parked: ["#211f2d", "#514c61", "#a19cb1"],
        kept: ["#15312f", "#459b83", "#35d9a2"],
      }
    : {
        broken: ["#fff0ef", "#f19d95", "#c62a35"],
        outdated: ["#fff7e2", "#edba58", "#a65800"],
        idle: ["#f9f7ff", "#d2c8e9", "#8477a2"],
        parked: ["#f4f3fa", "#d5d1e2", "#77718c"],
        kept: ["#e2fff5", "#62c0a5", "#00896a"],
      };

  const resolution = Math.max(1.5, ratio);
  function sprite(chip: Scene["chips"][number], resolved: boolean) {
    const { name, w, kind, slot } = chip;
    const iconX = slot?.iconX ?? chipH / 2;
    const status = resolved ? (slot ? "kept" : "parked") : kind;
    const tile = document.createElement("canvas");
    tile.width = Math.ceil((w + 16) * resolution);
    tile.height = Math.ceil((chipH + 16) * resolution);
    const pen = tile.getContext("2d")!;
    pen.scale(resolution, resolution);
    pen.translate(8, 8);
    const [fill, stroke, mark] = colors[status];
    pen.beginPath();
    pen.roundRect(0.5, 0.5, w - 1, chipH - 1, chipH / 2);
    pen.fillStyle = fill;
    pen.shadowColor = dark ? "#0009" : "#29153430";
    pen.shadowOffsetY = 2 * resolution;
    pen.shadowBlur = 5 * resolution;
    pen.fill();
    pen.shadowColor = "transparent";
    pen.strokeStyle = stroke;
    pen.stroke();
    pen.translate(iconX, chipH / 2);
    pen.fillStyle = mark;
    pen.beginPath();
    pen.arc(0, 0, 8.5, 0, 2 * Math.PI);
    pen.fill();
    pen.strokeStyle = dark ? "#17121a" : "white";
    pen.lineWidth = resolved ? 1.3 : 1.6;
    pen.lineCap = "round";
    pen.lineJoin = "round";
    const markName = resolved ? (slot ? KEPT[slot.row].result : "parked") : kind;
    pen.stroke(new Path2D(marks[markName]));
    pen.fillStyle = dark ? "#fff9f9" : "#201b25";
    pen.font = `500 ${font}px ui-monospace, Menlo, monospace`;
    pen.letterSpacing = "-0.025em";
    const inset = 15.5;
    pen.fillText(name, inset, font * 0.35, w - iconX - inset - 8);
    return tile;
  }
  const sprites = chips.map((c) => ({ tile: sprite(c, false), resolved: false }));
  function draw(i: number, x: number, y: number, angle: number, scale: number) {
    const { w } = chips[i];
    const cos = Math.cos(angle) * scale * ratio,
      sin = Math.sin(angle) * scale * ratio;
    ctx.setTransform(cos, -sin, sin, cos, x * ratio, (stage.height - y) * ratio);
    const { tile } = sprites[i];
    ctx.drawImage(tile, -w / 2 - 8, -chipH / 2 - 8, w + 16, chipH + 16);
  }
  return () => {
    ctx.resetTransform();
    ctx.clearRect(0, 0, canvas.width, canvas.height);
    for (const [i, chip] of chips.entries()) {
      if (scene.elapsed < chip.release) continue;
      if (scene.phase === "clean") break;
      const position = chip.body.getPosition();
      let x = position.x * PX;
      let y = position.y * PX;
      let angle = chip.body.getAngle() + (chip.flipped ? Math.PI : 0);
      let scale = 1;
      const age = scene.sorting - chip.waveAt;
      if (age > 0) {
        const { slot } = chip;
        if (!sprites[i].resolved) sprites[i] = { tile: sprite(chip, true), resolved: true };
        // A short outward kick precedes the pull toward the mascot. The kept
        // chips have different takeoff times but arrive on the row's clock.
        const crest = Math.sin(Math.PI * Math.min(1, age / 0.28));
        const direction = Math.sign(x - scene.archive.x);
        x += direction * crest * 12;
        y += crest * chipH;
        angle += direction * crest * 0.16;
        const arrival = ROW_REVEAL + (slot ? landingDelay(slot.row) / 1000 : 0);
        const duration = slot ? arrival - chip.waveAt - 0.14 : chip.travel;
        let t = Math.max(0, (age - 0.14) / duration);
        if (!slot && t >= 1) continue;

        // Lift skills out of the gutters before pulling them across the app.
        const clearance = chip.w / 2;
        if ((x < stage.left || x > stage.right) && y < clearance) {
          const bend = Math.min(0.48, (clearance - y) / 600);
          y += (clearance - y) * (1 - Math.max(0, 1 - t / bend) ** 2);
          t = Math.max(0, (t - bend) / (1 - bend));
        }

        t = Math.min(1, t);
        const travel = slot ? t * t * (3 - 2 * t) : t * t;
        const target = slot ?? scene.archive;
        x += (target.x - x) * travel;
        y += (target.y - y) * travel + (slot ? 36 : 20) * Math.sin(t * Math.PI);
        if (slot) {
          angle = Math.atan2(Math.sin(angle), Math.cos(angle)) * (1 - travel);
          const fade = Math.max(0, (scene.sorting - arrival) / 0.16);
          if (fade >= 1) continue;
          ctx.globalAlpha = 1 - fade;
        } else {
          angle += chip.spin * travel * 0.24;
          scale *= 1 - 0.75 * travel;
          ctx.globalAlpha = Math.min(1, (1 - t) * 4, 1 - Math.min(age * 1.4, 0.28));
        }
      }
      draw(i, x, y, angle, scale);
      ctx.globalAlpha = 1;
    }
    // Pick up the gold and blue sparks on the app icon at the moment of contact.
    const hit = scene.sorting / 0.38;
    if (hit > 0 && hit < 1) {
      ctx.setTransform(
        ratio,
        0,
        0,
        ratio,
        scene.archive.x * ratio,
        (stage.height - scene.archive.y + stage.logoSize / 2) * ratio,
      );
      const out = 1 - (1 - hit) ** 3;
      ctx.globalAlpha = 1 - hit ** 2;
      for (const side of [-1, 1]) {
        for (let i = 0; i < 3; i++) {
          const x = side * (18 + (48 + 24 * i) * out);
          const y = -(68 - 33 * i) * out + hit * hit * 26;
          const size = (i === 1 ? 10 : 6) * (1 - hit * hit);
          ctx.fillStyle = i === 0 ? "#73dbff" : "#ffcd42";
          ctx.fillRect(x - size, y - size / 4, 2 * size, size / 2);
          ctx.fillRect(x - size / 4, y - size, size / 2, 2 * size);
        }
      }
      ctx.globalAlpha = 1;
    }
  };
}
