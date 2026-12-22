// ============================================================================
// Skill Studio - Warp dither
// The animated purple dither from the desktop app's welcome screen, drawn at
// one canvas pixel per dither cell and 30 frames a second
// ============================================================================

import { useEffect, useLayoutEffect, useRef, useState, type ComponentRef } from "react";
import * as stylex from "@stylexjs/stylex";
import { Dithering } from "@paper-design/shaders-react";

import { useReducedMotion } from "../use-reduced-motion";

const CELL_SIZE = 3;
const DITHER_SPEED = 0.35;
// The dither moves less than one 3 px cell per 30 fps frame: a 60 fps render of the hero
// shows 0.03% more cell states, each for one frame.
const FRAME_MS = 1000 / 30;
// A frame is due a little early, so vsync jitter on a 60 Hz or 120 Hz display does not
// skip it.
const FRAME_SLACK_MS = 3;
// A longer gap is a pause (a hidden tab, a debugger), not time the animation should skip.
const MAX_STEP_MS = 100;

/**
 * Calls `onStep` with the milliseconds since the last step, 30 times a second on the
 * display's own frames, while `target` is on screen. A pause off screen or in a hidden tab
 * counts as one frame. Returns a function that stops it.
 */
export function paceWhileVisible(target: Element, onStep: (ms: number) => void) {
  let frameId = 0;
  let last = 0;
  let due = 0;
  const tick = (now: number) => {
    frameId = requestAnimationFrame(tick);
    if (now < due - FRAME_SLACK_MS) return;
    // A deadline, not the last draw, keeps a 144 Hz display at 30 fps on average.
    due += FRAME_MS;
    if (due <= now) due = now + FRAME_MS;
    const step = now - last;
    last = now;
    onStep(step > MAX_STEP_MS ? FRAME_MS : step);
  };
  const observer = new IntersectionObserver((entries) => {
    cancelAnimationFrame(frameId);
    // A fast scroll can queue an exit and an entry together; the newest one is current.
    if (!entries[entries.length - 1].isIntersecting) return;
    last = performance.now();
    due = last + FRAME_MS;
    frameId = requestAnimationFrame(tick);
  });
  observer.observe(target);
  return () => {
    observer.disconnect();
    cancelAnimationFrame(frameId);
  };
}

let webGl: boolean | undefined;

/** Paper Shaders throws where no caller can catch it when the browser has no WebGL 2. */
function hasWebGl() {
  if (webGl === undefined) {
    const probe = document.createElement("canvas").getContext("webgl2");
    webGl = probe !== null;
    probe?.getExtension("WEBGL_lose_context")?.loseContext();
  }
  return webGl;
}

interface WarpDitherProps {
  eager?: boolean;
  colorBack: string;
  colorFront: string;
}

// The shader assigns one colour to each 3×3 cell. Let the browser enlarge
// that sample instead of running the same shader nine times per cell.
export function WarpDither({ colorBack, colorFront, eager = false }: WarpDitherProps) {
  const boxRef = useRef<HTMLDivElement>(null);
  const shaderRef = useRef<ComponentRef<typeof Dithering>>(null);
  const [cells, setCells] = useState(0);
  // Animation time survives a reduced-motion toggle, so the dither goes on where it stopped.
  const frame = useRef(0);
  const reducedMotion = useReducedMotion();

  useLayoutEffect(() => {
    const box = boxRef.current;
    // The colour behind each dither stands in for it.
    if (!box || !hasWebGl()) return;
    const observer = new ResizeObserver(([entry]) => {
      const { inlineSize, blockSize } = entry.contentBoxSize[0];
      setCells(Math.round(inlineSize / CELL_SIZE) * Math.round(blockSize / CELL_SIZE));
    });
    // Compiling the hero and preview shaders together blocks the first interaction.
    // Start the others as they approach the viewport and keep their contexts on scroll.
    if (eager) {
      observer.observe(box);
      return () => observer.disconnect();
    }
    const view = new IntersectionObserver(
      ([entry]) => {
        if (!entry.isIntersecting) return;
        view.disconnect();
        observer.observe(box);
      },
      { rootMargin: "240px" },
    );
    view.observe(box);
    return () => {
      view.disconnect();
      observer.disconnect();
    };
  }, [eager]);

  useEffect(() => {
    const box = boxRef.current;
    if (!box || reducedMotion || !hasWebGl()) return;
    return paceWhileVisible(box, (ms) => {
      frame.current += ms * DITHER_SPEED;
      shaderRef.current?.paperShaderMount?.setFrame(frame.current);
    });
  }, [reducedMotion]);

  return (
    <div ref={boxRef} {...stylex.props(styles.box)}>
      {cells > 0 && (
        <Dithering
          ref={shaderRef}
          width="100%"
          height="100%"
          colorBack={colorBack}
          colorFront={colorFront}
          // oxlint-disable-next-line anti-slop/no-shape-in-symbol-names -- Paper Shaders' own prop name
          shape="warp"
          type="4x4"
          size={CELL_SIZE}
          scale={0.8}
          speed={0}
          minPixelRatio={1}
          maxPixelCount={cells}
        />
      )}
    </div>
  );
}

const styles = stylex.create({
  // Scales the cell grid up to the screen without blurring the cell edges.
  box: { height: "100%", imageRendering: "pixelated", width: "100%" },
});
