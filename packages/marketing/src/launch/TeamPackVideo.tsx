// ============================================================================
// Skill Studio - "Get the team's AI skills" (for coworkers in any role, 55 s)
//
// Plain words, no code. Locked to audio/team-music.mp3 (Eleven Music, warm
// electronic pop, 120 BPM), trimmed 4.038 s so the groove starts on frame 720;
// one beat = 30 frames, one bar = 120 frames.
//   bars -6..0  title, what a skill is, one card per team in two rows
//   bars 0-2    "No more": zip files, wrong folders, old versions
//   bars 2-9    three clicks in Skill Studio
//   bars 9-11   ask your assistant to use one
//   bars 11-15  updates arrive; your own edits stay
//   bars 15-17  what to ask for the first time
//   bars 17-    end card, final hit on bar 20
// ============================================================================

import { Calculator, Code2, Handshake, LifeBuoy, Megaphone, PenTool } from "lucide-react";
import { AbsoluteFill, useCurrentFrame } from "remotion";

import {
  AppStage,
  Backdrop,
  barAt,
  beatAt,
  center,
  Cursor,
  Headline,
  Kinetic,
  liftedPoint,
  rectOf,
  Scene,
  settle,
  Soundtrack,
  WHIP,
} from "./launch-engine";
import type { Cue, Grid, Lift } from "./launch-engine";
import { color, sans } from "./launch-theme";
import { ChatThread, Checklist, Drift, EndCard, RoleCard, TitleCard } from "./team-pieces";

export const TEAM_PACK_FRAMES = 3200;

/** `owner`: who coworkers ask for setup help. `pack`: the pack to paste. */
export type TeamPackProps = { owner: string; pack: string };

const G: Grid = { drop: 720, beat: 30 };
const B = (bar: number) => barAt(G, bar);
const HALF = WHIP / 2;
const local = (bar: number, start: number) => (n: number) => beatAt(G, bar * 4 + n) - start;

const ROLES = [
  {
    icon: <Megaphone size={30} />,
    role: "Marketing",
    skill: "brand-voice",
    text: "Write in Acme's voice: plain, warm, no jargon.",
  },
  {
    icon: <Handshake size={30} />,
    role: "Sales",
    skill: "sales-call-notes",
    text: "Turn a call into next steps and risks.",
  },
  {
    icon: <LifeBuoy size={30} />,
    role: "Support",
    skill: "support-reply",
    text: "Draft a reply that follows the refund policy.",
  },
  {
    icon: <Calculator size={30} />,
    role: "Finance",
    skill: "monthly-close",
    text: "Check the month-end list and flag gaps.",
  },
  {
    icon: <PenTool size={30} />,
    role: "Design",
    skill: "figma-handoff",
    text: "Write a handoff from a Figma link.",
  },
  {
    icon: <Code2 size={30} />,
    role: "Engineering",
    skill: "pr-review",
    text: "Review a pull request with the team checklist.",
  },
];

const WHAT_START = B(-4) - HALF;
function WhatScene() {
  const start = WHAT_START;
  // One row with each headline. Cards in a row follow each other by 5 frames.
  const cardAt = (i: number) => beatAt(G, i < 3 ? -13 : -6) - start + (i % 3) * 5;
  return (
    <AbsoluteFill>
      <Drift dur={G.drop - start}>
        {ROLES.map((r, i) => (
          <RoleCard
            key={r.role}
            {...r}
            at={cardAt(i)}
            x={140 + (i % 3) * 556}
            y={330 + Math.floor(i / 3) * 268}
          />
        ))}
      </Drift>
      <Headline
        end={G.drop - start - 10}
        cues={[
          { at: 10, line: "A skill is a saved how-to _for_ _your_ _AI_ _assistant._" },
          { at: beatAt(G, -6) - start, line: "Your team wrote one for *each* *job.*" },
        ]}
      />
    </AbsoluteFill>
  );
}

const OLD_WAYS = ["a zip file in chat", "the wrong folder", "last month's version"];

function NoMoreScene() {
  const frame = useCurrentFrame();
  const b = local(0, G.drop);
  return (
    <AbsoluteFill style={{ justifyContent: "center", paddingLeft: 160, gap: 34 }}>
      <Kinetic
        line="No more:"
        at={b(0) + 4}
        size={60}
        style={{ color: color.muted, fontWeight: 600 }}
      />
      {OLD_WAYS.map((way, i) => {
        const t = settle(frame, b(1) + i * 5);
        const strike = settle(frame, b(4) + i * 15, 220);
        return (
          <div
            key={way}
            style={{
              position: "relative",
              alignSelf: "flex-start",
              opacity: t,
              transform: `translate3d(0, ${(1 - t) * 24}px, 0)`,
            }}
          >
            <span
              style={{
                fontFamily: sans,
                fontSize: 72,
                fontWeight: 700,
                letterSpacing: "-0.03em",
                color: strike > 0.5 ? color.faint : color.text,
              }}
            >
              {way}
            </span>
            <div
              style={{
                position: "absolute",
                left: -10,
                right: -10,
                top: "54%",
                height: 7,
                borderRadius: 4,
                background: color.poor,
                transformOrigin: "left",
                transform: `scaleX(${strike})`,
              }}
            />
          </div>
        );
      })}
    </AbsoluteFill>
  );
}

