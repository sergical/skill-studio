// ============================================================================
// Skill Studio - launch video engine (v2)
// Beat-locked timing, spring cameras over 2x stills of the real UI, a 3D app
// window, element lifts, whip transitions with directional blur, kinetic
// type, and the audio layer. Every motion is a pure function of the frame.
// ============================================================================

import type { CSSProperties, ReactNode } from "react";
import {
  AbsoluteFill,
  Audio,
  Img,
  Sequence,
  interpolate,
  spring,
  staticFile,
  useCurrentFrame,
} from "remotion";

import shots from "../../capture/public/launch/shots.json";
import { color, easeInOut, mix, ramp, sans } from "./launch-theme";

const FPS = 60;

// --- Beat grid ---------------------------------------------------------------

/** A beat grid: the frame of beat 0 (the drop) and the frames per beat. */
export interface Grid {
  drop: number;
  beat: number;
}

/** The frame of beat `n` (may be fractional, may be negative), rounded to a whole frame. */
export const beatAt = (g: Grid, n: number) => Math.round(g.drop + n * g.beat);
/** The frame of bar `n` (4 beats per bar). */
export const barAt = (g: Grid, n: number) => beatAt(g, n * 4);

// --- Springs -----------------------------------------------------------------

/** A critically damped spring from `at`: settles in about 24 frames with no overshoot. */
export const settle = (frame: number, at: number, stiffness = 140) =>
  Number.isFinite(at)
    ? spring({ frame: frame - at, fps: FPS, config: { damping: 200, stiffness, mass: 1 } })
    : 0;

// --- Stills ------------------------------------------------------------------

export type ShotName = keyof typeof shots;
export interface Rect {
  x: number;
  y: number;
  w: number;
  h: number;
}

/** The rect of one element in a captured still, by its label. */
export function rectOf(shot: ShotName, label: string): Rect {
  // SAFETY: scripts/capture-launch.mjs writes every shot as a map of label to {x, y, w, h}.
  const rects = shots[shot] as Record<string, Rect>;
  const rect = rects[label];
  if (!rect) throw new Error(`No rect "${label}" in ${shot}`);
  return rect;
}

export const center = (r: Rect) => ({ x: r.x + r.w / 2, y: r.y + r.h / 2 });

/**
 * A number from the label of an element in a captured still, so a caption always says what its
 * screen says. A recapture that changes or loses the label fails the render.
 */
export function countIn(shot: ShotName, pattern: RegExp, group = 1): number {
  const label = Object.keys(shots[shot]).find((key) => pattern.test(key));
  const match = label?.match(pattern);
  if (!match?.[group]) throw new Error(`No label matching ${pattern} in ${shot}`);
  return Number(match[group]);
}

const STILL = { w: 1440, h: 900 };
const still = (shot: ShotName) => staticFile(`launch/${shot}.png`);

// --- Camera ------------------------------------------------------------------

/** A camera target from frame `at`: the still's point (CSS px) at the window center, and the zoom. */
export interface Cam {
  at: number;
  x: number;
  y: number;
  zoom: number;
  /** Jump to this target instead of moving there. */
  cut?: boolean;
}

/** Springs from each target to the next, or jumps on a cut. Holds still between moves. */
function camState(frame: number, cams: Cam[]) {
  let { x, y, zoom } = cams[0];
  for (const cam of cams.slice(1)) {
    const t = cam.cut ? Number(frame >= cam.at) : settle(frame, cam.at, 110);
    x = mix(t, x, cam.x);
    y = mix(t, y, cam.y);
    zoom = mix(t, zoom, cam.zoom);
  }
  return { x, y, zoom };
}

/** The window on screen at zoom 1. */
export interface WindowFrame {
  left: number;
  top: number;
  width: number;
}

/** Left edge shared by the window and every headline. */
export const COLUMN = 270;

const DEFAULT_WINDOW: WindowFrame = { left: COLUMN, top: 192, width: 1380 };

function camera(frame: number, cams: Cam[], win: WindowFrame) {
  const { x, y, zoom } = camState(frame, cams);
  const height = (win.width * STILL.h) / STILL.w;
  const scale = (win.width / STILL.w) * zoom;
  // Keep the view inside the still, so a zoom near an edge never shows empty space.
  const halfW = STILL.w / zoom / 2;
  const halfH = STILL.h / zoom / 2;
  const fx = Math.min(Math.max(x, halfW), STILL.w - halfW);
  const fy = Math.min(Math.max(y, halfH), STILL.h - halfH);
  const tx = win.width / 2 - fx * scale;
  const ty = height / 2 - fy * scale;
  const toScreen = (px: number, py: number) => ({
    x: win.left + tx + px * scale,
    y: win.top + ty + py * scale,
  });
  return { scale, tx, ty, height, toScreen };
}

