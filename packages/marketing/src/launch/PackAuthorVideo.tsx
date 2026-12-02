// ============================================================================
// Skill Studio - "Ship your skill pack to the team" (for the pack author, 65 s)
//
// Locked to audio/author-music.mp3 (Eleven Music, nu-disco, 120 BPM), trimmed
// 8.534 s so the groove kicks in on frame 480; one beat = 30 frames, one bar
// = 120 frames.
//   bars -4..0  cold open: coworkers' questions pile up, then the zip file
//   bars 0-2    title on the groove
//   bars 2-5    1. the repo is the pack
//   bars 5-7    2. send one line
//   bars 7-13   3. a coworker adds the pack in Skill Studio
//   bars 13-15  4. the author pushes a change
//   bars 15-21  the coworker checks upstream and updates; edits are skipped
//   bars 21-23  every question gets its answer
//   bars 23-28  what each coworker needs, then the end card (final hit bar 28)
// ============================================================================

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
import { TEAM_INSTALL_CLICKS, TeamInstallScene } from "./TeamInstallScene";
import type { ChatMessage } from "./team-pieces";
import {
  ChatThread,
  Checklist,
  Drift,
  EndCard,
  FileTree,
  Terminal,
  TitleCard,
} from "./team-pieces";

export const PACK_AUTHOR_FRAMES = 3840;

const G: Grid = { drop: 480, beat: 30 };
const B = (bar: number) => barAt(G, bar);
const HALF = WHIP / 2;
/** Frames from a scene's first frame to beat `n` after bar `bar`. */
const local = (bar: number, start: number) => (n: number) => beatAt(G, bar * 4 + n) - start;

const QUESTIONS: ChatMessage[] = [
  {
    at: -30,
    who: "Maya",
    role: "Marketing",
    text: "can you send me brand-voice again? 🙏",
    answer: "Packs → Add from a repo",
  },
  {
    at: beatAt(G, -13),
    who: "Sam",
    role: "Sales",
    text: "which folder does the skill go in??",
    answer: "Skill Studio installs it",
  },
  {
    at: beatAt(G, -11),
    who: "Leo",
    role: "Finance",
    text: "is mine the latest version?",
    answer: "Check upstream",
  },
  {
    at: beatAt(G, -9),
    who: "Jo",
    role: "Design",
    text: "I edited mine. will yours overwrite it?",
    answer: "Edited skills are skipped",
  },
];

function ColdOpen() {
  return (
    <AbsoluteFill>
      <Drift dur={G.drop}>
        <ChatThread
          top={200}
          messages={[
            ...QUESTIONS,
            { at: beatAt(G, -7), who: "You", mine: true, text: "team-skills-FINAL-v3.zip" },
          ]}
        />
      </Drift>
      <Headline
        end={G.drop - 10}
        cues={[
          { at: -40, line: "Your team wants your *skills.*" },
          { at: beatAt(G, -5), line: "Skip the !zip! file." },
        ]}
      />
    </AbsoluteFill>
  );
}

const TREE: [string, number][] = [
  ["acme/team-skills", 0],
  ["skills/", 1],
  ["brand-voice/SKILL.md", 2],
  ["launch-brief/SKILL.md", 2],
  ["sales-call-notes/SKILL.md", 2],
  ["support-reply/SKILL.md", 2],
  ["monthly-close/SKILL.md", 2],
  ["figma-handoff/SKILL.md", 2],
  ["incident-summary/SKILL.md", 2],
  ["pr-review/SKILL.md", 2],
];

/** The four steps under the title. They ease in together from `at`, 5 frames apart. */
function StepChips({ at, labels }: { at: number; labels: string[] }) {
  const frame = useCurrentFrame();
  return (
    <div style={{ display: "flex", gap: 16, marginTop: 18 }}>
      {labels.map((label, i) => {
        const t = settle(frame, at + i * 5);
        return (
          <div
            key={label}
            style={{
              padding: "12px 24px",
              borderRadius: 14,
              background: color.surface,
              border: `1.5px solid color-mix(in oklch, ${color.accent} 45%, transparent)`,
              fontFamily: sans,
              fontSize: 34,
              fontWeight: 600,
              color: color.text,
              opacity: t,
              transform: `translate3d(0, ${(1 - t) * 16}px, 0)`,
            }}
          >
            <span style={{ color: color.accent }}>{i + 1}.</span> {label}
          </div>
        );
      })}
    </div>
  );
}

