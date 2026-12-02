// ============================================================================
// Skill Studio - team video pieces
// Chat bubbles, a typed terminal, a checklist, role cards and a file tree for
// the two team-pack videos. Each one eases in from a given frame, with no bounce. People
// and the acme/team-skills pack are fictional.
// ============================================================================

import type { ReactNode } from "react";
import { AbsoluteFill, Img, staticFile, useCurrentFrame } from "remotion";

import { Kinetic, settle } from "./launch-engine";
import { color, mix, mono, sans } from "./launch-theme";

export interface ChatMessage {
  at: number;
  who: string;
  role?: string;
  text: ReactNode;
  mine?: boolean;
  /** The answer stamped on this message at `answers[i]`. */
  answer?: string;
  /** Plain text typed in from frame `at`, one character per 1.5 frames; replaces `text`. */
  typed?: { text: string; at: number };
}

const AVATAR = ["#8b7cf6", "#f59e8b", "#5fc7a4", "#f2c14e", "#6aa7f8", "#e58bd0"];

/** A chat thread. Each message eases in at its frame; answers appear at `answerAt[i]`. */
export function ChatThread({
  messages,
  answerAt = [],
  left = 300,
  top = 210,
  width = 1320,
  size = 40,
}: {
  messages: ChatMessage[];
  answerAt?: number[];
  left?: number;
  top?: number;
  width?: number;
  size?: number;
}) {
  const frame = useCurrentFrame();
  return (
    <div
      style={{
        position: "absolute",
        left,
        top,
        width,
        display: "flex",
        flexDirection: "column",
        gap: size * 0.62,
      }}
    >
      {messages.map((m, i) => {
        if (frame < m.at) return null;
        const t = settle(frame, m.at, 170);
        const stamp = m.answer ? settle(frame, answerAt[i] ?? Infinity, 170) : 0;
        return (
          <div
            key={`${m.who}-${m.at}`}
            style={{
              display: "flex",
              gap: 18,
              alignItems: "flex-start",
              flexDirection: m.mine ? "row-reverse" : "row",
              opacity: t,
              transform: `translate3d(0, ${(1 - t) * 20}px, 0)`,
              transformOrigin: m.mine ? "right center" : "left center",
            }}
          >
            <div
              style={{
                width: size * 1.5,
                height: size * 1.5,
                borderRadius: size,
                flexShrink: 0,
                display: "grid",
                placeItems: "center",
                background: m.mine ? color.accent : AVATAR[i % AVATAR.length],
                color: "#111",
                fontFamily: sans,
                fontSize: size * 0.7,
                fontWeight: 700,
              }}
            >
              {m.who[0]}
            </div>
            <div
              style={{
                display: "flex",
                flexDirection: "column",
                gap: 6,
                alignItems: m.mine ? "flex-end" : "flex-start",
              }}
            >
              <div style={{ fontFamily: sans, fontSize: size * 0.66, color: color.muted }}>
                <span style={{ color: color.text, fontWeight: 600 }}>{m.who}</span>
                {m.role ? ` · ${m.role}` : ""}
              </div>
              <div style={{ display: "flex", alignItems: "center", gap: 18 }}>
                <div
                  style={{
                    padding: `${size * 0.4}px ${size * 0.66}px`,
                    borderRadius: size * 0.56,
                    background: m.mine ? color.accent : color.raised,
                    color: m.mine ? "#0b0b10" : color.text,
                    fontFamily: sans,
                    fontSize: size,
                    lineHeight: 1.25,
                    border: "1px solid rgba(255,255,255,0.08)",
                    opacity: m.answer ? mix(stamp, 1, 0.55) : 1,
                  }}
                >
                  {m.typed
                    ? m.typed.text.slice(0, Math.max(0, Math.floor((frame - m.typed.at) / 1.5)))
                    : m.text}
                </div>
                {m.answer && stamp > 0 && (
                  <div
                    style={{
                      padding: "12px 20px",
                      borderRadius: 14,
                      fontFamily: sans,
                      fontSize: size * 0.82,
                      fontWeight: 650,
                      color: "#06140f",
                      background: color.good,
                      opacity: stamp,
                      transform: `translate3d(${(1 - stamp) * -16}px, 0, 0)`,
                      whiteSpace: "nowrap",
                    }}
                  >
                    ✓ {m.answer}
                  </div>
                )}
              </div>
            </div>
          </div>
        );
      })}
    </div>
  );
}

