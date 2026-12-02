// ============================================================================
// Skill Studio - launch video for X (16:9, 54 s, 126 BPM)
//
// The idea: "You probably have too many skills." The opening shows the clutter
// on one Mac's skill folders (forgotten skills, a pack an agent's npx run added,
// broken skills); the rest shows Skill Studio removing each pain, in one session,
// so every screen shows the result of the one before: the app, CLI and MCP server;
// relink a broken skill; remove the npx pack; park the unused rest; what Claude
// Code sees after; the same cleanup through MCP; the end card on the final hit.
// Locked to the soundtrack's beat grid (audio/launch-music.mp3, Eleven Music,
// disco house); `SCENE` lists the beat each scene starts on. Each caption holds
// about 1 s plus 0.3 s a word. Every number on screen is read from the capture
// (shots.json labels, estate.json and real-run.json), so a recapture cannot
// leave a caption behind. See src/launch/FACTS.md.
// ============================================================================

import type { AgentId } from "@skill-studio/lib";
import type { ReactNode } from "react";
import { AbsoluteFill, Easing, Img, staticFile, useCurrentFrame } from "remotion";

import { HarnessIcon } from "../../../../apps/desktop/src/components/ui/HarnessIcon";
import realRun from "../../capture/public/launch/real-run.json";

import {
  AppStage,
  Backdrop,
  beatAt,
  center,
  COLUMN,
  countIn,
  Cursor,
  Flash,
  Headline,
  Kinetic,
  liftedPoint,
  rectOf,
  Scene,
  settle,
  Soundtrack,
  WHIP,
} from "./launch-engine";
import type { Cue, Grid, Lift, ShotName } from "./launch-engine";
import { color, mix, mono, ramp, sans } from "./launch-theme";
import { SkillWall, WALL } from "./skill-wall";
import type { WallCam } from "./skill-wall";

// Every number on screen is read from the captured screen that shows it.
/** Skills the one npx run added: Packs' plan says "Remove 79 skills". */
const NPX_SKILLS = countIn("launch-pack-remove-plan", /^Remove (\d+) skills$/);
/** Home and the Agents page before any change. */
const BROKEN = countIn("launch-home", /^(\d+) broken$/);
const LISTED = countIn("launch-home", /^Claude Code (\d+) in skill list/);
const DESCRIBED = countIn("launch-listing", /^Full description (\d+), Name only \d+$/);
/** Left unused after the pack is gone, and what Claude Code lists after the park. */
const UNUSED = countIn("park-home-before", /^(\d+) unused$/);
const LISTED_AFTER = countIn("park-home", /^Claude Code (\d+) in skill list \d+ uses$/);

/** 126 BPM at 60 fps. The video opens 27 beats before the groove starts. */
const G: Grid = { drop: 771, beat: 3600 / 126 };
/** The first beat of each scene, counted from the drop. The final hit is on beat 80. */
const SCENE = { fix: 9, sources: 24, park: 37, payoff: 51, agents: 65, end: 77, hit: 80 };
const at = (beat: number) => beatAt(G, beat);
const HALF = WHIP / 2;
/** Frames from a scene's first frame (`start`) to beat `n` of a scene that begins on `beat`. */
const local = (beat: number, start: number) => (n: number) => beatAt(G, beat + n) - start;

/** The URL holds 170 frames after the final hit. */
export const LAUNCH_FRAMES = at(SCENE.hit) + 170;

// --- The problem: too many skills -----------------------------------------------------

/** The agents Skill Studio supports (`register_agents!` in crates/skill-studio-core). */
const AGENTS: AgentId[] = ["claude-code", "codex", "cursor", "opencode", "pi", "grok-build"];

/** Close on one agent's folder: the first frame, and the poster. */
const CAM_FOLDER: WallCam = { x: 930, y: 432, zoom: 1.4 };
/** The whole wall. */
const CAM_WALL: WallCam = { x: WALL.w / 2, y: WALL.h / 2, zoom: 1920 / WALL.w };
/** Close on the agent's terminal and the folders its npx run filled. */
const CAM_NPX: WallCam = { x: 1200, y: 470, zoom: 1.25 };
/** Close on a broken link and a SKILL.md that fails the spec. */
const CAM_SPEC: WallCam = { x: 1150, y: 730, zoom: 1.3 };

/** A camera between several, by weight. Zoom mixes as a ratio, so a pull-back has one speed. */
function blend(cams: [WallCam, number][]): WallCam {
  let x = 0;
  let y = 0;
  let logZoom = 0;
  for (const [cam, weight] of cams) {
    x += cam.x * weight;
    y += cam.y * weight;
    logZoom += Math.log(cam.zoom) * weight;
  }
  return { x, y, zoom: Math.exp(logZoom) };
}

