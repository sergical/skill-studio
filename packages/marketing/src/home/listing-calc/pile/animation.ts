import { renderer, ROW_REVEAL } from "./draw";
import { IMPACT, simulation, type Scene } from "./physics";

export type Phase = "pile" | "sorting" | "landing" | "clean";
export type Animation = ReturnType<typeof animatePile>;

interface PileOptions {
  canvas: HTMLCanvasElement;
  button: HTMLButtonElement;
  dark: boolean;
  reduced: boolean;
  automatic: boolean;
  onPhase: (phase: Phase) => void;
}

export function animatePile({ canvas, button, dark, reduced, automatic, onPhase }: PileOptions) {
  const seed = crypto.getRandomValues(new Uint32Array(1))[0];
  const logo = button.querySelector("img")!;
  const parent = button.parentElement!;
  const heading = parent.querySelector("h1")!;
  const frame = document.querySelector("#product > div")!;
  const labels = parent.querySelectorAll(".active-skills li");
  let scene: Scene;
  let perchX = 0;
  let perchY = 0;
  let perchScale = 1;
  let perched = false;
  let paint: () => void;
  let bounds: DOMRect;
  let shown: Phase = "pile";
  let visible = false;
  let requested = false;
  let raf = 0;
  // Leave the first paint to the headline and the embedded app. Replays start immediately.
  const startAt = automatic ? performance.now() + 600 : 0;
  let timer = 0;
  let last = 0;
  let size = "";

  // Use the same clock as the wave, so a paused tab can't split the jump from the impact.
  function moveMascot() {
    const t = scene.sorting;
    if (scene.phase === "pile" && perched) return;
    const crouch = Math.max(0, 1 - Math.abs(t + IMPACT - 0.09) / 0.09);
    const returnTrip = automatic ? 0 : Math.max(0, 1 - scene.elapsed / 0.46);
    const flight =
      scene.phase === "pile" ? returnTrip : Math.min(1, Math.max(0, 1 + t / (IMPACT - 0.1)));
    const arc = Math.sin(flight * Math.PI);
    const bounce = t > 0 && t < 0.25 ? Math.sin((t / 0.25) * Math.PI) : 0;
    const squash = crouch * 0.13 + (t >= 0 ? Math.max(0, 1 - t / 0.09) * 0.18 : 0);
    // Swing around the copy before cutting in under the button.
    const narrow = perchX < 230;
    const x = perchX * (1 - flight ** (narrow ? 7 : 4));
    const y = perchY * (1 - flight ** 2) - arc * 42 - bounce * 13;
    const scale = perchScale + (1 - perchScale) * flight ** 2;
    button.style.translate = `${x}px ${y}px`;
    logo.style.rotate = `${9 * (1 - flight) - 30 * arc + 5 * bounce}deg`;
    logo.style.scale = `${scale * (1 + squash)} ${scale * (1 - squash)}`;
    perched = flight === 0;
  }

  function draw(force = false) {
    // Only the button moves between takeoff and impact.
    if (force || scene.phase === "pile" || scene.sorting >= 0) paint();
    if (!reduced) moveMascot();
    const next = scene.phase === "sorting" && scene.sorting >= ROW_REVEAL ? "landing" : scene.phase;
    if (shown !== next) {
      shown = next;
      onPhase(next);
    }
  }

  function repaint(nextDark: boolean) {
    dark = nextDark;
    if (!size) return;
    paint = renderer(canvas, scene, dark);
    draw(true);
  }

  function wake() {
    if (!size || raf || reduced || !visible || document.hidden) return;
    window.clearTimeout(timer);
    const wait = startAt - performance.now();
    if (wait > 0 && !requested) {
      timer = window.setTimeout(wake, wait);
    } else if (scene.resting) {
      last = 0;
      if (automatic) timer = window.setTimeout(tidy, 950);
    } else {
      raf = requestAnimationFrame(tick);
    }
  }

  function tidy() {
    requested = true;
    scene.tidy();
    wake();
  }

  function tick(now: number) {
    raf = 0;
    scene.advance(last ? Math.min((now - last) / 1000, 0.06) : 1 / 90);
    last = now;
    draw();
    if (scene.phase !== "clean") wake();
  }

  function layout() {
    bounds = canvas.getBoundingClientRect();
    if (!bounds.width) return;
    const title = heading.getBoundingClientRect();
    const base = frame.getBoundingClientRect();
    const dockTop = parent.getBoundingClientRect().top + button.offsetTop;
    const logoSize = logo.offsetWidth;
    const pocket = bounds.width / 2;
    // A balanced, wrapped heading can be wider than its last line.
    const text = document.createRange();
    text.selectNodeContents(heading);
    const end = Array.from(text.getClientRects()).at(-1) ?? title;
    perchScale = Math.min(1, (end.height * 0.78) / logoSize);
    const mark = logoSize * perchScale;
    perchX = Math.min(pocket - mark * 0.68, end.right - bounds.left - pocket + mark * 0.73);
    perchY = title.bottom - dockTop - logoSize - mark * 0.11;
    const height = base.top - bounds.top;
    const left = base.left - bounds.left;
    const right = base.right - bounds.left;
    // Anchor the floor to the initial viewport, even on replay after scrolling.
    const viewport = Math.min(window.innerHeight, bounds.height);
    const floor = base.top + window.scrollY - viewport;
    const sideSpace = Math.min(left, bounds.width - right);
    const style = getComputedStyle(labels[0]);
    const stage = {
      font: parseFloat(style.fontSize),
      chipH: labels[0].getBoundingClientRect().height,
      still: reduced,
      width: bounds.width,
      height,
      floor: Math.max(floor, sideSpace < 40 ? 0 : -base.height),
      targets: Array.from(labels, (el) => {
        const label = el.getBoundingClientRect();
        const icon = el.querySelector("svg")!.getBoundingClientRect();
        return {
          iconX: icon.left - label.left + icon.width / 2,
          width: label.width,
          x: label.left + label.width / 2 - bounds.left,
          y: base.top - label.top - label.height / 2,
        };
      }),
      left,
      right,
      titleLeft: title.left - bounds.left - 14,
      titleRight: title.right - bounds.left + 14,
      dockHeight: base.top - dockTop,
      logoSize,
      pocket,
    };
    const next = JSON.stringify(stage);
    if (size === next) return;
    if (size && scene.phase !== "pile") {
      onPhase("clean");
      return;
    }
    // On resize, resume in free fall. Rebuilding a settled pile blocks every resize event.
    const elapsed = size ? Math.min(scene.elapsed, 1) : 0;
    perched = false;
    size = next;
    scene = simulation(stage, seed);
    if (requested) scene.tidy();
    if (elapsed) scene.advance(elapsed);
    repaint(dark);
    button.dataset.ready = "true";
    wake();
  }

  function down(event: PointerEvent) {
    if (reduced || !event.isPrimary || event.button !== 0) return;
    bounds = canvas.getBoundingClientRect();
    if (scene.grab(event.clientX - bounds.left, bounds.top + scene.stage.height - event.clientY)) {
      canvas.setPointerCapture(event.pointerId);
      wake();
    }
  }

  function move(event: PointerEvent) {
    if (canvas.hasPointerCapture(event.pointerId)) {
      scene.move(event.clientX - bounds.left, bounds.top + scene.stage.height - event.clientY);
    }
  }

  function up() {
    scene.release();
  }

  function visibility() {
    last = 0;
    if (visible && !document.hidden) wake();
    else {
      window.clearTimeout(timer);
      cancelAnimationFrame(raf);
      raf = 0;
    }
  }

  layout();
  const resize = new ResizeObserver(layout);
  for (const node of [canvas, heading, button, parent]) resize.observe(node);
  const view = new IntersectionObserver((entries) => {
    visible = entries[entries.length - 1].isIntersecting;
    visibility();
  });
  view.observe(canvas);
  window.addEventListener("resize", layout);
  document.addEventListener("visibilitychange", visibility);
  canvas.addEventListener("pointerdown", down);
  canvas.addEventListener("pointermove", move);
  canvas.addEventListener("lostpointercapture", up);
  return {
    repaint,
    tidy,
    destroy() {
      window.clearTimeout(timer);
      cancelAnimationFrame(raf);
      resize.disconnect();
      view.disconnect();
      window.removeEventListener("resize", layout);
      document.removeEventListener("visibilitychange", visibility);
      canvas.removeEventListener("pointerdown", down);
      canvas.removeEventListener("pointermove", move);
      canvas.removeEventListener("lostpointercapture", up);
      delete button.dataset.ready;
      button.style.translate = "";
      logo.style.rotate = "";
      logo.style.scale = "";
      canvas.width = 0;
    },
  };
}
