import { useEffect, useLayoutEffect, useRef } from "react";
import portrait from "./companion.webp";

const positionKey = "lg_assistant_position";
const frames = {
  idle: 0, blink: 1, wave: 2, wink: 3,
  lifted: 4, left: 5, right: 6, land: 7,
  working: 8, review: 9, done: 10, error: 11,
};
type Frame = keyof typeof frames;
export type Pose = "idle" | "working" | "review" | "done" | "error";
type Step = readonly [frame: Frame, duration: number, jump?: number];
const hello: Step[][] = [
  [["wave", 165], ["wink", 225], ["wave", 150], ["wink", 185], ["wave", 280]],
  [["blink", 110], ["done", 360, -9], ["wink", 250], ["wave", 210]],
  [["wave", 180], ["wink", 270, -4], ["wave", 225], ["blink", 95]],
];
const land: Step[] = [["lifted", 60], ["land", 155, 3], ["done", 325, -5], ["blink", 90]];
const done: Step[] = [["blink", 95], ["done", 365, -10], ["wink", 135], ["done", 290, -5]];

// One cell is 1em square. Keep the full height and trim the transparent sides.
const x = (frame: Frame) => -(frames[frame] % 4) - 0.125 + "em";
const y = (frame: Frame) => -Math.floor(frames[frame] / 4) + "em";

export function Portrait({ pose }: { pose: Frame }) {
  return (
    <span className="lg-portrait" aria-hidden>
      <img
        src={portrait}
        alt=""
        draggable={false}
        style={{ left: "var(--frame-x, " + x(pose) + ")", top: "var(--frame-y, " + y(pose) + ")" }}
      />
    </span>
  );
}

type Drag = {
  pointer: number;
  startX: number;
  startY: number;
  left: number;
  top: number;
  x: number;
  y: number;
  vx: number;
  vy: number;
  time: number;
  moved: boolean;
};