/** Lines that type in, one after another. `at[i]` is when line i starts typing. */
export function Terminal({
  lines,
  at,
  top = 330,
}: {
  lines: string[];
  at: number[];
  top?: number;
}) {
  const frame = useCurrentFrame();
  const card = settle(frame, at[0] - 14);
  return (
    <div
      style={{
        position: "absolute",
        left: 160,
        top,
        width: 1600,
        padding: "36px 44px",
        borderRadius: 20,
        background: "#0c0c10",
        border: "1px solid rgba(255,255,255,0.1)",
        boxShadow: "0 40px 120px rgba(0,0,0,0.6)",
        opacity: card,
        transform: `translate3d(0, ${(1 - card) * 30}px, 0)`,
        fontFamily: mono,
        fontSize: 42,
        lineHeight: 1.7,
        color: color.text,
      }}
    >
      {lines.map((line, i) => {
        const typed = Math.max(0, Math.min(line.length, Math.floor((frame - at[i]) / 1.2)));
        if (frame < at[i]) return <div key={line}>&nbsp;</div>;
        return (
          <div key={line} style={{ whiteSpace: "pre" }}>
            <span style={{ color: color.good }}>$ </span>
            {line.slice(0, typed)}
            {typed < line.length && <span style={{ opacity: 0.85 }}>▍</span>}
          </div>
        );
      })}
    </div>
  );
}

/** A checklist. Item i eases in at `at[i]`. */
export function Checklist({
  title,
  items,
  at,
}: {
  title: string;
  items: ReactNode[];
  at: number[];
}) {
  const frame = useCurrentFrame();
  const head = settle(frame, at[0] - 30);
  return (
    <AbsoluteFill style={{ justifyContent: "center", paddingLeft: 160, gap: 36 }}>
      <div
        style={{
          fontFamily: sans,
          fontSize: 76,
          fontWeight: 700,
          letterSpacing: "-0.035em",
          color: color.text,
          opacity: head,
          transform: `translate3d(0, ${(1 - head) * 30}px, 0)`,
        }}
      >
        {title}
      </div>
      {items.map((item, i) => {
        const t = settle(frame, at[i]);
        return (
          <div
            key={i}
            style={{
              display: "flex",
              alignItems: "center",
              gap: 28,
              opacity: t,
              transform: `translate3d(${(1 - t) * -30}px, 0, 0)`,
            }}
          >
            <div
              style={{
                width: 54,
                height: 54,
                borderRadius: 14,
                display: "grid",
                placeItems: "center",
                background: color.good,
                color: "#06140f",
                fontSize: 34,
                fontWeight: 800,
              }}
            >
              ✓
            </div>
            <div style={{ fontFamily: sans, fontSize: 48, color: color.text }}>{item}</div>
          </div>
        );
      })}
    </AbsoluteFill>
  );
}

/** One team's card: role, skill name and what it does. */
export function RoleCard({
  icon,
  role,
  skill,
  text,
  at,
  x,
  y,
}: {
  icon: ReactNode;
  role: string;
  skill: string;
  text: string;
  at: number;
  x: number;
  y: number;
}) {
  const frame = useCurrentFrame();
  const t = settle(frame, at);
  return (
    <div
      style={{
        position: "absolute",
        left: x,
        top: y,
        width: 520,
        height: 236,
        padding: "28px 32px",
        borderRadius: 22,
        background: color.surface,
        border: `1.5px solid color-mix(in oklch, ${color.accent} 12%, rgba(255,255,255,0.1))`,
        opacity: t,
        transform: `translate3d(0, ${(1 - t) * 30}px, 0)`,
        display: "flex",
        flexDirection: "column",
        gap: 12,
        boxShadow: "0 30px 80px rgba(0,0,0,0.45)",
      }}
    >
      <div
        style={{
          display: "flex",
          alignItems: "center",
          gap: 14,
          color: color.accent,
          fontFamily: sans,
          fontSize: 28,
          fontWeight: 650,
        }}
      >
        {icon}
        {role}
      </div>
      <div style={{ fontFamily: mono, fontSize: 38, color: color.text }}>{skill}</div>
      <div style={{ fontFamily: sans, fontSize: 27, lineHeight: 1.3, color: color.muted }}>
        {text}
      </div>
    </div>
  );
}