export type ToScreen = (x: number, y: number) => { x: number; y: number };

export interface Lift {
  shot: ShotName;
  rect: Rect;
  at: number;
  out?: number;
  /** Final size relative to its size in the window. */
  scale?: number;
  /** Screen point the lifted element's center moves to. Default: where it already is. */
  to?: { x: number; y: number };
  tone?: string;
  /** Margin around the rect, in still px. */
  pad?: number;
  /** Fade out where it is at `out`, instead of flying back into the window. */
  fadeOut?: boolean;
  /** Gone from this frame on, for a camera cut that must not show it still settling. */
  end?: number;
  /** A second, larger scale it grows to from frame `at2`. */
  scale2?: number;
  at2?: number;
}

function liftState(frame: number, lift: Lift, toScreen: ToScreen, camScale: number) {
  const exit = settle(frame, lift.out ?? Infinity, 150);
  const t = settle(frame, lift.at, 150) * (lift.fadeOut ? 1 : 1 - exit);
  const fade = lift.fadeOut ? 1 - exit : 1;
  const grow = lift.scale2 === undefined ? 0 : settle(frame, lift.at2 ?? Infinity, 120);
  const scale = mix(grow, lift.scale ?? 1.25, lift.scale2 ?? 1);
  const { rect } = lift;
  const from = toScreen(rect.x + rect.w / 2, rect.y + rect.h / 2);
  const to = lift.to ?? from;
  return {
    t,
    fade,
    k: camScale * mix(t, 1, scale),
    cx: mix(t, from.x, to.x),
    cy: mix(t, from.y, to.y),
  };
}

/** Where a point of the still sits on screen while `lift` holds it lifted. */
export function liftedPoint(
  frame: number,
  lift: Lift,
  toScreen: ToScreen,
  camScale: number,
  x: number,
  y: number,
) {
  const { k, cx, cy } = liftState(frame, lift, toScreen, camScale);
  return {
    x: cx + (x - (lift.rect.x + lift.rect.w / 2)) * k,
    y: cy + (y - (lift.rect.y + lift.rect.h / 2)) * k,
  };
}

/**
 * The app window: stills that swap in order (a 5-frame dissolve, as an app
 * redraws), under a spring camera, entering with a 3D tilt. `lifts` pull an
 * element out of the window toward the viewer while the rest dims.
 */
