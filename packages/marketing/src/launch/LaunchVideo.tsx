// ============================================================================
// Skill Studio - launch video for X (16:9, 45 s, 126 BPM)
//
// The idea: "You probably have too many skills." The first 11 seconds show the
// clutter and what it costs; the rest shows Skill Studio removing each pain, in
// one session on one Mac, so every screen shows the result of the one before.
// Locked to the soundtrack's beat grid (audio/launch-music.mp3, Eleven Music,
// disco house, trimmed 230 frames so the groove starts on frame 686; one
// beat = 28.59 frames).
//   bars -6..0  the problem, on the skill folders of one Mac: the hook; skills
//               installed last year and never used; a pack one npx run added;
//               skills not up to spec; Claude Code lists most with a name only
//   bars 0-2    title; the app for you, the CLI and MCP server for your agents
//   bars 2-5    Home names the broken skills; relink one
//   bars 5-8    the npx pack in Packs; remove it
//   bars 8-11   park the rest that were not used
//   bars 11-13  what Claude Code lists now
//   bars 13-15  the agent can clean up through MCP, in every agent
//   bars 15-    end card, URL on the final hit (bar 16)
// Every number on screen is read from the capture (shots.json labels and
// estate.json), so a recapture cannot leave a caption behind. See src/launch/FACTS.md.
// ============================================================================

import type { AgentId } from "@skill-studio/lib";
import type { ReactNode } from "react";
import { AbsoluteFill, Easing, Img, staticFile, useCurrentFrame } from "remotion";

import { HarnessIcon } from "../../../../apps/desktop/src/components/ui/HarnessIcon";
import estate from "../../capture/public/launch/estate.json";