const WALL_OUT = G.drop - 30;
const FORGOT = at(-21);
const NPX = at(-15);
const SPEC = at(-7);

function ProblemScene() {
  const frame = useCurrentFrame();
  const hookOut = settle(frame, FORGOT - 8, 150);
  const away = ramp(frame, WALL_OUT, G.drop, (t) => t * t);
  const out = ramp(frame, 0, FORGOT + 24, Easing.bezier(0.45, 0, 0.15, 1));
  const npx = settle(frame, NPX, 110) - settle(frame, SPEC - 4, 110);
  const spec = settle(frame, SPEC - 4, 110);
  const cam = blend([
    [CAM_FOLDER, (1 - out) * (1 - npx - spec)],
    [CAM_WALL, out * (1 - npx - spec)],
    [CAM_NPX, npx],
    [CAM_SPEC, spec],
  ]);
  return (
    <AbsoluteFill>
      <SkillWall
        // A slow push-in while each group of rows is read, so no hold sits still.
        cam={{
          ...cam,
          zoom:
            cam.zoom *
            mix(away, 1, 0.03) *
            (1 + 0.03 * (1 - npx - spec) * ramp(frame, FORGOT + 24, NPX, (t) => t)) *
            (1 + 0.05 * npx * ramp(frame, NPX, SPEC, (t) => t)) *
            (1 + 0.04 * spec * ramp(frame, SPEC, G.drop, (t) => t)),
        }}
        focus={{
          forgotten: ramp(frame, FORGOT + 2, FORGOT + 20) - ramp(frame, NPX - 6, NPX + 8),
          pack: ramp(frame, NPX + 6, NPX + 24) - ramp(frame, SPEC - 8, SPEC + 6),
          offSpec: ramp(frame, SPEC + 2, SPEC + 20),
        }}
        opacity={mix(hookOut, 0.45, 1) * (1 - ramp(frame, G.drop - 6, G.drop))}
      />
      <AbsoluteFill
        style={{
          background: `linear-gradient(180deg, ${color.bg} 0%, color-mix(in oklch, ${color.bg} 92%, transparent) 14%, transparent 30%)`,
          opacity: hookOut * (1 - away),
        }}
      />
      {/* The hook: complete on frame 0 (it is the poster), two lines, large. */}
      {hookOut < 0.999 && (
        <AbsoluteFill
          style={{
            alignItems: "center",
            justifyContent: "center",
            opacity: 1 - hookOut,
            transform: `translate3d(0, ${-hookOut * 70}px, 0) scale(${mix(
              ramp(frame, 0, FORGOT, (t) => t),
              1,
              1.04,
            )})`,
          }}
        >
          <div
            style={{
              fontFamily: sans,
              fontSize: 150,
              fontWeight: 750,
              lineHeight: 1.04,
              letterSpacing: "-0.045em",
              textAlign: "center",
              color: color.text,
              textShadow: "0 6px 60px rgba(0, 0, 0, 0.9), 0 0 140px rgba(0, 0, 0, 0.9)",
            }}
          >
            You probably have
            <br />
            <span style={{ color: color.accent }}>too many</span> skills.
          </div>
        </AbsoluteFill>
      )}
      <Headline
        size={64}
        end={WALL_OUT - 6}
        cues={[
          { at: FORGOT, line: "The ones you installed and ~forgot.~" },
          { at: NPX, line: "The ones your agent snuck in with *npx.*" },
          { at: SPEC, line: "The ones that are !broken.!" },
        ]}
      />
    </AbsoluteFill>
  );
}

// --- Drop: the app for you, the CLI and MCP server for your agents ------------------------

/** What the released CLI's `diagnose` printed on the launch Mac (real-run.json). */
const CLI_ERRORS = realRun.cli.diagnose.filter((issue) => issue.level === "error");
const CLI_WARNINGS = realRun.cli.diagnose.length - CLI_ERRORS.length;
/** What the MCP server's `library` tool returned there: skills not used in 30 days. */
const MCP_UNUSED = realRun.mcp.library.count - realRun.mcp.library.used;
// The panel stands next to Home, so the real run must agree with the captured screen.
if (MCP_UNUSED !== countIn("launch-home", /^(\d+) unused$/)) {
  throw new Error(`real-run.json has ${MCP_UNUSED} unused skills; Home shows another number`);
}