const STEPS_START = B(2) - HALF;
function StepsScene({ pack }: { pack: string }) {
  const b = local(2, STEPS_START);
  const packsNav = center(rectOf("team-packs-before", "Packs"));
  const input = center(rectOf("team-packs-before", "Pack source"));
  const addPack = center(rectOf("team-packs-typed", "Add pack"));
  const addEight = center(rectOf("team-add-plan", "Add 8 skills"));
  const dur = B(9) + HALF - STEPS_START;
  return (
    <AbsoluteFill>
      <AppStage
        dur={dur}
        enter={-240}
        stills={[
          { at: 0, shot: "team-packs-before" },
          { at: b(9), shot: "team-packs-typed" },
          { at: b(11) + 4, shot: "team-add-plan" },
          { at: b(17) + 3, shot: "team-add-done" },
          { at: b(22), shot: "team-skills-after" },
        ]}
        cams={[
          { at: 0, x: 720, y: 450, zoom: 1 },
          { at: b(1), x: 420, y: 220, zoom: 1.6 },
          { at: b(6), x: 520, y: 160, zoom: 1.85 },
          { at: b(11) + 4, x: 720, y: 440, zoom: 1.55 },
          { at: b(22) - 6, x: 560, y: 300, zoom: 1.7 },
        ]}
        lifts={[
          {
            shot: "team-packs-before",
            rect: rectOf("team-packs-before", "Packs"),
            at: b(3) + 6,
            out: b(5) + 10,
            scale: 1.7,
            tone: color.accent,
          },
          {
            shot: "team-add-plan",
            rect: { x: 464, y: 246, w: 512, h: 408 },
            at: b(13),
            out: b(16) - 6,
            scale: 1.2,
            to: { x: 960, y: 620 },
            tone: color.accent,
            pad: 0,
          },
        ]}
        overlay={(toScreen) => (
          <Cursor
            toScreen={toScreen}
            show={b(1)}
            hide={b(18)}
            clicks={[b(3), b(8), b(11), b(17)]}
            stops={[
              { at: b(1), x: 420, y: 400 },
              { at: b(3), x: packsNav.x, y: packsNav.y },
              { at: b(8), x: input.x, y: input.y },
              { at: b(11), x: addPack.x, y: addPack.y },
              { at: b(16), x: 860, y: 540 },
              { at: b(17), x: addEight.x, y: addEight.y },
            ]}
          />
        )}
      />
      <Headline
        end={dur - HALF}
        cues={[
          { at: 10, line: "*1.* Open Skill Studio. Click Packs." },
          { at: b(6), line: `*2.* Paste ${pack}. Click Add pack.` },
          { at: b(13), line: "*3.* Read the list. Click Add." },
          { at: b(18), line: "+Done.+ _That's_ _it._" },
          { at: b(22), line: "Your team's skills are ready." },
        ]}
      />
    </AbsoluteFill>
  );
}

const USE_START = B(9) - HALF;
function UseScene() {
  const b = local(9, USE_START);
  return (
    <AbsoluteFill>
      <ChatThread
        top={330}
        size={44}
        messages={[
          { at: b(1), who: "You", mine: true, text: "Rewrite this launch email with brand-voice." },
          { at: b(3), who: "AI assistant", text: "Done, with brand-voice. Plain and warm." },
        ]}
      />
      <Headline
        end={b(8) + HALF}
        cues={[
          { at: 10, line: "Ask your assistant to use one." },
          { at: b(5), line: "Or let it pick the right skill _on_ _its_ _own._" },
        ]}
      />
    </AbsoluteFill>
  );
}

const UPDATES_START = B(11) - HALF;
const UPDATE_ROW: Lift = {
  shot: "later-packs-checked",
  rect: rectOf("later-packs-checked", "acme/team-skills"),
  at: local(11, UPDATES_START)(1),
  out: local(11, UPDATES_START)(5) + 4,
  scale: 1.3,
  to: { x: 960, y: 560 },
  tone: color.accent,
  pad: 2,
};