const REPO_START = B(2) - HALF;
function RepoScene() {
  const b = local(2, REPO_START);
  return (
    <AbsoluteFill>
      <Drift dur={b(12)}>
        <FileTree rows={TREE} at={TREE.map((_, i) => b(1) + i * 5)} top={230} />
      </Drift>
      <div
        style={{
          position: "absolute",
          left: 1040,
          top: 380,
          width: 760,
          display: "flex",
          flexDirection: "column",
          gap: 22,
        }}
      >
        <Kinetic line="That repo *is* the pack." at={b(1)} size={58} />
        <Kinetic
          line="Private is fine."
          at={b(2)}
          size={38}
          style={{ fontWeight: 500, color: color.muted }}
        />
        <Kinetic
          line="Use your own GitHub sign-in."
          at={b(3)}
          size={38}
          style={{ fontWeight: 500, color: color.muted }}
        />
      </div>
      <Headline
        end={b(12) + HALF}
        cues={[{ at: 10, line: "*1.* Put the skills in one git repo." }]}
      />
    </AbsoluteFill>
  );
}

const SEND_START = B(5) - HALF;
function SendScene() {
  const b = local(5, SEND_START);
  return (
    <AbsoluteFill>
      <ChatThread
        size={56}
        top={330}
        messages={[
          {
            at: b(1),
            who: "You",
            mine: true,
            text: null,
            typed: { text: "Our pack: acme/team-skills", at: b(1) + 6 },
          },
          { at: b(5), who: "Maya", role: "Marketing", text: "that's it?? 🙌" },
        ]}
      />
      <Headline end={b(8) + HALF} cues={[{ at: 10, line: "*2.* Send your team one line." }]} />
    </AbsoluteFill>
  );
}

const ADD_START = B(7) - HALF;
const PUSH_START = B(13) - HALF;
function PushScene() {
  const b = local(13, PUSH_START);
  return (
    <AbsoluteFill>
      <Terminal
        lines={[
          'git commit -m "support-reply: new refund rule"',
          'git commit -m "Add customer-story"',
          "git push",
        ]}
        at={[b(1), b(3), b(5) + 10]}
      />
      <Headline end={b(8) + HALF} cues={[{ at: 10, line: "*4.* Improve a skill. Push it." }]} />
    </AbsoluteFill>
  );
}

const UPDATE_START = B(15) - HALF;
const UPDATE_ROW: Lift = {
  shot: "later-packs-checked",
  rect: rectOf("later-packs-checked", "acme/team-skills"),
  at: local(15, UPDATE_START)(4),
  out: local(15, UPDATE_START)(8) + 4,
  scale: 1.3,
  to: { x: 960, y: 560 },
  tone: color.warn,
  pad: 2,
};

function UpdateScene() {
  const frame = useCurrentFrame();
  const b = local(15, UPDATE_START);
  const check = center(rectOf("later-packs", "Check upstream"));
  const update = center(rectOf("later-packs-checked", "Update"));
  const confirm = center(rectOf("later-update-plan", "Update 7 skills"));
  const dur = B(21) + HALF - UPDATE_START;
  return (
    <AbsoluteFill>
      <AppStage
        dur={dur}
        enter={-240}
        stills={[
          { at: 0, shot: "later-packs" },
          { at: b(2) + 4, shot: "later-packs-checked" },
          { at: b(8) + 4, shot: "later-update-plan" },
          { at: b(15) + 3, shot: "later-update-done" },
          { at: b(18), shot: "later-add-new-plan" },
          { at: b(21), shot: "later-add-new-done" },
        ]}
        cams={[
          { at: 0, x: 833, y: 183, zoom: 1.2 },
          { at: b(8) + 4, x: 720, y: 400, zoom: 1.55 },
          { at: b(18) - 6, x: 720, y: 466, zoom: 2.3 },
        ]}
        lifts={[
          UPDATE_ROW,
          {
            shot: "later-update-plan",
            rect: rectOf("later-update-plan", "skipped-step"),
            at: b(9),
            out: b(14),
            scale: 1.7,
            to: { x: 960, y: 600 },
            tone: color.good,
          },
        ]}
        overlay={(toScreen, camScale) => {
          const lifted = liftedPoint(frame, UPDATE_ROW, toScreen, camScale, update.x, update.y);
          return (
            <Cursor
              toScreen={toScreen}
              show={b(0) + 10}
              hide={b(16)}
              clicks={[b(2), b(8), b(15)]}
              stops={[
                { at: b(0) + 10, x: 1000, y: 320 },
                { at: b(2), x: check.x, y: check.y },
                { at: b(8), x: lifted.x, y: lifted.y, screen: true },
                { at: b(9) + 6, x: 880, y: 600 },
                { at: b(15), x: confirm.x, y: confirm.y },
              ]}
            />
          );
        }}
      />
      <Headline
        end={dur - HALF}
        cues={[
          { at: 10, line: "*Check* *upstream.*" },
          { at: b(4.5), line: "*2* behind. *1* new." },
          { at: b(10), line: "Edited skills are +skipped.+" },
          { at: b(18), line: "Add the new skill." },
        ]}
      />
    </AbsoluteFill>
  );
}