function Panel({
  at,
  label,
  title,
  width,
  children,
}: {
  at: number;
  label: string;
  title: string;
  width: number;
  children: ReactNode;
}) {
  const frame = useCurrentFrame();
  const t = settle(frame, at, 150);
  return (
    <div
      style={{
        width,
        display: "flex",
        flexDirection: "column",
        gap: 22,
        opacity: Math.min(1, t * 1.5),
        transform: `translate3d(0, ${(1 - t) * 60}px, 0) scale(${mix(t, 0.94, 1)})`,
      }}
    >
      <div
        style={{
          height: 560,
          borderRadius: 18,
          overflow: "hidden",
          background: "#0c0c10",
          boxShadow: "0 40px 110px rgba(0,0,0,0.6), 0 0 0 1px rgba(255,255,255,0.1)",
          display: "flex",
          flexDirection: "column",
        }}
      >
        <div
          style={{
            height: 44,
            flex: "none",
            display: "flex",
            alignItems: "center",
            gap: 8,
            padding: "0 16px",
            borderBottom: "1px solid rgba(255,255,255,0.08)",
            fontFamily: sans,
            fontSize: 22,
            fontWeight: 600,
            color: color.muted,
          }}
        >
          {["#ff5f57", "#febc2e", "#28c840"].map((fill) => (
            <div key={fill} style={{ width: 12, height: 12, borderRadius: 6, background: fill }} />
          ))}
          <span style={{ marginLeft: 10 }}>{title}</span>
        </div>
        <div style={{ position: "relative", flex: 1 }}>{children}</div>
      </div>
      <div
        style={{
          fontFamily: sans,
          fontSize: 44,
          fontWeight: 700,
          letterSpacing: "-0.03em",
          color: color.text,
        }}
      >
        {label}
      </div>
    </div>
  );
}

/** Text in a terminal-style panel that fades in at `at`. */
function PanelText({ at, children }: { at: number; children: ReactNode }) {
  const frame = useCurrentFrame();
  return (
    <div
      style={{
        position: "absolute",
        inset: 0,
        padding: "24px 26px",
        fontFamily: mono,
        fontSize: 27,
        lineHeight: 1.45,
        color: color.muted,
        display: "flex",
        flexDirection: "column",
        gap: 14,
        opacity: ramp(frame, at, at + 10),
      }}
    >
      {children}
    </div>
  );
}

function RevealScene() {
  // Local frame 0 is the drop. The logo holds 2.4 beats, then the three ways in.
  const frame = useCurrentFrame();
  const b = (n: number) => Math.round(n * G.beat);
  const end = b(SCENE.fix);
  const land = settle(frame, 0, 160);
  const leave = settle(frame, b(2.4), 150);
  const panels = b(2.7);
  const lines = b(2.6);
  return (
    <AbsoluteFill>
      <div
        style={{
          position: "absolute",
          left: COLUMN,
          top: 280,
          display: "flex",
          gap: 26,
          // A slow push-in while the panels are read.
          transform: `scale(${mix(
            ramp(frame, panels, end, (t) => t),
            1,
            1.035,
          )})`,
          transformOrigin: "50% 40%",
        }}
      >
        <Panel at={panels} label="App" title="Skill Studio" width={560}>
          <Img
            src={staticFile("launch/launch-home.png")}
            style={{
              position: "absolute",
              inset: 0,
              width: "100%",
              height: "100%",
              objectFit: "cover",
              objectPosition: "left top",
            }}
          />
        </Panel>
        <Panel at={panels + 8} label="CLI" title="Terminal" width={460}>
          <PanelText at={panels + 20}>
            <div style={{ color: color.text }}>$ skill-studio diagnose</div>
            <div>
              Issues:
              {CLI_ERRORS.map((issue) => (
                <div key={issue.skill}>
                  <span style={{ color: color.poor }}>[error]</span> {issue.kind},
                  {/* The panel is narrower than the line: the name wraps whole, never at a hyphen. */}
                  <div style={{ color: color.text, fontWeight: 700, whiteSpace: "nowrap" }}>
                    {issue.skill}
                  </div>
                </div>
              ))}
              <div>… {CLI_WARNINGS} warnings</div>
            </div>
          </PanelText>
        </Panel>
        <Panel at={panels + 16} label="MCP server" title="Your agent" width={460}>
          <PanelText at={panels + 28}>
            <div style={{ color: color.text }}>
              › how many skills haven&apos;t I used in {realRun.mcp.library.days} days?
            </div>
            <div>
              <span style={{ color: color.good }}>⏺ </span>skill-studio · library
            </div>
            <div style={{ color: color.text, fontWeight: 700 }}>{MCP_UNUSED} unused.</div>
          </PanelText>
        </Panel>
      </div>
      <AbsoluteFill
        style={{
          alignItems: "center",
          justifyContent: "center",
          gap: 34,
          flexDirection: "row",
          opacity: 1 - leave,
          transform: `translate3d(0, ${-leave * 120}px, 0) scale(${mix(land, 1.25, 1) * mix(leave, 1, 0.8)})`,
        }}
      >
        <Img
          src={staticFile("launch/skill-studio-logo.png")}
          style={{ width: 180, height: 180, borderRadius: 40 }}
        />
        <div
          style={{
            fontFamily: sans,
            fontSize: 168,
            fontWeight: 750,
            letterSpacing: "-0.045em",
            color: color.text,
          }}
        >
          Skill Studio
        </div>
      </AbsoluteFill>
      {/* Two lines that stay up together until the whip. */}
      <div
        style={{
          position: "absolute",
          left: COLUMN,
          top: 52,
          display: "flex",
          flexDirection: "column",
          gap: 8,
        }}
      >
        <Kinetic line="Skill folders on this Mac." at={lines} out={end - 10} size={72} />
        <Kinetic
          line="For you *and* *your* *agents.*"
          at={lines + b(0.4)}
          out={end - 10}
          size={72}
        />
      </div>
    </AbsoluteFill>
  );
}