export function AppStage({
  stills,
  cams,
  lifts = [],
  overlay,
  enter = 0,
  win = DEFAULT_WINDOW,
  dur = 400,
  children,
}: {
  /** `cut` swaps without the dissolve, for a still that arrives with a camera cut. */
  stills: { at: number; shot: ShotName; cut?: boolean }[];
  cams: Cam[];
  lifts?: Lift[];
  overlay?: (toScreen: ToScreen, camScale: number) => ReactNode;
  enter?: number;
  win?: WindowFrame;
  dur?: number;
  children?: ReactNode;
}) {
  const frame = useCurrentFrame();
  const cam = camera(frame, cams, win);
  // A slow push-in on the whole window keeps the frame alive between moves.
  const drift = 1 + 0.03 * Math.min(1, frame / dur);
  const intro = settle(frame, enter, 90);
  const tilt = mix(intro, 16, 0);
  const rise = mix(intro, 140, 0);
  const dim = Math.max(
    0,
    ...lifts.map((l) => settle(frame, l.at) * (1 - settle(frame, l.out ?? Infinity))),
  );
  return (
    <AbsoluteFill style={{ perspective: 2200, perspectiveOrigin: "50% 30%" }}>
      <AbsoluteFill
        style={{
          transform: `translate3d(0, ${rise}px, 0) rotateX(${tilt}deg) scale(${mix(intro, 0.94, 1) * drift})`,
          // Anchored at the window's left edge, so the push-in never moves it off the headline column.
          transformOrigin: `${win.left}px 60%`,
          opacity: Math.min(1, intro * 1.6),
        }}
      >
        <div
          style={{
            position: "absolute",
            left: win.left,
            top: win.top,
            width: win.width,
            height: cam.height,
            borderRadius: 18,
            overflow: "hidden",
            background: color.surface,
            boxShadow:
              "0 50px 140px rgba(0,0,0,0.65), 0 0 0 1px rgba(255,255,255,0.1), inset 0 1px 0 rgba(255,255,255,0.06)",
          }}
        >
          <div
            style={{
              position: "absolute",
              width: STILL.w,
              height: STILL.h,
              transformOrigin: "0 0",
              transform: `translate3d(${cam.tx}px, ${cam.ty}px, 0) scale(${cam.scale})`,
            }}
          >
            {stills.map((s, i) => {
              const next = stills[i + 1];
              if (i > 0 && frame < s.at) return null;
              if (next && frame >= next.at + (next.cut ? 0 : 5)) return null;
              return (
                <Img
                  key={`${s.shot}-${s.at}`}
                  src={still(s.shot)}
                  style={{
                    position: "absolute",
                    inset: 0,
                    width: STILL.w,
                    height: STILL.h,
                    opacity: i === 0 || s.cut ? 1 : ramp(frame, s.at, s.at + 5),
                  }}
                />
              );
            })}
            <TrafficLights />
            {children}
          </div>
          <AbsoluteFill style={{ background: "#000", opacity: dim * 0.32 }} />
        </div>
        {lifts.map((l) => (
          <Lifted
            key={`${l.shot}-${l.at}-${l.rect.x}`}
            lift={l}
            toScreen={cam.toScreen}
            camScale={cam.scale}
          />
        ))}
      </AbsoluteFill>
      {/* The overlay gets the window's push-in too, so a cursor stays on its target. */}
      <AbsoluteFill style={{ transform: `scale(${drift})`, transformOrigin: `${win.left}px 60%` }}>
        {overlay?.(cam.toScreen, cam.scale)}
      </AbsoluteFill>
    </AbsoluteFill>
  );
}

/** Raster scale of a lifted copy: it is drawn once at this size and only transformed after. */
const LIFT_BASE = 2;

function Lifted({
  lift,
  toScreen,
  camScale,
}: {
  lift: Lift;
  toScreen: ToScreen;
  camScale: number;
}) {
  const frame = useCurrentFrame();
  const state = liftState(frame, lift, toScreen, camScale);
  const { t, fade, cx, cy } = state;
  if (t * fade <= 0.001 || frame >= (lift.end ?? Infinity)) return null;
  const { rect } = lift;
  const pad = lift.pad ?? 6;
  const k = state.k / LIFT_BASE;
  const tone = lift.tone ?? color.accent;
  return (
    <div
      style={{
        position: "absolute",
        left: 0,
        top: 0,
        width: (rect.w + pad * 2) * LIFT_BASE,
        height: (rect.h + pad * 2) * LIFT_BASE,
        transformOrigin: "0 0",
        transform: `translate3d(${cx}px, ${cy}px, 0) scale(${k}) translate(-50%, -50%)`,
        borderRadius: 12 * LIFT_BASE,
        overflow: "hidden",
        background: color.surface,
        opacity: Math.min(1, t * 2) * fade,
        boxShadow: `0 ${50 * t}px ${120 * t}px rgba(0,0,0,0.6), 0 0 0 ${3}px color-mix(in oklch, ${tone} ${Math.round(75 * t)}%, transparent)`,
      }}
    >
      <Img
        src={still(lift.shot)}
        style={{
          position: "absolute",
          left: -(rect.x - pad) * LIFT_BASE,
          top: -(rect.y - pad) * LIFT_BASE,
          width: STILL.w * LIFT_BASE,
          height: STILL.h * LIFT_BASE,
          maxWidth: "none",
        }}
      />
    </div>
  );
}

function TrafficLights() {
  return (
    <div style={{ position: "absolute", left: 14, top: 13, display: "flex", gap: 8 }}>
      {["#ff5f57", "#febc2e", "#28c840"].map((fill) => (
        <div key={fill} style={{ width: 12, height: 12, borderRadius: 6, background: fill }} />
      ))}
    </div>
  );
}

// --- Cursor ------------------------------------------------------------------

export interface CursorStop {
  at: number;
  x: number;
  y: number;
  /** The stop is already in screen px (for a point on a lifted element). */
  screen?: boolean;
}