/** A repo tree. Row i eases in at `at[i]`. Depth 0 is the repo, 1 a folder, 2 a skill. */
export function FileTree({
  rows,
  at,
  left = 160,
  top = 250,
}: {
  rows: [string, number][];
  at: number[];
  left?: number;
  top?: number;
}) {
  const frame = useCurrentFrame();
  return (
    <div
      style={{ position: "absolute", left, top, display: "flex", flexDirection: "column", gap: 10 }}
    >
      {rows.map(([name, depth], i) => {
        const t = settle(frame, at[i]);
        return (
          <div
            key={name}
            style={{
              fontFamily: mono,
              fontSize: 38,
              paddingLeft: depth * 44,
              color: depth === 0 ? color.accent : depth === 1 ? color.text : color.muted,
              opacity: t,
              transform: `translate3d(${(1 - t) * -24}px, 0, 0)`,
            }}
          >
            {depth > 0 ? "└ " : ""}
            {name}
          </div>
        );
      })}
    </div>
  );
}

/** The closing card: logo and name, then the line, then the URL at `hit`. */
export function EndCard({ line, lineAt, hit }: { line: string; lineAt: number; hit: number }) {
  const frame = useCurrentFrame();
  const logo = settle(frame, 12);
  const name = settle(frame, 20);
  const url = settle(frame, hit, 200);
  return (
    <AbsoluteFill style={{ alignItems: "center", justifyContent: "center", gap: 26 }}>
      <Img
        src={staticFile("launch/skill-studio-logo.png")}
        style={{
          width: 168,
          height: 168,
          borderRadius: 38,
          transform: `scale(${mix(logo, 0.9, 1)})`,
          opacity: logo,
        }}
      />
      <div
        style={{
          fontFamily: sans,
          fontSize: 116,
          fontWeight: 750,
          letterSpacing: "-0.045em",
          color: color.text,
          opacity: name,
          transform: `translate3d(0, ${(1 - name) * 30}px, 0)`,
        }}
      >
        Skill Studio
      </div>
      <Kinetic
        line={line}
        at={lineAt}
        size={46}
        style={{ fontWeight: 500, justifyContent: "center" }}
      />
      <div
        style={{
          marginTop: 18,
          padding: "16px 34px",
          borderRadius: 999,
          background: color.text,
          color: color.bg,
          fontFamily: mono,
          fontSize: 38,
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

/** A slow 3% push-in over `dur` frames, so a scene that is being read never sits frozen. */
export function Drift({ dur, children }: { dur: number; children: ReactNode }) {
  const frame = useCurrentFrame();
  const scale = 1 + 0.03 * Math.min(1, Math.max(0, frame / dur));
  return (
    <AbsoluteFill style={{ transform: `scale(${scale})`, transformOrigin: "50% 60%" }}>
      {children}
    </AbsoluteFill>
  );
}

/** A big two-line title: the title rises word by word, the line follows. */
export function TitleCard({
  title,
  line,
  at = 0,
  lineAt = at + 26,
  push = 0,
  children,
}: {
  title: string;
  line: string;
  at?: number;
  lineAt?: number;
  /** Frames over which the title pushes in by 4%, so it never sits frozen. */
  push?: number;
  children?: ReactNode;
}) {
  const frame = useCurrentFrame();
  const scale = push > 0 ? mix(Math.min(1, Math.max(0, frame / push)), 1, 1.04) : 1;
  return (
    <AbsoluteFill
      style={{
        justifyContent: "center",
        paddingLeft: 160,
        gap: 26,
        transform: `scale(${scale})`,
        transformOrigin: "160px 50%",
      }}
    >
      <Kinetic line={title} at={at} size={116} stagger={4} />
      <Kinetic line={line} at={lineAt} size={46} style={{ fontWeight: 500, color: color.muted }} />
      {children}
    </AbsoluteFill>
  );
}