// --- Fix -----------------------------------------------------------------------------

const FIX_START = at(SCENE.fix) - HALF;
const BROKEN_ROWS: Lift = {
  shot: "launch-home",
  // The four broken rows of Home's lead card.
  rect: { x: 265, y: 142, w: 960, h: 136 },
  at: local(SCENE.fix, FIX_START)(1),
  out: local(SCENE.fix, FIX_START)(5),
  // The camera cuts to the skill page on the next beat.
  end: local(SCENE.fix, FIX_START)(6),
  scale: 1.8,
  to: { x: 960, y: 620 },
  tone: color.poor,
};
const WARNING: Lift = {
  shot: "launch-skill",
  // The red line under the skill's description.
  rect: { x: 258, y: 168, w: 410, h: 24 },
  at: local(SCENE.fix, FIX_START)(6),
  out: local(SCENE.fix, FIX_START)(8) - 4,
  scale: 2.2,
  to: { x: 960, y: 380 },
  tone: color.poor,
  // Its place in the window is above the frame: flying back would cross the caption.
  fadeOut: true,
};
/** The row menu, held up long enough to read "Relink to the folder" before the click. */
const MENU: Lift = {
  shot: "launch-fix-menu",
  rect: rectOf("launch-fix-menu", "menu"),
  at: local(SCENE.fix, FIX_START)(8) + 5,
  out: local(SCENE.fix, FIX_START)(10) + 4,
  scale: 1.6,
  tone: color.accent,
  pad: 6,
};

function FixScene() {
  const frame = useCurrentFrame();
  const b = local(SCENE.fix, FIX_START);
  const dur = at(SCENE.sources) + HALF - FIX_START;
  const more = center(rectOf("launch-skill", "More actions for Claude Code"));
  // "Relink to the folder", the first item of the menu.
  const menu = rectOf("launch-fix-menu", "menu");
  const relink = { x: menu.x + 72, y: menu.y + 20 };
  const fixedRow = rectOf("launch-fixed", "More actions for Claude Code");
  return (
    <AbsoluteFill>
      <AppStage
        dur={dur}
        enter={-240}
        // The camera cuts to Locations as the row is clicked: the Agents rows above Locations,
        // with Codex's estimated length, are never on screen.
        stills={[
          { at: 0, shot: "launch-home" },
          { at: b(6), shot: "launch-skill", cut: true },
          { at: b(8) + 3, shot: "launch-fix-menu" },
          { at: b(10) + 3, shot: "launch-fixed" },
        ]}
        cams={[
          { at: 0, x: 720, y: 450, zoom: 1 },
          // On the beat after the click, once the clicked card has settled back into Home.
          // Wide enough for the headings at the left (x 265) and the ⋯ buttons at the right (x 1109).
          { at: b(6), x: 687, y: 640, zoom: 1.65, cut: true },
          { at: b(10) + 3, x: 687, y: fixedRow.y + 40, zoom: 1.65 },
        ]}
        lifts={[
          BROKEN_ROWS,
          WARNING,
          MENU,
          {
            shot: "launch-fixed",
            // The project's Claude Code copy, now with no "Broken link".
            rect: { x: 258, y: fixedRow.y - 44, w: 520, h: 76 },
            at: b(11),
            scale: 1.1,
            to: { x: 960, y: 620 },
            tone: color.good,
          },
        ]}
        overlay={(toScreen, camScale) => {
          const row = liftedPoint(frame, BROKEN_ROWS, toScreen, camScale, 350, 226);
          const item = liftedPoint(frame, MENU, toScreen, camScale, relink.x, relink.y);
          return (
            <Cursor
              toScreen={toScreen}
              show={b(3)}
              hide={b(11)}
              clicks={[b(5), b(8), b(10)]}
              stops={[
                { at: b(3), x: 760, y: 600 },
                { at: b(5), x: row.x, y: row.y, screen: true },
                // Rests at a fixed point on screen while the warning is read.
                { at: b(6), x: 1250, y: 820, screen: true },
                { at: b(8), x: more.x, y: more.y },
                { at: b(10), x: item.x, y: item.y, screen: true },
              ]}
            />
          );
        }}
      />
      <Headline
        end={dur - HALF}
        cues={[
          { at: 6, line: `Home names the !${BROKEN}! broken skills.` },
          { at: b(6), line: "Relink one." },
          { at: b(10) + 6, line: "+Fixed.+ _release-notes_ _loads_ _again._" },
        ]}
      />
    </AbsoluteFill>
  );
}