/** A cursor that springs between points in still space and clicks on given frames. */
export function Cursor({
  stops,
  clicks,
  toScreen,
  show,
  hide = Infinity,
  keys = [],
}: {
  stops: CursorStop[];
  clicks: number[];
  toScreen: ToScreen;
  show: number;
  hide?: number;
  /** A key held for a click, shown beside the cursor (for example "⇧" for a Shift-click). */
  keys?: { at: number; label: string }[];
}) {
  const frame = useCurrentFrame();
  const opacity = ramp(frame, show, show + 10) * (1 - ramp(frame, hide, hide + 10));
  if (opacity <= 0) return null;
  const place = (stop: CursorStop) =>
    stop.screen ? { x: stop.x, y: stop.y } : toScreen(stop.x, stop.y);
  const at = (f: number) => {
    let p = place(stops[0]);
    for (const stop of stops.slice(1)) {
      // Each move takes 26 frames and lands exactly on its stop frame, so clicks hit their target.
      const t = spring({
        frame: f - (stop.at - 26),
        fps: FPS,
        config: { damping: 200 },
        durationInFrames: 26,
      });
      const q = place(stop);
      p = { x: mix(t, p.x, q.x), y: mix(t, p.y, q.y) };
    }
    return p;
  };
  const p = at(frame);
  const press = clicks.reduce(
    (acc, c) =>
      Math.max(
        acc,
        interpolate(frame, [c - 3, c, c + 9], [0, 1, 0], {
          extrapolateLeft: "clamp",
          extrapolateRight: "clamp",
        }),
      ),
    0,
  );
  return (
    <>
      {/* Each ring stays where its click landed. */}
      {clicks.map((c) => {
        const t = ramp(frame, c, c + 30);
        if (frame < c || t >= 1) return null;
        const r = mix(t, 10, 64);
        const hit = at(c);
        return (
          <div
            key={c}
            style={{
              position: "absolute",
              left: hit.x - r,
              top: hit.y - r,
              width: r * 2,
              height: r * 2,
              borderRadius: "50%",
              border: `3px solid ${color.text}`,
              opacity: (1 - t) * 0.75 * opacity,
            }}
          />
        );
      })}
      <div
        style={{
          position: "absolute",
          left: 0,
          top: 0,
          transform: `translate3d(${p.x}px, ${p.y}px, 0)`,
          opacity,
        }}
      >
        {keys.map((key) => {
          const t =
            ramp(frame, key.at - 24, key.at - 12) * (1 - ramp(frame, key.at + 14, key.at + 26));
          if (t <= 0) return null;
          return (
            <div
              key={key.at}
              style={{
                // Above the cursor, so a click near the bottom edge keeps its key in frame.
                position: "absolute",
                left: 30,
                top: -70,
                padding: "6px 16px",
                borderRadius: 12,
                background: color.text,
                color: color.bg,
                fontFamily: sans,
                fontSize: 34,
                fontWeight: 700,
                opacity: t,
                boxShadow: "0 8px 24px rgba(0,0,0,0.5)",
              }}
            >
              {key.label}
            </div>
          );
        })}
        <svg
          width={60}
          height={60}
          viewBox="0 0 24 24"
          style={{
            position: "absolute",
            // The arrow's tip (4, 2.5 in the 24-unit box) sits on the point.
            left: -10,
            top: -6,
            scale: `${1 - press * 0.15}`,
            transformOrigin: "10px 6px",
            filter: "drop-shadow(0 6px 10px rgba(0,0,0,0.55))",
          }}
        >
          <path
            d="M4 2.5 L4 19.5 L8.6 15.4 L11.6 22 L14.6 20.7 L11.7 14.2 L18 14 Z"
            fill="#fff"
            stroke="#000"
            strokeWidth="1.3"
            strokeLinejoin="round"
          />
        </svg>
      </div>
    </>
  );
}

// --- Type --------------------------------------------------------------------

interface Word {
  t: string;
  tone: string;
}

const MARKS = new Map([
  ["*", color.accent],
  ["_", color.muted],
  ["!", color.poor],
  ["+", color.good],
  ["~", color.warn],
]);

/** Splits "plain *accent* _muted_ !problem! +good+ ~warning~" into words; a mark wraps one word. */
function words(line: string): Word[] {
  return line.split(" ").map((w) => {
    const m = w[0];
    const tone = MARKS.get(m);
    const close = w.lastIndexOf(m);
    if (tone && close > 0) return { t: w.slice(1, close) + w.slice(close + 1), tone };
    return { t: w, tone: color.text };
  });
}