import {
  AppStage,
  Backdrop,
  barAt,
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
const NAME_ONLY = countIn("launch-home", /^Claude Code \d+ in skill list, (\d+) name only/);
const DESCRIBED = countIn("launch-listing", /^Full description (\d+), Name only \d+$/);
/** Left unused after the pack is gone, and what Claude Code lists after the park. */
const UNUSED = countIn("park-home-before", /^(\d+) unused$/);
const LISTED_AFTER = countIn("park-home", /^Claude Code (\d+) in skill list \d+ uses$/);

export const LAUNCH_FRAMES = 2686;

const G: Grid = { drop: 686, beat: 28.59 };
const B = (bar: number) => barAt(G, bar);
const HALF = WHIP / 2;
/** Frames from a scene's first frame to beat `n` after bar `bar`. */
const local = (bar: number, start: number) => (n: number) => beatAt(G, bar * 4 + n) - start;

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
const FORGOT = B(-5);
const NPX = B(-4);
const SPEC = beatAt(G, -10);
const READS = beatAt(G, -6);

function ProblemScene() {
  const frame = useCurrentFrame();
  const hookOut = settle(frame, FORGOT - 8, 150);
  const away = ramp(frame, WALL_OUT, G.drop, (t) => t * t);
  const out = ramp(frame, 0, FORGOT + 24, Easing.bezier(0.45, 0, 0.15, 1));
  const npx = settle(frame, NPX, 110) - settle(frame, SPEC - 4, 110);
  const spec = settle(frame, SPEC - 4, 110) - settle(frame, READS - 6, 110);
  const cam = blend([
    [CAM_FOLDER, (1 - out) * (1 - npx - spec)],
    [CAM_WALL, out * (1 - npx - spec)],
    [CAM_NPX, npx],
    [CAM_SPEC, spec],
  ]);
  return (
    <AbsoluteFill>
      <SkillWall
        // A slow push-in while the terminal is read, so the hold never sits still.
        cam={{
          ...cam,
          zoom: cam.zoom * mix(away, 1, 0.03) * (1 + 0.05 * npx * ramp(frame, NPX, SPEC, (t) => t)),
        }}
        focus={{
          forgotten: ramp(frame, FORGOT + 2, FORGOT + 20) - ramp(frame, NPX - 6, NPX + 8),
          pack: ramp(frame, NPX + 6, NPX + 24) - ramp(frame, SPEC - 8, SPEC + 6),
          offSpec: ramp(frame, SPEC + 2, SPEC + 20) - ramp(frame, READS - 8, READS + 6),
          read: ramp(frame, READS + 8, WALL_OUT - 20, (t) => t),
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
          { at: FORGOT, line: "The ones you installed ~last~ ~year~ and forgot." },
          { at: NPX, line: "The ones that snuck in when your agent ran *npx.*" },
          { at: SPEC, line: "The ones that !aren't! !up! !to! !spec.!" },
          {
            at: READS,
            line: `Claude Code sees *${LISTED}.* ~${NAME_ONLY}~ lose their description.`,
          },
        ]}
      />
    </AbsoluteFill>
  );
}

// --- Drop: the app for you, the CLI and MCP server for your agents ------------------------

/**
 * The line `skill-studio listing` prints for Claude Code (format of `apps/cli/src/output.rs`),
 * filled from the listing the capture read off the Agents page.
 */
const CLI = estate.claudeListing;
const CLI_LINE: { text: string; strong?: boolean }[] = [
  {
    text: `claude-code global: budget ${CLI.budget} ${CLI.unit}, full listing ${CLI.fullSize} ${CLI.unit}. `,
  },
  { text: `Described ${CLI.described},`, strong: true },
  { text: ` truncated ${CLI.truncated}, ` },
  { text: `name only ${CLI.nameOnly},`, strong: true },
  { text: ` omitted ${CLI.omitted}, hidden ${CLI.hidden}.` },
];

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
  // Local frame 0 is the drop. The logo holds one beat, then the three ways in.
  const frame = useCurrentFrame();
  const b = (n: number) => Math.round(n * G.beat);
  const land = settle(frame, 0, 160);
  const leave = settle(frame, b(1.2), 150);
  const panels = b(1.5);
  const lines = b(1.4);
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
            ramp(frame, panels, b(8), (t) => t),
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
            <div style={{ color: color.text }}>$ skill-studio listing</div>
            <div>
              {CLI_LINE.map((part) => (
                <span
                  key={part.text}
                  style={part.strong ? { color: color.text, fontWeight: 700 } : undefined}
                >
                  {part.text}
                </span>
              ))}
            </div>
          </PanelText>
        </Panel>
        <Panel at={panels + 16} label="MCP server" title="Your agent" width={460}>
          <PanelText at={panels + 28}>
            <div style={{ color: color.text }}>› which skills are broken?</div>
            <div>
              <span style={{ color: color.good }}>⏺ </span>skill-studio · diagnose
            </div>
            <div style={{ color: color.text, fontWeight: 700 }}>{BROKEN} broken.</div>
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
        <Kinetic line="Every skill on your Mac." at={lines} out={b(8) - 10} size={72} />
        <Kinetic
          line="For you *and* *your* *agents.*"
          at={lines + b(1)}
          out={b(8) - 10}
          size={72}
        />
      </div>
    </AbsoluteFill>
  );
}

// --- Fix -----------------------------------------------------------------------------

const FIX_START = B(2) - HALF;
const BROKEN_ROWS: Lift = {
  shot: "launch-home",
  // The four broken rows of Home's lead card.
  rect: { x: 265, y: 142, w: 960, h: 136 },
  at: local(2, FIX_START)(1),
  out: local(2, FIX_START)(4) + 2,
  scale: 1.8,
  to: { x: 960, y: 620 },
  tone: color.poor,
};
const WARNING: Lift = {
  shot: "launch-skill",
  // The red line under the skill's description.
  rect: { x: 258, y: 168, w: 410, h: 24 },
  at: local(2, FIX_START)(5),
  out: local(2, FIX_START)(7) - 4,
  scale: 2.2,
  to: { x: 960, y: 330 },
  tone: color.poor,
};