function UpdatesScene() {
  const frame = useCurrentFrame();
  const b = local(11, UPDATES_START);
  const update = center(rectOf("later-packs-checked", "Update"));
  const dur = B(15) + HALF - UPDATES_START;
  return (
    <AbsoluteFill>
      <AppStage
        dur={dur}
        enter={-240}
        stills={[
          { at: 0, shot: "later-packs-checked" },
          { at: b(5) + 4, shot: "later-update-plan" },
        ]}
        cams={[
          { at: 0, x: 833, y: 183, zoom: 1.2 },
          { at: b(5) + 4, x: 720, y: 400, zoom: 1.55 },
        ]}
        lifts={[
          UPDATE_ROW,
          {
            shot: "later-update-plan",
            rect: rectOf("later-update-plan", "plan-first-step"),
            at: b(8),
            scale: 1.7,
            to: { x: 960, y: 620 },
            tone: color.good,
            pad: 4,
          },
        ]}
        overlay={(toScreen, camScale) => {
          const lifted = liftedPoint(frame, UPDATE_ROW, toScreen, camScale, update.x, update.y);
          return (
            <Cursor
              toScreen={toScreen}
              show={b(2)}
              hide={b(5) + 8}
              clicks={[b(5)]}
              stops={[
                { at: b(2), x: 900, y: 320 },
                { at: b(5), x: lifted.x, y: lifted.y, screen: true },
              ]}
            />
          );
        }}
      />
      <Headline
        end={dur - HALF}
        cues={[
          { at: 10, line: "The team improves a skill? *Click* *Update.*" },
          { at: b(8), line: "Changed one yourself? +Yours+ _stays._" },
        ]}
      />
    </AbsoluteFill>
  );
}

const CHECK_START = B(15) - HALF;
const END_FROM = beatAt(G, 17.5 * 4);

export function TeamPackVideo({ owner, pack }: TeamPackProps) {
  const c = local(15, CHECK_START);
  const cues: Cue[] = [
    { at: G.drop, sfx: "impact", volume: 0.35 },
    ...[0, 1, 2].map((i) => ({
      at: G.drop + local(0, G.drop)(4) + i * 15,
      sfx: "thud" as const,
      volume: 0.3,
    })),
    ...[B(-4), B(2), B(9), B(11), B(15), END_FROM].map((at) => ({
      at: at - 12,
      sfx: "whoosh" as const,
      volume: 0.35,
    })),
    ...[3, 8, 11, 17].map((n) => ({
      at: STEPS_START + local(2, STEPS_START)(n),
      sfx: "click" as const,
      volume: 0.7,
    })),
    { at: STEPS_START + local(2, STEPS_START)(18), sfx: "chime", volume: 0.45 },
    ...[1, 3].map((n) => ({
      at: USE_START + local(9, USE_START)(n),
      sfx: "pop" as const,
      volume: 0.3,
    })),
    { at: UPDATES_START + local(11, UPDATES_START)(5), sfx: "click", volume: 0.7 },
    { at: UPDATES_START + local(11, UPDATES_START)(8), sfx: "chime", volume: 0.4 },
    { at: B(20), sfx: "impact", volume: 0.4 },
  ];
  return (
    <AbsoluteFill style={{ background: color.bg }}>
      <Backdrop />
      <Scene id="title" from={0} to={B(-4)} inEdge="none">
        <TitleCard
          title="Get the team's *AI* *skills.*"
          line="One minute. No code."
          at={-60}
          lineAt={60}
          push={240}
        />
      </Scene>
      <Scene id="what" from={B(-4)} to={G.drop} outEdge="cut">
        <WhatScene />
      </Scene>
      <Scene id="no-more" from={G.drop} to={B(2)} inEdge="cut">
        <NoMoreScene />
      </Scene>
      <Scene id="steps" from={B(2)} to={B(9)}>
        <StepsScene pack={pack} />
      </Scene>
      <Scene id="use" from={B(9)} to={B(11)}>
        <UseScene />
      </Scene>
      <Scene id="updates" from={B(11)} to={B(15)}>
        <UpdatesScene />
      </Scene>
      <Scene id="checklist" from={B(15)} to={END_FROM}>
        <Checklist
          title="First time? Ask for two things"
          at={[c(1), c(2.5)]}
          items={[
            "Node.js on your Mac. Skill Studio uses it to install.",
            `Access to the team's GitHub repo. Ask ${owner}.`,
          ]}
        />
      </Scene>
      <Scene id="end" from={END_FROM} to={TEAM_PACK_FRAMES} outEdge="none">
        <EndCard line={`Packs → ${pack} → Add`} lineAt={40} hit={B(19) - (END_FROM - HALF)} />
      </Scene>
      <Soundtrack
        music="team-music.mp3"
        trim={242}
        end={TEAM_PACK_FRAMES}
        volume={0.8}
        cues={cues}
      />
    </AbsoluteFill>
  );
}
