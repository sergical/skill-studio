// ============================================================================
// Skill Studio - the skill folders on disk, as a wall of windows
// The launch video's opening. Every row comes from the launch capture fixture
// (capture/public/launch/estate.json), so the folders show the same skills the
// app shows later. It is one canvas: the camera scales a bitmap, so text does
// not shimmer during a zoom.
// ============================================================================

import { useLayoutEffect, useRef } from "react";

import estate from "../../capture/public/launch/estate.json";
import { color, mix, mono, sans } from "./launch-theme";

interface Row {
  name: string;
  /** The day the skill was added, as YYYY-MM-DD. */
  added: string;
  /** "link", "broken" (a link to nothing) or "invalid" (SKILL.md fails the spec). */
  kind?: string;
  /** Used in the last 30 days. */
  used?: boolean;
  /** No recorded use at all. */
  never?: boolean;
  /** From the pack that one `npx skills add` run installed. */
  pack?: boolean;
}

const FOLDERS = new Map<string, Row[]>(estate.folders.map((folder) => [folder.path, folder.rows]));

/** The wall in its own pixels. The widest camera shows all of it. */
export const WALL = { w: 2400, h: 1350 };
/** Canvas pixels per wall pixel: the closest camera zoom, so a close-up stays sharp. */
const RASTER = 1.4;

const ROW = 30;
const BAR = 44;
const FOOT = 36;

/**
 * Where each folder's window sits, back to front, and how many rows it shows.
 * `from` names the first row shown, for a window that is scrolled.
 */
const WINDOWS: { path: string; x: number; y: number; w: number; rows: number; from?: string }[] = [
  { path: "~/.cursor/skills", x: -60, y: 40, w: 540, rows: 26 },
  { path: "~/.codex/skills", x: 1640, y: -30, w: 540, rows: 24 },
  { path: "~/.agents/skills", x: 1040, y: 60, w: 560, rows: 41, from: "clerk-setup" },
  { path: "~/.pi/agent/skills", x: 180, y: 640, w: 540, rows: 22 },
  { path: "~/.config/opencode/skills", x: 1900, y: 420, w: 540, rows: 28 },
  { path: "~/.claude/skills", x: 560, y: 200, w: 540, rows: 30 },
  { path: "~/.grok/skills", x: 1480, y: 900, w: 520, rows: 13 },
  { path: "~/src/acme-dashboard/.claude/skills", x: 380, y: 20, w: 470, rows: 1 },
  { path: "~/src/personal-site/.agents/skills", x: 2060, y: 180, w: 460, rows: 1 },
  { path: "~/src/acme-dashboard/.agents/skills", x: 760, y: 1150, w: 480, rows: 3 },
  { path: "~/src/internal-tools-backend/.agents/skills", x: 20, y: 1240, w: 500, rows: 1 },
  {
    path: "~/.claude/plugins/cache/anthropic-plugins/git-worktree-helper/skills",
    x: 1900,
    y: 1180,
    w: 480,
    rows: 1,
  },
  {
    path: "~/.claude/plugins/cache/community-plugins/changelog-formatter/skills",
    x: 1330,
    y: 1215,
    w: 480,
    rows: 1,
  },
  { path: "~/src/agent-studio/.agents/skills", x: 1560, y: 610, w: 480, rows: 5 },
  { path: "~/src/agent-studio/.codex/skills", x: 1620, y: 1050, w: 480, rows: 1 },
  { path: "~/src/agent-studio/.claude/skills", x: 1180, y: 880, w: 480, rows: 2 },
];

/** The agent session that installed the npx pack: you asked for one skill, it added them all. */
const TERMINAL = { x: 1150, y: 300, w: 660, h: 236 };
const TERMINAL_LINES: { text: string; tone: string }[] = [
  { text: "> add a skill for reviewing AWS costs", tone: color.text },
  { text: "", tone: color.text },
  { text: `⏺ Bash(npx skills add ${estate.npxPack} -g --all)`, tone: color.muted },
  // `npx skills` 1.9.1 ends an `--all` run with this line.
  { text: `  ◇ Installed ${estate.npxPackSkills} skills`, tone: color.good },
];

const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const LAST_YEAR = "2025";
const FOLDER_BLUE = "#5aa7f2";

/** A skill added last year with no recorded use: installed and forgotten. */
const forgotten = (row: Row) => row.added.startsWith(LAST_YEAR) && row.never === true;
const offSpec = (row: Row) => row.kind === "broken" || row.kind === "invalid";