// --- Where each skill came from -------------------------------------------------------

const SOURCES_START = at(SCENE.sources) - HALF;
const PACK_RECT = rectOf("launch-packs", "skillhub/cloud");
/** The row is mostly empty between the pack's name and its count and buttons, so the two ends
 * are lifted side by side. The count starts about 80 px before Update. */
const ACTIONS_X = rectOf("launch-packs", "Update").x - 80;
const packPart = (x: number, w: number, toX: number): Lift => ({
  shot: "launch-packs",
  rect: { x, y: PACK_RECT.y, w, h: PACK_RECT.h },
  at: local(SCENE.sources, SOURCES_START)(1),
  out: local(SCENE.sources, SOURCES_START)(4) + 4,
  scale: 2,
  to: { x: toX, y: 560 },
  tone: color.accent,
  pad: 4,
});
const PACK_NAME = packPart(PACK_RECT.x, 120, 680);
const PACK_ACTIONS = packPart(ACTIONS_X, PACK_RECT.x + PACK_RECT.w - ACTIONS_X, 1200);

function SourcesScene() {
  const frame = useCurrentFrame();
  const b = local(SCENE.sources, SOURCES_START);
  // Every row has its Remove button in the same column.
  const column = rectOf("launch-packs", "Remove");
  const remove = { x: column.x + column.w / 2, y: PACK_RECT.y + PACK_RECT.h / 2 };
  const confirm = center(rectOf("launch-pack-remove-plan", `Remove ${NPX_SKILLS} skills`));
  const dur = at(SCENE.park) + HALF - SOURCES_START;
  return (
    <AbsoluteFill>
      <AppStage
        dur={dur}
        enter={-240}
        stills={[
          { at: 0, shot: "launch-packs" },
          { at: b(4) + 4, shot: "launch-pack-remove-plan" },
          { at: b(7) + 3, shot: "launch-pack-removed" },
          { at: b(10) + 6, shot: "launch-packs-after" },
        ]}
        cams={[
          { at: 0, x: 833, y: 500, zoom: 1.2 },
          { at: b(4) + 4, x: 720, y: 440, zoom: 1.5 },
          { at: b(10) + 6, x: 833, y: 420, zoom: 1.2 },
        ]}
        lifts={[
          PACK_NAME,
          PACK_ACTIONS,
          {
            shot: "launch-pack-remove-plan",
            rect: rectOf("launch-pack-remove-plan", "dialog-summary"),
            at: b(5),
            out: b(7) - 4,
            scale: 2.2,
            to: { x: 960, y: 560 },
            tone: color.warn,
            pad: 8,
          },
          {
            shot: "launch-pack-removed",
            rect: rectOf("launch-pack-removed", "dialog-summary"),
            at: b(8) - 6,
            out: b(10) + 2,
            scale: 2.2,
            to: { x: 960, y: 560 },
            tone: color.good,
            pad: 8,
          },
        ]}
        overlay={(toScreen, camScale) => {
          const target = liftedPoint(frame, PACK_ACTIONS, toScreen, camScale, remove.x, remove.y);
          return (
            <Cursor
              toScreen={toScreen}
              show={8}
              hide={b(8)}
              clicks={[b(4), b(7)]}
              stops={[
                { at: 8, x: 900, y: 380 },
                { at: b(4), x: target.x, y: target.y, screen: true },
                { at: b(5) + 6, x: 900, y: 660 },
                { at: b(7), x: confirm.x, y: confirm.y },
              ]}
            />
          );
        }}
      />
      <Headline
        end={dur - HALF}
        cues={[
          { at: 6, line: `*${NPX_SKILLS}* came from that one npx command.` },
          { at: b(7) + 6, line: `+${NPX_SKILLS}+ +skills+ +gone.+` },
        ]}
      />
    </AbsoluteFill>
  );
}