/** Words that rise one after another on a spring, and leave together. */
export function Kinetic({
  line,
  at,
  out = Infinity,
  size = 80,
  style,
  stagger = 3,
}: {
  line: string;
  at: number;
  out?: number;
  size?: number;
  style?: CSSProperties;
  stagger?: number;
}) {
  const frame = useCurrentFrame();
  const leave = settle(frame, out, 180);
  // Hidden lines keep their space, so a line that enters never shifts its neighbours.
  const hidden = frame < at || leave > 0.999;
  return (
    <div
      style={{
        visibility: hidden ? "hidden" : "visible",
        display: "flex",
        flexWrap: "wrap",
        columnGap: size * 0.26,
        fontFamily: sans,
        fontSize: size,
        fontWeight: 700,
        letterSpacing: "-0.035em",
        lineHeight: 1.08,
        color: color.text,
        ...style,
      }}
    >
      {words(line).map((w, i) => {
        const t = settle(frame, at + i * stagger, 170);
        return (
          <span
            key={`${w.t}-${i}`}
            style={{ overflow: "hidden", paddingBottom: "0.1em", marginBottom: "-0.1em" }}
          >
            <span
              style={{
                display: "inline-block",
                transform: `translate3d(0, ${(1 - t) * 105 - leave * 105}%, 0)`,
                opacity: Math.min(1, t * 1.4) * (1 - leave),
                color: w.tone,
              }}
            >
              {w.t}
            </span>
          </span>
        );
      })}
    </div>
  );
}

/** The headline slot above the window. Each cue holds until the next. */
export function Headline({
  cues,
  end,
  size = 72,
  left = COLUMN,
  top = 62,
}: {
  cues: { at: number; line: string }[];
  end: number;
  size?: number;
  left?: number;
  top?: number;
}) {
  return (
    <div style={{ position: "absolute", left, right: 140, top }}>
      {cues.map((cue, i) => (
        <Kinetic
          key={cue.at}
          line={cue.line}
          at={cue.at}
          out={cues[i + 1] ? cues[i + 1].at - 8 : end}
          size={size}
          style={{ position: "absolute", left: 0, top: 0, whiteSpace: "nowrap" }}
        />
      ))}
    </div>
  );
}

// --- Transitions ---------------------------------------------------------------

export type Edge = "whip" | "cut" | "fade" | "none";

/** Horizontal-only blur, so a whip reads as motion and not as a defocus. */
function MotionBlurFilter({ id, amount }: { id: string; amount: number }) {
  return (
    <svg width={0} height={0} style={{ position: "absolute" }}>
      <filter id={id} x="-10%" y="-10%" width="120%" height="120%">
        <feGaussianBlur stdDeviation={`${amount.toFixed(2)} 0`} />
      </filter>
    </svg>
  );
}

export const WHIP = 16;

/**
 * A scene from `from` to `to` (global frames). A whip edge moves the scene
 * sideways with blur across WHIP frames centered on the edge frame, so the
 * outgoing and incoming scenes travel as one pan.
 */
export function Scene({
  id,
  from,
  to,
  inEdge = "whip",
  outEdge = "whip",
  children,
}: {
  id: string;
  from: number;
  to: number;
  inEdge?: Edge;
  outEdge?: Edge;
  children: ReactNode;
}) {
  const half = WHIP / 2;
  const start = inEdge === "whip" || inEdge === "fade" ? from - half : from;
  const end = outEdge === "whip" || outEdge === "fade" ? to + half : to;
  return (
    <Sequence from={start} durationInFrames={end - start} name={id}>
      <Edges
        id={id}
        lead={from - start}
        dur={end - start}
        tail={end - to}
        inEdge={inEdge}
        outEdge={outEdge}
      >
        {children}
      </Edges>
    </Sequence>
  );
}

function Edges({
  id,
  lead,
  tail,
  dur,
  inEdge,
  outEdge,
  children,
}: {
  id: string;
  lead: number;
  tail: number;
  dur: number;
  inEdge: Edge;
  outEdge: Edge;
  children: ReactNode;
}) {
  const frame = useCurrentFrame();
  let x = 0;
  let blur = 0;
  let opacity = 1;
  const enterT = lead > 0 ? ramp(frame, 0, lead * 2, easeInOut) : 1;
  const exitT = tail > 0 ? ramp(frame, dur - tail * 2, dur, easeInOut) : 0;
  if (inEdge === "whip" && enterT < 1) {
    x = 1920 * (1 - enterT);
    blur = Math.sin(Math.PI * enterT) * 40;
  }
  if (outEdge === "whip" && exitT > 0) {
    x = -1920 * exitT;
    blur = Math.sin(Math.PI * exitT) * 40;
  }
  if (inEdge === "fade") opacity *= enterT;
  if (outEdge === "fade") opacity *= 1 - exitT;
  const filterId = `mb-${id}`;
  return (
    <AbsoluteFill
      style={{
        transform: x ? `translate3d(${x}px, 0, 0)` : undefined,
        filter: blur > 0.5 ? `url(#${filterId})` : undefined,
        opacity,
      }}
    >
      {blur > 0.5 && <MotionBlurFilter id={filterId} amount={blur} />}
      {children}
    </AbsoluteFill>
  );
}