function FixScene() {
  const frame = useCurrentFrame();
  const b = local(2, FIX_START);
  const dur = B(5) + HALF - FIX_START;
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
        // The camera moves to where Locations will be as the row is clicked, and the skill page
        // appears once it is there: the Agents rows above Locations, with Codex's estimated
        // length, are never on screen.
        stills={[
          { at: 0, shot: "launch-home" },
          { at: b(5) - 2, shot: "launch-skill" },
          { at: b(7) + 3, shot: "launch-fix-menu" },
          { at: b(8) + 3, shot: "launch-fixed" },
        ]}
        cams={[
          { at: 0, x: 720, y: 450, zoom: 1 },
          { at: b(4), x: 700, y: 640, zoom: 1.7 },
          { at: b(8) + 3, x: 700, y: fixedRow.y + 40, zoom: 1.7 },
        ]}
        lifts={[
          BROKEN_ROWS,
          WARNING,
          {
            shot: "launch-fixed",
            // The project's Claude Code copy, now with no "Broken link".
            rect: { x: 258, y: fixedRow.y - 44, w: 520, h: 76 },
            at: b(9),
            scale: 1.1,
            to: { x: 960, y: 620 },
            tone: color.good,
          },
        ]}
        overlay={(toScreen, camScale) => {
          const row = liftedPoint(frame, BROKEN_ROWS, toScreen, camScale, 350, 226);
          return (
            <Cursor
              toScreen={toScreen}
              show={b(2)}
              hide={b(9)}
              clicks={[b(4), b(7), b(8)]}
              stops={[
                { at: b(2), x: 760, y: 600 },
                { at: b(4), x: row.x, y: row.y, screen: true },
                // Waits at a fixed point on screen while the camera moves.
                { at: b(5), x: 1250, y: 820, screen: true },
                { at: b(7), x: more.x, y: more.y },
                { at: b(8), x: relink.x, y: relink.y },
              ]}
            />
          );
        }}
      />
      <Headline
        end={dur - HALF}
        cues={[
          { at: 6, line: `Home names the !${BROKEN}! broken skills.` },
          { at: b(5), line: "Relink one." },
          { at: b(8) + 6, line: "+Fixed.+ _The_ _link_ _works_ _again._" },
        ]}
      />
    </AbsoluteFill>
  );
}

// --- Where each skill came from -------------------------------------------------------

const SOURCES_START = B(5) - HALF;
const PACK_RECT = rectOf("launch-packs", "skillhub/cloud");
const PACK_ROW: Lift = {
  shot: "launch-packs",
  rect: PACK_RECT,
  at: local(5, SOURCES_START)(1),
  out: local(5, SOURCES_START)(4) + 4,
  scale: 1.3,
  to: { x: 960, y: 560 },
  tone: color.accent,
  pad: 2,
};

function SourcesScene() {
  const frame = useCurrentFrame();
  const b = local(5, SOURCES_START);
  // Every row has its Remove button in the same column.
  const column = rectOf("launch-packs", "Remove");
  const remove = { x: column.x + column.w / 2, y: PACK_RECT.y + PACK_RECT.h / 2 };
  const confirm = center(rectOf("launch-pack-remove-plan", `Remove ${NPX_SKILLS} skills`));
  const dur = B(8) + HALF - SOURCES_START;
  return (
    <AbsoluteFill>
      <AppStage
        dur={dur}
        enter={-240}
        stills={[
          { at: 0, shot: "launch-packs" },
          { at: b(4) + 4, shot: "launch-pack-remove-plan" },
          { at: b(7) + 3, shot: "launch-pack-removed" },
          { at: b(9) + 6, shot: "launch-packs-after" },
        ]}
        cams={[
          { at: 0, x: 833, y: 500, zoom: 1.2 },
          { at: b(4) + 4, x: 720, y: 440, zoom: 1.5 },
          { at: b(9) + 6, x: 833, y: 420, zoom: 1.2 },
        ]}
        lifts={[
          PACK_ROW,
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
            out: b(9) + 2,
            scale: 2.2,
            to: { x: 960, y: 560 },
            tone: color.good,
            pad: 8,
          },
        ]}
        overlay={(toScreen, camScale) => {
          const target = liftedPoint(frame, PACK_ROW, toScreen, camScale, remove.x, remove.y);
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
          { at: b(7) + 6, line: `Remove the pack: +${NPX_SKILLS}+ +skills+ +gone.+` },
        ]}
      />
    </AbsoluteFill>
  );
}

// --- Park --------------------------------------------------------------------------