function mount(button: HTMLButtonElement) {
  const reduced = matchMedia("(prefers-reduced-motion: reduce)");
  let raf = 0,
    timer = 0,
    greeting = 0,
    nextHover = 0;
  let drag: Drag | null = null;
  let restPose: Pose = "idle";
  let blockClick = false;
  let position: number[] | null = null;
  try {
    const coords: unknown = JSON.parse(localStorage.getItem(positionKey) ?? "null");
    if (Array.isArray(coords) && coords.length === 2 && coords.every(Number.isFinite)) position = coords;
  } catch {
    /* storage is optional */
  }
  const clamp = (n: number, max: number) => Math.max(0, Math.min(n, max));
  function place(left?: number, top?: number) {
    const w = Math.max(1, innerWidth - button.offsetWidth - 16);
    const h = Math.max(1, innerHeight - button.offsetHeight - 16);
    if (left !== undefined && top !== undefined) {
      position = [clamp(left - 8, w) / w, clamp(top - 8, h) / h];
    }
    if (position) {
      button.style.left = Math.round(8 + clamp(position[0] ?? 1, 1) * w) + "px";
      button.style.top = Math.round(8 + clamp(position[1] ?? 1, 1) * h) + "px";
    }
  }
  function save() {
    try {
      localStorage.setItem(positionKey, JSON.stringify(position));
    } catch {
      /* optional */
    }
  }
  function paint(frame: Frame, dy = 0, tilt = 0) {
    if (button.dataset.frame !== frame) {
      button.dataset.frame = frame;
      button.style.setProperty("--frame-x", x(frame));
      button.style.setProperty("--frame-y", y(frame));
    }
    button.style.setProperty("--lift", "translate(" + -tilt * 0.1 + "px," + dy + "px) rotate(" + tilt + "deg)");
  }
  function halt() {
    cancelAnimationFrame(raf);
    clearTimeout(timer);
    delete button.dataset.frame;
    button.style.removeProperty("--frame-x");
    button.style.removeProperty("--frame-y");
    button.style.removeProperty("--lift");
  }
  function rest() {
    halt();
    if (document.hidden || reduced.matches) return;
    if (restPose === "idle") {
      timer = window.setTimeout(() => play([["blink", 115]]), 3900 + Math.random() * 3600);
    } else if (restPose === "working") {
      timer = window.setTimeout(() => play([["review", 2100]]), 3100);
    }
  }
  function play(steps: Step[]) {
    halt();
    if (document.hidden || reduced.matches) return rest();
    const start = performance.now();
    const animate = (now: number) => {
      let t = Math.max(0, now - start);
      for (const [frame, duration, height = 0] of steps) {
        if (t < duration) {
          paint(frame, height < 0 ? 4 * (t / duration) * (1 - t / duration) * height : height);
          raf = requestAnimationFrame(animate);
          return;
        }
        t -= duration;
      }
      rest();
    };
    animate(start);
  }
  function pickup() {
    halt();
    if (reduced.matches) return paint("lifted");
    let last = performance.now(),
      phase = 0,
      tilt = 0,
      spin = 0;
    const swing = (now: number) => {
      if (!drag?.moved || document.hidden) return;
      const dt = Math.min(0.034, Math.max(0.001, (now - last) / 1000));
      last = now;
      const decay = Math.exp(-Math.max(0, now - drag.time - 40) / 110);
      const vx = drag.vx * decay,
        vy = drag.vy * decay;
      phase += dt * (0.98 + 1.08 * Math.min(1, Math.hypot(vx, vy) / 1150));
      const beat = phase % 1;
      const target = 3.8 * Math.sin(beat * Math.PI * 2) + Math.tanh(vx / 600) * 10;
      spin += (190 * (target - tilt) - 19 * spin) * dt;
      tilt += spin * dt;
      const frame = beat < 0.14 || (beat >= 0.5 && beat < 0.64) ? "lifted" : beat < 0.5 ? "left" : "right";
      paint(frame, -2.5 + Math.sin(beat * 4 * Math.PI) * 1.45 - Math.tanh(vy / 550) * 2.3, tilt);
      raf = requestAnimationFrame(swing);
    };
    raf = requestAnimationFrame(swing);
  }
  const listeners = new AbortController();
  const options = { signal: listeners.signal };
  const reset = () => (drag?.moved ? pickup() : rest());
  const greet = () => {
    if (drag || performance.now() < nextHover || restPose !== "idle") return;
    nextHover = performance.now() + 530;
    play(hello[greeting++ % hello.length] ?? []);
  };
  button.addEventListener(
    "pointerenter",
    (e) => {
      if (e.pointerType !== "touch" && !e.buttons) greet();
    },
    options,
  );
  button.addEventListener(
    "focus",
    () => {
      if (button.matches(":focus-visible")) greet();
    },
    options,
  );
  button.addEventListener(
    "pointerdown",
    (e) => {
      if (!e.isPrimary || e.button !== 0 || drag) return;
      blockClick = false;
      const { left, top } = button.getBoundingClientRect();
      drag = {
        pointer: e.pointerId,
        left,
        top,
        startX: e.clientX,
        startY: e.clientY,
        x: e.clientX,
        y: e.clientY,
        time: performance.now(),
        vx: 0,
        vy: 0,
        moved: false,
      };
      button.setPointerCapture(e.pointerId);
    },
    options,
  );
  button.addEventListener(
    "pointermove",
    (e) => {
      if (!drag || drag.pointer !== e.pointerId) return;
      const dx = e.clientX - drag.startX,
        dy = e.clientY - drag.startY;
      if (!drag.moved) {
        if (Math.hypot(dx, dy) < 6) return;
        drag.moved = true;
        button.dataset.dragging = "true";
        pickup();
      }
      const now = performance.now(),
        dt = Math.max(4, now - drag.time);
      drag.vx = ((e.clientX - drag.x) * 1000) / dt;
      drag.vy = ((e.clientY - drag.y) * 1000) / dt;
      drag.time = now;
      drag.x = e.clientX;
      drag.y = e.clientY;
      place(drag.left + dx, drag.top + dy);
    },
    options,
  );
  function release(e: PointerEvent) {
    if (!drag || drag.pointer !== e.pointerId) return;
    blockClick = drag.moved;
    drag = null;
    delete button.dataset.dragging;
    if (blockClick) {
      save();
      nextHover = performance.now() + 740;
      play(land);
    }
  }
  button.addEventListener("pointerup", release, options);
  button.addEventListener("pointercancel", release, options);
  button.addEventListener("lostpointercapture", release, options);
  button.addEventListener(
    "click",
    (ev) => {
      if (blockClick && ev.detail) ev.stopPropagation();
      blockClick = false;
    },
    options,
  );
  button.addEventListener(
    "keydown",
    (ev) => {
      const { left, top } = button.getBoundingClientRect();
      if (!["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"].includes(ev.key)) return;
      ev.preventDefault();
      place(
        left + (ev.key === "ArrowLeft" ? -16 : ev.key === "ArrowRight" ? 16 : 0),
        top + (ev.key === "ArrowUp" ? -16 : ev.key === "ArrowDown" ? 16 : 0),
      );
      save();
    },
    options,
  );
  window.addEventListener("resize", () => place(), options);
  document.addEventListener("visibilitychange", reset, options);
  reduced.addEventListener("change", reset, options);
  place();
  return {
    pose(next: Pose) {
      const celebrate = restPose === "working" && next === "done";
      restPose = next;
      if (!drag?.moved) {
        if (celebrate) play(done);
        else rest();
      }
    },
    dispose() {
      halt();
      listeners.abort();
    },
  };
}

export interface Anchor {
  "--companion-x": number;
  "--companion-y": number;
}

export function Companion({ label, pose, open }: { label: string; pose: Pose; open: (anchor: Anchor) => void }) {
  const button = useRef<HTMLButtonElement>(null);
  const motion = useRef<ReturnType<typeof mount> | null>(null);
  useLayoutEffect(() => {
    if (button.current) motion.current = mount(button.current);
    return () => motion.current?.dispose();
  }, []);
  useEffect(() => motion.current?.pose(pose), [pose]);
  return (
    <button
      type="button"
      className="lg-companion"
      ref={button}
      aria-label={label}
      aria-haspopup="dialog"
      data-pose={pose}
      onClick={(ev) => {
        const rect = ev.currentTarget.getBoundingClientRect();
        const fraction = (n: number, max: number) => Math.max(0, Math.min(1, (n - 8) / Math.max(1, max - 16)));
        open({
          "--companion-x": fraction(rect.left, innerWidth - rect.width),
          "--companion-y": fraction(rect.top, innerHeight - rect.height),
        });
      }}
    >
      <span className="lg-companion-entry" aria-hidden>
        <Portrait pose={pose} />
        <span className="lg-glints"><i /><i /><i /></span>
      </span>
    </button>
  );
}