const CALLBACK_START = B(21) - HALF;
function Callback() {
  const b = local(21, CALLBACK_START);
  return (
    <AbsoluteFill>
      <Drift dur={b(8)}>
        <ChatThread
          messages={QUESTIONS.map((m) => ({ ...m, at: 0 }))}
          answerAt={[0, 1, 2, 3].map((i) => b(1) + i * 8)}
          top={230}
        />
      </Drift>
      <Headline end={b(8) + HALF} cues={[{ at: 10, line: "Every question, *answered.*" }]} />
    </AbsoluteFill>
  );
}

const CHECK_START = B(23) - HALF;
const END_START = beatAt(G, 25.5 * 4) - HALF;

export function PackAuthorVideo() {
  const c = local(23, CHECK_START);
  const cues: Cue[] = [
    ...QUESTIONS.map((m) => ({ at: m.at, sfx: "pop" as const, volume: 0.3 })),
    { at: beatAt(G, -7), sfx: "thud", volume: 0.5 },
    { at: G.drop, sfx: "impact", volume: 0.45 },
    ...[B(2), B(5), B(7), B(13), B(15), B(21), B(23), END_START + HALF].map((at) => ({
      at: at - 12,
      sfx: "whoosh" as const,
      volume: 0.4,
    })),
    { at: SEND_START + local(5, SEND_START)(1), sfx: "pop", volume: 0.3 },
    { at: SEND_START + local(5, SEND_START)(5), sfx: "pop", volume: 0.3 },
    ...Object.values(TEAM_INSTALL_CLICKS).map((n) => ({
      at: ADD_START + local(7, ADD_START)(n),
      sfx: "click" as const,
      volume: 0.75,
    })),
    { at: ADD_START + local(7, ADD_START)(20) + 5, sfx: "chime", volume: 0.45 },
    ...[1, 3, 5].map((n) => ({
      at: PUSH_START + local(13, PUSH_START)(n),
      sfx: "tick" as const,
      volume: 0.35,
    })),
    ...[2, 8, 15].map((n) => ({
      at: UPDATE_START + local(15, UPDATE_START)(n),
      sfx: "click" as const,
      volume: 0.75,
    })),
    { at: UPDATE_START + local(15, UPDATE_START)(9), sfx: "chime", volume: 0.4 },
    { at: CALLBACK_START + local(21, CALLBACK_START)(1), sfx: "chime", volume: 0.4 },
    { at: END_START + 120, sfx: "pop", volume: 0.4 },
  ];
  return (
    <AbsoluteFill style={{ background: color.bg }}>
      <Backdrop />
      <Scene id="cold" from={0} to={G.drop} inEdge="none" outEdge="cut">
        <ColdOpen />
      </Scene>
      <Scene id="title" from={G.drop} to={B(2)} inEdge="cut">
        <TitleCard
          title="Ship your skill pack to the *team.*"
          line="A walkthrough for pack authors, with Skill Studio."
          push={240}
        >
          <StepChips at={4 * G.beat} labels={["Repo", "One line", "They add", "You push"]} />
        </TitleCard>
      </Scene>
      <Scene id="repo" from={B(2)} to={B(5)}>
        <RepoScene />
      </Scene>
      <Scene id="send" from={B(5)} to={B(7)}>
        <SendScene />
      </Scene>
      <Scene id="add" from={B(7)} to={B(13)}>
        <TeamInstallScene beat={local(7, ADD_START)} duration={B(13) + HALF - ADD_START} />
      </Scene>
      <Scene id="push" from={B(13)} to={B(15)}>
        <PushScene />
      </Scene>
      <Scene id="update" from={B(15)} to={B(21)}>
        <UpdateScene />
      </Scene>
      <Scene id="callback" from={B(21)} to={B(23)}>
        <Callback />
      </Scene>
      <Scene id="checklist" from={B(23)} to={END_START + HALF}>
        <Checklist
          title="Before you send the link"
          at={[c(1), c(2.5), c(4)]}
          items={[
            "Skill Studio on macOS 13+.",
            "Node.js 18+ and npx.",
            "GitHub access to the repo.",
          ]}
        />
      </Scene>
      <Scene id="end" from={END_START + HALF} to={PACK_AUTHOR_FRAMES} outEdge="none">
        <EndCard line="Packs → Add from a repo" lineAt={40} hit={120} />
      </Scene>
      <Soundtrack
        music="author-music.mp3"
        trim={512}
        end={PACK_AUTHOR_FRAMES}
        volume={0.8}
        cues={cues}
      />
    </AbsoluteFill>
  );
}