// --- Park --------------------------------------------------------------------------

const PARK_START = at(SCENE.park) - HALF;
const UNUSED_COUNT: Lift = {
  shot: "park-home-before",
  rect: rectOf("park-home-before", `${UNUSED} unused`),
  at: local(SCENE.park, PARK_START)(0) + 10,
  out: local(SCENE.park, PARK_START)(2) - 2,
  scale: 2.4,
  to: { x: 960, y: 560 },
  tone: color.warn,
  pad: 10,
};
const SELECTION: Lift = {
  shot: "park-selected",
  rect: rectOf("park-selected", "selection-bar"),
  at: local(SCENE.park, PARK_START)(6),
  out: local(SCENE.park, PARK_START)(8) + 3,
  scale: 1.7,
  tone: color.accent,
  pad: 4,
};
const PARKED_TOAST: Lift = {
  shot: "park-done",
  rect: rectOf("park-done", "toast"),
  at: local(SCENE.park, PARK_START)(9),
  scale: 1.8,
  // Over the app's own toast, so only the larger copy shows.
  to: { x: 1290, y: 950 },
  tone: color.good,
  pad: 0,
};

function ParkScene() {
  const frame = useCurrentFrame();
  const b = local(SCENE.park, PARK_START);
  const first = center(rectOf("park-unused", "first-checkbox"));
  const last = center(rectOf("park-scrolled", "last-checkbox"));
  const park = center(rectOf("park-selected", `Park ${UNUSED}`));
  const unusedAt = center(UNUSED_COUNT.rect);
  const dur = at(SCENE.payoff) + HALF - PARK_START;
  return (
    <AbsoluteFill>
      <AppStage
        dur={dur}
        enter={-240}
        stills={[
          { at: 0, shot: "park-home-before" },
          { at: b(2) + 3, shot: "park-unused" },
          { at: b(3) + 3, shot: "park-first-checked" },
          { at: b(4), shot: "park-scrolled" },
          { at: b(5) + 3, shot: "park-selected" },
          { at: b(8) + 3, shot: "park-done" },
        ]}
        cams={[
          { at: 0, x: 720, y: 450, zoom: 1 },
          { at: b(2) + 3, x: 620, y: 300, zoom: 1.25 },
          { at: b(4), x: 620, y: 640, zoom: 1.25 },
          { at: b(6), x: 830, y: 640, zoom: 1.3 },
        ]}
        lifts={[UNUSED_COUNT, SELECTION, PARKED_TOAST]}
        overlay={(toScreen, camScale) => {
          const count = liftedPoint(
            frame,
            UNUSED_COUNT,
            toScreen,
            camScale,
            unusedAt.x,
            unusedAt.y,
          );
          const target = liftedPoint(frame, SELECTION, toScreen, camScale, park.x, park.y);
          return (
            <Cursor
              toScreen={toScreen}
              show={b(1)}
              clicks={[b(2), b(3), b(5), b(8)]}
              keys={[{ at: b(5), label: "⇧ Shift" }]}
              stops={[
                { at: b(1), x: 900, y: 300 },
                { at: b(2), x: count.x, y: count.y, screen: true },
                { at: b(3), x: first.x, y: first.y },
                { at: b(5), x: last.x, y: last.y },
                { at: b(8), x: target.x, y: target.y, screen: true },
                // Moves off the toast, so nothing looks like it clicks Undo.
                { at: b(10), x: 700, y: 620, screen: true },
              ]}
            />
          );
        }}
      />
      <Headline
        end={dur - HALF}
        cues={[
          { at: 6, line: `~${UNUSED}~ more, unused for 30 days. *Park* them.` },
          { at: b(8) + 8, line: "+Hidden+ +from+ +agents.+ _Undo_ _any_ _time._" },
        ]}
      />
    </AbsoluteFill>
  );
}

// --- What Claude Code lists now ---------------------------------------------------------

const PAYOFF_START = at(SCENE.payoff) - HALF;
function summary(shot: ShotName, at: number, out: number | undefined, tone: string): Lift {
  return {
    shot,
    rect: rectOf(shot, "listing-summary"),
    at,
    out,
    scale: 1.3,
    to: { x: 960, y: 600 },
    tone,
    pad: 6,
  };
}