const PARK_START = B(8) - HALF;
const UNUSED_COUNT: Lift = {
  shot: "park-home-before",
  rect: rectOf("park-home-before", `${UNUSED} unused`),
  at: local(8, PARK_START)(0) + 10,
  out: local(8, PARK_START)(2) - 2,
  scale: 2.4,
  to: { x: 960, y: 560 },
  tone: color.warn,
  pad: 10,
};
const SELECTION: Lift = {
  shot: "park-selected",
  rect: rectOf("park-selected", "selection-bar"),
  at: local(8, PARK_START)(6),
  out: local(8, PARK_START)(7) + 3,
  scale: 1.7,
  tone: color.accent,
  pad: 4,
};
const PARKED_TOAST: Lift = {
  shot: "park-done",
  rect: rectOf("park-done", "toast"),
  at: local(8, PARK_START)(8),
  scale: 1.8,
  // Over the app's own toast, so only the larger copy shows.
  to: { x: 1290, y: 950 },
  tone: color.good,
  pad: 0,
};

function ParkScene() {
  const frame = useCurrentFrame();
  const b = local(8, PARK_START);
  const first = center(rectOf("park-unused", "first-checkbox"));
  const last = center(rectOf("park-scrolled", "last-checkbox"));
  const park = center(rectOf("park-selected", `Park ${UNUSED}`));
  const undo = center(rectOf("park-done", "Undo"));
  const unusedAt = center(UNUSED_COUNT.rect);
  const dur = B(11) + HALF - PARK_START;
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
          { at: b(7) + 3, shot: "park-done" },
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
          const undoAt = liftedPoint(frame, PARKED_TOAST, toScreen, camScale, undo.x, undo.y);
          return (
            <Cursor
              toScreen={toScreen}
              show={b(1)}
              clicks={[b(2), b(3), b(5), b(7)]}
              keys={[{ at: b(5), label: "⇧ Shift" }]}
              stops={[
                { at: b(1), x: 900, y: 300 },
                { at: b(2), x: count.x, y: count.y, screen: true },
                { at: b(3), x: first.x, y: first.y },
                { at: b(5), x: last.x, y: last.y },
                { at: b(7), x: target.x, y: target.y, screen: true },
                { at: b(10), x: undoAt.x, y: undoAt.y, screen: true },
              ]}
            />
          );
        }}
      />
      <Headline
        end={dur - HALF}
        cues={[
          { at: 6, line: `~${UNUSED}~ more, unused for 30 days. *Park* them.` },
          { at: b(7) + 8, line: "+Parked.+ _Undo_ _brings_ _them_ _back._" },
        ]}
      />
    </AbsoluteFill>
  );
}

// --- What Claude Code lists now ---------------------------------------------------------

const PAYOFF_START = B(11) - HALF;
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
  const b = local(11, PAYOFF_START);
  const dur = B(13) + HALF - PAYOFF_START;
  return (
    <AbsoluteFill>
      <AppStage
        dur={dur}
        enter={-240}
        stills={[
          { at: 0, shot: "launch-listing" },
          { at: b(4), shot: "park-listing" },
        ]}
        cams={[{ at: 0, x: 720, y: 300, zoom: 1.1 }]}
        lifts={[
          summary("launch-listing", b(0) + 6, b(4) - 4, color.warn),
          summary("park-listing", b(4) + 2, undefined, color.good),
        ]}
      />
      <Headline
        end={dur - HALF}
        cues={[
          { at: 6, line: `Before: ~${DESCRIBED}~ of ${LISTED} described.` },
          { at: b(4) + 2, line: `Now: +${LISTED_AFTER}+ of +${LISTED_AFTER}.+` },
        ]}
      />
    </AbsoluteFill>
  );
}

// --- Agents ------------------------------------------------------------------------

const AGENTS_START = B(13) - HALF;
const PROMPT = "park the skills I haven't used in 30 days";
/** The MCP server parks at most 100 skills a call (`MAX_BATCH_ITEMS` in skill-studio-core). */
const PARK_CALLS = Array.from({ length: Math.ceil(UNUSED / 100) }, (_, i) =>
  Math.min(100, UNUSED - i * 100),
);

