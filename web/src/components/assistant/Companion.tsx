import { useEffect, useRef } from "react";
import frames from "./motion.webp";
import poses from "./status.webp";

type Step = readonly [frame: number, duration: number, jump?: number];
const hello: Step[][] = [
  [
    [1, 105],
    [2, 110],
    [3, 120],
    [2, 125],
    [3, 130],
    [1, 100],
    [4, 170],
    [5, 180],
    [14, 230],
  ],
  [
    [4, 135],
    [5, 125, 2],
    [6, 250, -7],
    [7, 90],
    [13, 105, -1],
    [14, 300],
    [15, 95],
  ],
  [
    [15, 95],
    [1, 110],
    [3, 155],
    [2, 140],
    [3, 145],
    [4, 135],
    [5, 150],
    [14, 210],
  ],
];
const land: Step[] = [
  [8, 55, -2],
  [12, 110],
  [13, 110, -2],
  [7, 80],
  [14, 245],
  [15, 90],
];
const done: Step[] = [
  [4, 110],
  [5, 95, 2],
  [6, 260, -9],
  [7, 90],
  [5, 75],
  [6, 200, -5],
  [12, 110],
  [14, 240],
];
// Optical centers differ slightly between poses, especially while kicking.
const centers = [174, 488, 801, 1112, 174, 488, 801, 1114, 174, 480, 799, 1115, 174, 487, 801, 1114];
const positionKey = "lg_assistant_position";

export type Pose = "idle" | "working" | "review" | "done" | "error";
const poseIndex = { idle: 0, working: 1, review: 2, done: 3, error: 4 };

export function Portrait({ pose }: { pose: Pose }) {
  const index = poseIndex[pose];
  return (
    <span className="lg-assistant-sprite" aria-hidden>
      <img
        src={poses}
        alt=""
        draggable={false}
        style={{
          left: -((index % 3) + (index % 3 === 2 ? 0.13 : 0.14)) + "em",
          top: index > 2 ? "-1em" : 0,
        }}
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
  function paint(index: number, dy = 0, tilt = 0) {
    button.dataset.frame = String(index);
    button.style.setProperty("--sx", 0.375 - (centers[index] ?? 174) / 313.5 + "em");
    button.style.setProperty("--sy", -([0, 314, 627, 940][index >> 2] ?? 0) / 313.5 + "em");
    button.style.setProperty("--lift", "translate(" + -tilt * 0.1 + "px," + dy + "px) rotate(" + tilt + "deg)");
  }
  function halt() {
    cancelAnimationFrame(raf);
    clearTimeout(timer);
    delete button.dataset.frame;
  }
  function rest() {
    halt();
    if (document.hidden || restPose !== "idle") return;
    paint(0);
    if (!reduced.matches) timer = window.setTimeout(() => play([[15, 105]]), 3900 + Math.random() * 3600);
  }
  function play(steps: Step[]) {
    halt();
    if (document.hidden || reduced.matches) return rest();
    const start = performance.now();
    const animate = (now: number) => {
      let t = Math.max(0, now - start);
      for (const [index, duration, height = 0] of steps) {
        if (t < duration) {
          paint(index, index === 6 ? 4 * (t / duration) * (1 - t / duration) * height : height);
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
    if (reduced.matches) return paint(8);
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
      const lead = vx < -110 ? 11 : 9;
      const index =
        beat < 0.14
          ? 8
          : beat < 0.35
            ? lead
            : beat < 0.48
              ? 10
              : beat < 0.61
                ? 8
                : beat < 0.82
                  ? 20 - lead
                  : beat < 0.93
                    ? 10
                    : 8;
      paint(index, -2.5 + Math.sin(beat * 4 * Math.PI) * 1.45 - Math.tanh(vy / 550) * 2.3, tilt);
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

export function Companion({ label, pose, open }: { label: string; pose: Pose; open: () => void }) {
  const button = useRef<HTMLButtonElement>(null);
  const motion = useRef<ReturnType<typeof mount> | null>(null);
  useEffect(() => {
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
      onClick={open}
    >
      <Portrait pose={pose} />
      <span className="lg-assistant-sprite lg-companion-frames" aria-hidden>
        <img alt="" src={frames} draggable={false} />
      </span>
    </button>
  );
}