function PayoffScene() {
  const b = local(SCENE.payoff, PAYOFF_START);
  const dur = at(SCENE.agents) + HALF - PAYOFF_START;
  return (
    <AbsoluteFill>
      <AppStage
        dur={dur}
        enter={-240}
        stills={[
          { at: 0, shot: "launch-listing" },
          { at: b(8), shot: "park-listing" },
        ]}
        cams={[{ at: 0, x: 720, y: 300, zoom: 1.1 }]}
        lifts={[
          summary("launch-listing", b(0) + 6, b(8) - 4, color.warn),
          summary("park-listing", b(8) + 2, undefined, color.good),
        ]}
      />
      <Headline
        end={dur - HALF}
        cues={[
          { at: 6, line: `Claude Code saw ~${DESCRIBED}~ of ${LISTED} descriptions.` },
          { at: b(8) + 2, line: `Now it sees +all+ +${LISTED_AFTER}.+` },
        ]}
      />
    </AbsoluteFill>
  );
}

// --- Agents ------------------------------------------------------------------------

const AGENTS_START = at(SCENE.agents) - HALF;
const PROMPT = "park the skills I haven't used in 30 days";
/** The MCP server parks at most 100 skills a call (`MAX_BATCH_ITEMS` in skill-studio-core). */
const PARK_CALLS = Array.from({ length: Math.ceil(UNUSED / 100) }, (_, i) =>
  Math.min(100, UNUSED - i * 100),
);

function AgentsScene() {
  const frame = useCurrentFrame();
  const b = local(SCENE.agents, AGENTS_START);
  const end = at(SCENE.end) + HALF - AGENTS_START;
  const typed = Math.max(0, Math.min(PROMPT.length, Math.floor((frame - b(0) - 6) / 2)));
  const call = settle(frame, b(3) + 4);
  const done = settle(frame, b(4));
  const icons = b(6) + 6;
  // A slow push-in, so the frame never sits still while the icons are read.
  const push = mix(
    ramp(frame, 0, end, (t) => t),
    1,
    1.04,
  );
  return (
    <AbsoluteFill style={{ transform: `scale(${push})`, transformOrigin: "50% 55%" }}>
      <Headline
        end={end}
        cues={[
          { at: 0, line: "Or ask your *agent* to clean up." },
          { at: icons, line: `In _any_ _of_ _these_ _${AGENTS.length}_ _agents._` },
        ]}
      />
      <div
        style={{
          position: "absolute",
          left: COLUMN,
          top: 220,
          width: 1920 - COLUMN - 140,
          padding: "32px 44px",
          borderRadius: 20,
          background: "#0c0c10",
          border: "1px solid rgba(255,255,255,0.1)",
          boxShadow: "0 40px 120px rgba(0,0,0,0.6)",
          fontFamily: mono,
          fontSize: 38,
          lineHeight: 1.7,
          color: color.text,
        }}
      >
        <div>
          <span style={{ color: color.accent }}>› </span>
          {PROMPT.slice(0, typed)}
          {typed < PROMPT.length && <span>▍</span>}
        </div>
        <div style={{ opacity: call, color: color.muted }}>
          <span style={{ color: color.good }}>⏺ </span>skill-studio · park{" "}
          <span style={{ color: color.text }}>{PARK_CALLS.join(" + ")}</span>
        </div>
        <div style={{ opacity: done }}>
          <span style={{ color: color.good }}>✓ </span>Parked {UNUSED}.{" "}
          <span style={{ color: color.muted }}>Undo any time with unpark.</span>
        </div>
      </div>
      <div
        style={{
          position: "absolute",
          left: 0,
          right: 0,
          top: 640,
          display: "flex",
          justifyContent: "center",
          gap: 40,
        }}
      >
        {AGENTS.map((agent, i) => {
          const t = settle(frame, icons + i * 4, 170);
          return (
            <div
              key={agent}
              style={{
                width: 176,
                height: 176,
                borderRadius: 40,
                display: "flex",
                alignItems: "center",
                justifyContent: "center",
                background: color.surface,
                border: `2px solid color-mix(in oklch, ${color.accent} 45%, transparent)`,
                color: color.text,
                transform: `translate3d(0, ${(1 - t) * 30}px, 0) scale(${mix(t, 0.85, 1)})`,
                opacity: t,
              }}
            >
              <HarnessIcon harness={agent} size={92} />
            </div>
          );
        })}
      </div>
    </AbsoluteFill>
  );
}

// --- End ---------------------------------------------------------------------------