function folderIcon(
  ctx: CanvasRenderingContext2D,
  x: number,
  y: number,
  tone: string,
  solid: boolean,
) {
  ctx.beginPath();
  ctx.roundRect(x, y + 3, 18, 12, 2.5);
  ctx.roundRect(x, y, 8, 6, 2);
  if (solid) {
    ctx.fillStyle = tone;
    ctx.fill();
  } else {
    ctx.strokeStyle = tone;
    ctx.lineWidth = 1.5;
    ctx.stroke();
  }
}

/** Keeps the end of a long path, which names the project or the plugin. */
function tail(path: string, max: number) {
  return path.length > max ? `…${path.slice(path.length - max + 1)}` : path;
}

function windowFrame(ctx: CanvasRenderingContext2D, x: number, y: number, w: number, h: number) {
  ctx.save();
  // Shadow sizes are in canvas pixels, not wall pixels.
  ctx.shadowColor = "rgba(0, 0, 0, 0.6)";
  ctx.shadowBlur = 56 * RASTER;
  ctx.shadowOffsetY = 22 * RASTER;
  ctx.fillStyle = "#1a1a1e";
  ctx.beginPath();
  ctx.roundRect(x, y, w, h, 12);
  ctx.fill();
  ctx.restore();
}

function titleBar(ctx: CanvasRenderingContext2D, x: number, y: number, w: number, title: string) {
  ctx.fillStyle = "#28282d";
  ctx.fillRect(x, y, w, BAR);
  for (const [i, light] of ["#ff5f57", "#febc2e", "#28c840"].entries()) {
    ctx.fillStyle = light;
    ctx.beginPath();
    ctx.arc(x + 22 + i * 20, y + BAR / 2, 6.5, 0, Math.PI * 2);
    ctx.fill();
  }
  ctx.textAlign = "left";
  ctx.font = `600 16px ${sans}`;
  ctx.fillStyle = "#e4e4e8";
  ctx.fillText(title, x + 84, y + BAR / 2);
}

function windowEdge(ctx: CanvasRenderingContext2D, x: number, y: number, w: number, h: number) {
  ctx.strokeStyle = "rgba(255, 255, 255, 0.14)";
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.roundRect(x + 0.5, y + 0.5, w - 1, h - 1, 12);
  ctx.stroke();
}

/** How strongly each group of rows stands out, each 0 to 1. The other rows fade back. */
export interface WallFocus {
  /** Added last year and never used. */
  forgotten: number;
  /** From the pack one npx run installed. */
  pack: number;
  /** Broken links and SKILL.md files that fail the spec. */
  offSpec: number;
  /** The share of the wall, top to bottom, that the agent has read this turn. */
  read: number;
}