function AgentsScene() {
  const frame = useCurrentFrame();
  const b = local(13, AGENTS_START);
  const typed = Math.max(0, Math.min(PROMPT.length, Math.floor((frame - b(0) - 6) / 2)));
  const call = settle(frame, b(3) + 4);
  const done = settle(frame, b(4));
  const icons = b(4) + 6;
  // A slow push-in, so the frame never sits still while the icons are read.
  const push = mix(
    ramp(frame, 0, B(15) + HALF - AGENTS_START, (t) => t),
    1,
    1.04,
  );
  return (
    <AbsoluteFill style={{ transform: `scale(${push})`, transformOrigin: "50% 55%" }}>
      <Headline
        end={B(15) + HALF - AGENTS_START}
        cues={[
          { at: 0, line: "Or ask your *agent* to clean up." },
          { at: icons, line: "In _every_ _agent_ _you_ _use._" },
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

const END_START = B(15) - HALF;
function EndScene() {
  const frame = useCurrentFrame();
  const hit = B(16) - END_START;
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

const WHIPS = [B(2), B(5), B(8), B(11), B(13), B(15)];
const AGENT_TYPE_START = AGENTS_START + local(13, AGENTS_START)(0) + 6;
const fixAt = (n: number) => FIX_START + local(2, FIX_START)(n);
const sourceAt = (n: number) => SOURCES_START + local(5, SOURCES_START)(n);
const parkAt = (n: number) => PARK_START + local(8, PARK_START)(n);

const CUES: Cue[] = [
  { at: WALL_OUT - 14, sfx: "swoosh-up", volume: 0.5 },
  { at: G.drop, sfx: "impact", volume: 0.6 },
  ...WHIPS.map((at) => ({ at: at - 12, sfx: "whoosh" as const, volume: 0.45 })),
  { at: fixAt(4), sfx: "click", volume: 0.8 },
  { at: fixAt(7), sfx: "click", volume: 0.8 },
  { at: fixAt(8), sfx: "click", volume: 0.8 },
  { at: fixAt(9), sfx: "chime", volume: 0.5 },
  { at: sourceAt(4), sfx: "click", volume: 0.8 },
  { at: sourceAt(7), sfx: "click", volume: 0.8 },
  { at: sourceAt(8) - 6, sfx: "pop", volume: 0.55 },
  { at: parkAt(2), sfx: "click", volume: 0.8 },
  { at: parkAt(3), sfx: "click", volume: 0.7 },
  { at: parkAt(5), sfx: "click", volume: 0.7 },
  { at: parkAt(7), sfx: "click", volume: 0.8 },
  { at: parkAt(8), sfx: "pop", volume: 0.6 },
  { at: PAYOFF_START + local(11, PAYOFF_START)(4) + 2, sfx: "chime", volume: 0.45 },
  ...Array.from({ length: Math.ceil(PROMPT.length / 3) }, (_, i) => ({
    at: AGENT_TYPE_START + i * 6,
    sfx: "tick" as const,
    volume: 0.5,
  })),
  { at: AGENTS_START + local(13, AGENTS_START)(4), sfx: "chime", volume: 0.45 },
  { at: B(16), sfx: "impact", volume: 0.4 },
];

export function LaunchVideo() {
  return (
    <AbsoluteFill style={{ background: color.bg }}>
      <Backdrop />
      <Scene id="problem" from={0} to={G.drop} inEdge="none" outEdge="cut">
        <ProblemScene />
      </Scene>
      <Scene id="reveal" from={G.drop} to={B(2)} inEdge="cut">
        <RevealScene />
      </Scene>
      <Scene id="fix" from={B(2)} to={B(5)}>
        <FixScene />
      </Scene>
      <Scene id="sources" from={B(5)} to={B(8)}>
        <SourcesScene />
      </Scene>
      <Scene id="park" from={B(8)} to={B(11)}>
        <ParkScene />
      </Scene>
      <Scene id="payoff" from={B(11)} to={B(13)}>
        <PayoffScene />
      </Scene>
      <Scene id="agents" from={B(13)} to={B(15)}>
        <AgentsScene />
      </Scene>
      <Scene id="end" from={B(15)} to={LAUNCH_FRAMES} outEdge="none">
        <EndScene />
      </Scene>
      <Flash at={G.drop} strength={0.2} />
      <Soundtrack music="launch-music.mp3" trim={230} end={LAUNCH_FRAMES} cues={CUES} />
    </AbsoluteFill>
  );
}