/** A white flash that peaks at `at`, for the drop. */
export function Flash({ at, strength = 0.7 }: { at: number; strength?: number }) {
  const frame = useCurrentFrame();
  const o = interpolate(frame, [at - 3, at, at + 18], [0, strength, 0], {
    extrapolateLeft: "clamp",
    extrapolateRight: "clamp",
  });
  if (o <= 0) return null;
  return <AbsoluteFill style={{ background: "#fff", opacity: o, mixBlendMode: "screen" }} />;
}

// --- Backdrop ------------------------------------------------------------------

/** A still violet glow and vignette. */
export function Backdrop() {
  return (
    <AbsoluteFill style={{ background: color.bg }}>
      <AbsoluteFill
        style={{
          background: `radial-gradient(60% 55% at 50% 62%, color-mix(in oklch, ${color.accent} 24%, transparent), transparent 70%)`,
        }}
      />
      <AbsoluteFill
        style={{
          background: "radial-gradient(120% 90% at 50% 50%, transparent 55%, rgba(0,0,0,0.55))",
        }}
      />
      <Dither />
    </AbsoluteFill>
  );
}

/** Fixed fine noise: dithers the dark glow so it does not band after compression. It never moves. */
function Dither() {
  return (
    <AbsoluteFill style={{ opacity: 0.035, mixBlendMode: "screen" }}>
      <svg width="100%" height="100%">
        <filter id="dither">
          <feTurbulence
            type="fractalNoise"
            baseFrequency="0.85"
            numOctaves="2"
            seed={3}
            stitchTiles="stitch"
          />
          <feColorMatrix type="saturate" values="0" />
        </filter>
        <rect width="100%" height="100%" filter="url(#dither)" />
      </svg>
    </AbsoluteFill>
  );
}

// --- Audio -----------------------------------------------------------------------

export type Sfx = "click" | "whoosh" | "pop" | "chime" | "impact" | "tick" | "swoosh-up" | "thud";

export interface Cue {
  at: number;
  sfx: Sfx;
  volume?: number;
}

/** Effects the music ducks under, so they read over the beat. */
const DUCKED: ReadonlySet<Sfx> = new Set(["click", "pop", "chime", "tick"]);

/**
 * The music bed plus one-shot effects. `trim` skips the track's first frames.
 * The music ducks 6 dB under clicks and pops, so they read over the beat.
 */
export function Soundtrack({
  music,
  trim,
  end,
  volume = 0.85,
  cues,
}: {
  music: string;
  trim: number;
  end: number;
  volume?: number;
  cues: Cue[];
}) {
  const ducks = cues.filter((c) => DUCKED.has(c.sfx)).map((c) => c.at);
  return (
    <>
      <Audio
        src={staticFile(`launch/audio/${music}`)}
        trimBefore={trim}
        volume={(f) => {
          const fade = interpolate(f, [0, 8, end - 50, end], [0, 1, 1, 0], {
            extrapolateLeft: "clamp",
            extrapolateRight: "clamp",
          });
          const duck = ducks.reduce(
            (acc, at) =>
              Math.min(
                acc,
                interpolate(f - at, [-4, 0, 8, 16], [1, 0.5, 0.5, 1], {
                  extrapolateLeft: "clamp",
                  extrapolateRight: "clamp",
                }),
              ),
            1,
          );
          return volume * fade * duck;
        }}
      />
      {cues.map((cue, i) => (
        <Sequence
          key={`${cue.sfx}-${cue.at}-${i}`}
          from={Math.max(0, cue.at)}
          durationInFrames={120}
        >
          <Audio src={staticFile(`launch/audio/sfx-${cue.sfx}.mp3`)} volume={cue.volume ?? 0.8} />
        </Sequence>
      ))}
    </>
  );
}