function drawWall(ctx: CanvasRenderingContext2D, focus: WallFocus) {
  ctx.setTransform(RASTER, 0, 0, RASTER, 0, 0);
  ctx.clearRect(0, 0, WALL.w, WALL.h);
  ctx.textBaseline = "middle";
  const readTo = focus.read * WALL.h;
  for (const win of WINDOWS) {
    const all = FOLDERS.get(win.path);
    if (!all) continue;
    const first = win.from
      ? Math.max(
          0,
          all.findIndex((row) => row.name === win.from),
        )
      : 0;
    const rows = all.slice(first, first + win.rows);
    const more = all.length - first - rows.length;
    const { x, y, w } = win;
    const h = BAR + rows.length * ROW + (more > 0 ? FOOT : 8);
    windowFrame(ctx, x, y, w, h);

    ctx.save();
    ctx.beginPath();
    ctx.roundRect(x, y, w, h, 12);
    ctx.clip();
    titleBar(ctx, x, y, w, tail(win.path, Math.floor((w - 190) / 8.8)));
    ctx.textAlign = "right";
    ctx.font = `500 13px ${sans}`;
    ctx.fillStyle = color.faint;
    ctx.fillText(`${all.length} ${all.length === 1 ? "item" : "items"}`, x + w - 16, y + BAR / 2);

    for (const [i, row] of rows.entries()) {
      const top = y + BAR + i * ROW;
      const bad = offSpec(row);
      // The strongest claim on this row decides its color and its label.
      const groups = [
        { on: bad, level: focus.offSpec, tone: color.poor, label: "" },
        { on: row.pack === true, level: focus.pack, tone: color.accent, label: "added by npx" },
        { on: forgotten(row), level: focus.forgotten, tone: color.warn, label: "never used" },
      ];
      const lit = groups.find((group) => group.on && group.level > 0);
      const fade = Math.max(...groups.map((group) => (group.on ? 0 : group.level)));
      const tone = bad ? color.poor : lit?.tone;
      if (i % 2 === 1) {
        ctx.fillStyle = "rgba(255, 255, 255, 0.022)";
        ctx.fillRect(x, top, w, ROW);
      }
      if (lit) {
        ctx.globalAlpha = 0.2 * lit.level;
        ctx.fillStyle = lit.tone;
        ctx.fillRect(x, top, w, ROW);
      }
      if (top < readTo) {
        ctx.globalAlpha = 0.16;
        ctx.fillStyle = color.accent;
        ctx.fillRect(x, top, w, ROW);
      }
      ctx.globalAlpha = lit ? 1 : mix(fade, 1, 0.22);
      folderIcon(ctx, x + 16, top + 7, tone ?? FOLDER_BLUE, row.kind !== "link" && !bad);
      ctx.textAlign = "left";
      ctx.font = `500 17px ${mono}`;
      ctx.fillStyle = tone ?? color.text;
      ctx.fillText(row.name, x + 46, top + ROW / 2 + 1);
      const month = `${MONTHS[Number(row.added.slice(5, 7)) - 1]} ${row.added.slice(0, 4)}`;
      const label =
        row.kind === "broken" ? "Broken link" : row.kind === "invalid" ? "Not up to spec" : month;
      ctx.textAlign = "right";
      ctx.font = `${tone ? 650 : 500} 14px ${sans}`;
      ctx.fillStyle = tone ?? color.faint;
      ctx.fillText(lit?.label ? `${month} · ${lit.label}` : label, x + w - 16, top + ROW / 2 + 1);
      ctx.globalAlpha = 1;
    }
    if (more > 0) {
      ctx.textAlign = "left";
      ctx.font = `500 14px ${sans}`;
      ctx.fillStyle = color.faint;
      ctx.fillText(`${more} more`, x + 46, y + BAR + rows.length * ROW + FOOT / 2);
    }
    ctx.restore();
    windowEdge(ctx, x, y, w, h);
  }

  const { x, y, w, h } = TERMINAL;
  windowFrame(ctx, x, y, w, h);
  ctx.save();
  ctx.beginPath();
  ctx.roundRect(x, y, w, h, 12);
  ctx.clip();
  ctx.fillStyle = "#0c0c10";
  ctx.fillRect(x, y, w, h);
  titleBar(ctx, x, y, w, "Terminal — your agent, 2 weeks ago");
  ctx.globalAlpha = mix(Math.max(focus.forgotten, focus.offSpec), 1, 0.3);
  ctx.font = `500 19px ${mono}`;
  for (const [i, line] of TERMINAL_LINES.entries()) {
    ctx.fillStyle = line.tone;
    ctx.fillText(line.text, x + 24, y + BAR + 34 + i * 38);
  }
  ctx.restore();
  if (focus.pack > 0) {
    ctx.globalAlpha = focus.pack;
    ctx.strokeStyle = color.accent;
    ctx.lineWidth = 3;
    ctx.beginPath();
    ctx.roundRect(x - 1.5, y - 1.5, w + 3, h + 3, 13);
    ctx.stroke();
    ctx.globalAlpha = 1;
  } else {
    windowEdge(ctx, x, y, w, h);
  }

  if (focus.read > 0 && focus.read < 1) {
    ctx.fillStyle = color.accent;
    ctx.fillRect(0, readTo - 3, WALL.w, 6);
  }
}

export interface WallCam {
  /** The wall point at the center of the frame. */
  x: number;
  y: number;
  zoom: number;
}

interface SkillWallProps {
  cam: WallCam;
  focus: WallFocus;
  opacity?: number;
}

export function SkillWall({ cam, focus, opacity = 1 }: SkillWallProps) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const { forgotten: aged, pack, offSpec: bad, read } = focus;
  useLayoutEffect(() => {
    const ctx = canvas.current?.getContext("2d");
    if (ctx) drawWall(ctx, { forgotten: aged, pack, offSpec: bad, read });
  }, [aged, pack, bad, read]);
  return (
    <canvas
      ref={canvas}
      width={WALL.w * RASTER}
      height={WALL.h * RASTER}
      style={{
        position: "absolute",
        left: 0,
        top: 0,
        width: WALL.w,
        height: WALL.h,
        opacity,
        transformOrigin: "0 0",
        transform: `translate3d(${960 - cam.x * cam.zoom}px, ${540 - cam.y * cam.zoom}px, 0) scale(${cam.zoom})`,
      }}
    />
  );
}