const END_START = at(SCENE.end) - HALF;
function EndScene() {
  const frame = useCurrentFrame();
  const hit = at(SCENE.hit) - END_START;
  const lockup = settle(frame, 0);
  const url = settle(frame, hit, 200);
  return (
    <AbsoluteFill style={{ alignItems: "center", justifyContent: "center", gap: 34 }}>
      <div
        style={{
          display: "flex",
          alignItems: "center",
          gap: 34,
          transform: `scale(${mix(lockup, 0.94, 1)})`,
        }}
      >
        <Img
          src={staticFile("launch/skill-studio-logo.png")}
          style={{ width: 168, height: 168, borderRadius: 38 }}
        />
        <div
          style={{
            fontFamily: sans,
            fontSize: 150,
            fontWeight: 750,
            letterSpacing: "-0.045em",
            color: color.text,
          }}
        >
          Skill Studio
        </div>
      </div>
      <Kinetic
        line="Free and open source. _App,_ _CLI_ _and_ _MCP_ _server._"
        at={10}
        size={48}
        style={{ fontWeight: 500 }}
      />
      <div
        style={{
          marginTop: 14,
          padding: "18px 40px",
          borderRadius: 999,
          background: color.text,
          color: color.bg,
          fontFamily: mono,
          fontSize: 56,
          fontWeight: 600,
          transform: `scale(${mix(url, 0.9, 1)})`,
          opacity: url,
        }}
      >
        useskillstudio.com
      </div>
    </AbsoluteFill>
  );
}

// --- Composition -------------------------------------------------------------------

const WHIPS = [SCENE.fix, SCENE.sources, SCENE.park, SCENE.payoff, SCENE.agents, SCENE.end].map(at);
const AGENT_TYPE_START = at(SCENE.agents) + 6;
const fixAt = (n: number) => at(SCENE.fix + n);
const sourceAt = (n: number) => at(SCENE.sources + n);
const parkAt = (n: number) => at(SCENE.park + n);

const CUES: Cue[] = [
  { at: WALL_OUT - 14, sfx: "swoosh-up", volume: 0.5 },
  { at: G.drop, sfx: "impact", volume: 0.6 },
  ...WHIPS.map((at) => ({ at: at - 12, sfx: "whoosh" as const, volume: 0.45 })),
  { at: fixAt(5), sfx: "click", volume: 0.8 },
  { at: fixAt(8), sfx: "click", volume: 0.8 },
  { at: fixAt(10), sfx: "click", volume: 0.8 },
  { at: fixAt(11), sfx: "chime", volume: 0.5 },
  { at: sourceAt(4), sfx: "click", volume: 0.8 },
  { at: sourceAt(7), sfx: "click", volume: 0.8 },
  { at: sourceAt(8) - 6, sfx: "pop", volume: 0.55 },
  { at: parkAt(2), sfx: "click", volume: 0.8 },
  { at: parkAt(3), sfx: "click", volume: 0.7 },
  { at: parkAt(5), sfx: "click", volume: 0.7 },
  { at: parkAt(8), sfx: "click", volume: 0.8 },
  { at: parkAt(9), sfx: "pop", volume: 0.6 },
  { at: at(SCENE.payoff + 8) + 2, sfx: "chime", volume: 0.45 },
  ...Array.from({ length: Math.ceil(PROMPT.length / 3) }, (_, i) => ({
    at: AGENT_TYPE_START + i * 6,
    sfx: "tick" as const,
    volume: 0.5,
  })),
  { at: at(SCENE.agents + 4), sfx: "chime", volume: 0.45 },
  { at: at(SCENE.hit), sfx: "impact", volume: 0.4 },
];

export function LaunchVideo() {
  return (
    <AbsoluteFill style={{ background: color.bg }}>
      <Backdrop />
      <Scene id="problem" from={0} to={G.drop} inEdge="none" outEdge="cut">
        <ProblemScene />
      </Scene>
      <Scene id="reveal" from={G.drop} to={at(SCENE.fix)} inEdge="cut">
        <RevealScene />
      </Scene>
      <Scene id="fix" from={at(SCENE.fix)} to={at(SCENE.sources)}>
        <FixScene />
      </Scene>
      <Scene id="sources" from={at(SCENE.sources)} to={at(SCENE.park)}>
        <SourcesScene />
      </Scene>
      <Scene id="park" from={at(SCENE.park)} to={at(SCENE.payoff)}>
        <ParkScene />
      </Scene>
      <Scene id="payoff" from={at(SCENE.payoff)} to={at(SCENE.agents)}>
        <PayoffScene />
      </Scene>
      <Scene id="agents" from={at(SCENE.agents)} to={at(SCENE.end)}>
        <AgentsScene />
      </Scene>
      <Scene id="end" from={at(SCENE.end)} to={LAUNCH_FRAMES} outEdge="none">
        <EndScene />
      </Scene>
      <Flash at={G.drop} strength={0.2} />
      <Soundtrack music="launch-music.mp3" trim={145} end={LAUNCH_FRAMES} cues={CUES} />
    </AbsoluteFill>
  );
}
