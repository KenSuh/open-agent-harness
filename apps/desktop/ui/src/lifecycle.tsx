// 한국어: 켜지는 화면·꺼지는 화면·종료 확인 — Fable 시안의 사진 세 층 구성을 실제 상태와 함께 그린다.
import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState, type CSSProperties, type KeyboardEvent, type ReactNode, type RefObject } from "react";
import { useI18n, type Locale } from "./i18n";
import scene from "./assets/lifecycle/s1-scene.webp";
import mid from "./assets/lifecycle/s1-mid.webp";
import near from "./assets/lifecycle/s1-near.webp";
import appIcon from "./assets/lifecycle/oah-app-a.svg";
import wordmarkSource from "./assets/lifecycle/oah-wordmark.svg?raw";
import "./lifecycle.css";

export type LifecycleActivity = {
  active: number;
  running: number;
  failed: number;
  pending: number;
  landing: number;
  attention?: number;
};

export type LifecycleQuitState = {
  writing: boolean | null;
  activity: LifecycleActivity | null;
  nextProject?: string | null;
};

export type LifecycleProps = {
  version: string | null;
  boot: boolean;
  project: { name: string; restored: boolean } | null;
  agents: { installed: number; total: number } | null;
  preparation: string | null;
  activity: LifecycleActivity | null;
  onCloseRequest?: (listener: () => void) => Promise<() => void>;
  loadQuitState?: () => Promise<LifecycleQuitState>;
  closeApp?: () => Promise<void>;
  onObscureChange?: (obscured: boolean) => void;
};

/** The supplied wordmark file as it is; only its label is taken off because the paragraph around it carries the name. */
const WORDMARK = wordmarkSource.replace(' role="img" aria-label="oah"', ' aria-hidden="true" focusable="false"');

// ── Timing, taken from the mock's photo look (preview/app.js launchPhoto / quitPhoto) ──
/** When each startup line is reached, in ms. */
const MARKS = [1300, 1850, 2400, 2950] as const;
/** Seconds: the pose just before the camera passes through the round window; startup waits here until boot ends. */
const HOLD = 3.4;
const LAUNCH_END = 4.95;
const FADE_MS = 470;
const QUIT_END = 7.5;
const FAREWELL_TEXT_AT = 1500;
/** Startup never covers the app longer than this, even when native start-up never answers. */
const STALL_MS = 12000;
/** Reduced motion: the still frame stays at least this long, so it reads as a frame and not a flash. */
const STILL_MIN_MS = 1200;
const STILL_QUIT_MS = 1500;
const QUIT_POLL_MS = 1500;
const IMAGE_WAIT_MS = 2500;

const clamp = (v: number, a = 0, b = 1) => (v < a ? a : v > b ? b : v);
const lerp = (a: number, b: number, t: number) => a + (b - a) * t;
const smooth = (a: number, b: number, v: number) => {
  const p = clamp((v - a) / (b - a));
  return p * p * (3 - 2 * p);
};
const ease = (t: number) => (t < 0.5 ? 4 * t * t * t : 1 - Math.pow(-2 * t + 2, 3) / 2);
/** The round window's diameter as a share of the frame height. */
const CIRCLE = 0.5059;

type Strings = {
  verSub: string;
  starting: string;
  lines: readonly [string, string, string, string];
  reading: string;
  notYet: string;
  unavailable: string;
  noProject: string;
  notReopened: (name: string) => string;
  activity: (a: LifecycleActivity) => string;
  skip: string;
  quitTitle: string;
  quitLede: string;
  leasesOn: (n: number) => string;
  leasesOnBody: string;
  leasesOff: string;
  leasesOffBody: string;
  checksOn: (n: number) => string;
  checksRunningBody: string;
  checksIdleBody: string;
  checksOff: string;
  checksOffBody: string;
  activityLoading: string;
  activityUnknown: string;
  activityUnknownBody: string;
  writeLoading: string;
  writeOn: string;
  writeOnBody: string;
  writeOff: string;
  writeOffBody: string;
  writeUnknown: string;
  writeUnknownBody: string;
  writeDone: string;
  seal: {
    active: string;
    safe: string;
    reading: string;
    unknown: string;
    attention: string;
    running: (n: number) => string;
    pending: (n: number) => string;
    landing: (n: number) => string;
    failed: (n: number) => string;
    needsReview: (n: number) => string;
  };
  cancel: string;
  quit: string;
  waiting: string;
  cancelled: string;
  closeFailed: string;
  bye: string;
  byeNext: (name: string) => string;
  byeActive: (n: number) => string;
  byeGeneric: string;
};

const remaining = (a: LifecycleActivity) => a.running + a.pending + a.landing + a.failed + (a.attention ?? 0);

const STRINGS: Record<Locale, Strings> = {
  en: {
    verSub: "Reads only on this computer",
    starting: "Starting Open Agent Harness",
    lines: ["Check agents", "Reopen project", "Read preparation", "Read work and checks"],
    reading: "Reading…",
    notYet: "Not read yet",
    unavailable: "Not available",
    noProject: "None",
    notReopened: (name) => name + " · not reopened",
    activity: (a) => a.active + " · " + remaining(a) + " left" + (a.failed > 0 ? " · " + a.failed + " failed" : ""),
    skip: "Skip",
    quitTitle: "Quit OAH?",
    quitLede: "Closing the app does not stop the agents' work. Check what is left before you close.",
    leasesOn: (n) => (n === 1 ? "1 active task stays as it is" : n + " active tasks stay as they are"),
    leasesOnBody: "The agents holding them keep going in their terminals.",
    leasesOff: "No active tasks",
    leasesOffBody: "No agent holds a task in this project now.",
    checksOn: (n) => (n === 1 ? "1 check remains" : n + " checks remain"),
    checksRunningBody: "Running checks keep going in their sessions. You can see the results the next time you open OAH.",
    checksIdleBody: "You can see them the next time you open OAH.",
    checksOff: "No checks remain",
    checksOffBody: "Every recorded check has a result.",
    activityLoading: "Reading active work and checks…",
    activityUnknown: "Couldn't read active work and checks",
    activityUnknownBody: "The agents' work continues either way.",
    writeLoading: "Checking writes in the app…",
    writeOn: "OAH is writing to the project",
    writeOnBody: "Closing now would interrupt it. OAH stays open, and you can quit safely when it finishes.",
    writeOff: "OAH is not writing to the project",
    writeOffBody: "Nothing is interrupted if you close now.",
    writeUnknown: "Couldn't tell whether OAH is writing",
    writeUnknownBody: "If a write is running in the app, closing now would interrupt it.",
    writeDone: "The write finished. You can quit safely.",
    seal: {
      active: "Active",
      safe: "Safe",
      reading: "Reading",
      unknown: "Unknown",
      attention: "Needs attention",
      running: (n) => "Running " + n,
      pending: (n) => "Not run " + n,
      landing: (n) => "At landing " + n,
      failed: (n) => "Failed " + n,
      needsReview: (n) => "Needs review " + n,
    },
    cancel: "Cancel",
    quit: "Quit OAH",
    waiting: "Waiting for the write…",
    cancelled: "Quit cancelled.",
    closeFailed: "OAH could not close. Try again.",
    bye: "Today's work is closed",
    byeNext: (name) => "Next time, OAH opens " + name + " again.",
    byeActive: (n) => (n === 1 ? "The agent's active task marker stays in place." : "The agents' " + n + " active task markers stay in place."),
    byeGeneric: "The agents' work outside the app keeps going.",
  },
  ko: {
    verSub: "이 컴퓨터에서만 읽습니다",
    starting: "Open Agent Harness를 켜는 중",
    lines: ["에이전트 확인", "마지막 프로젝트 다시 열기", "준비 상태 읽기", "작업 중과 검증 읽기"],
    reading: "읽는 중…",
    notYet: "아직 읽지 못함",
    unavailable: "읽지 못함",
    noProject: "없음",
    notReopened: (name) => name + " · 다시 열지 못함",
    activity: (a) => a.active + " · 남은 " + remaining(a) + (a.failed > 0 ? " · 실패 " + a.failed : ""),
    skip: "건너뛰기",
    quitTitle: "OAH를 종료할까요?",
    quitLede: "앱을 닫아도 에이전트의 작업은 멈추지 않습니다. 닫기 전에 남은 일을 확인하세요.",
    leasesOn: (n) => "작업 중 " + n + "개는 그대로 유지됩니다",
    leasesOnBody: "맡은 에이전트가 터미널에서 계속 진행합니다.",
    leasesOff: "작업 중인 일이 없습니다",
    leasesOffBody: "이 프로젝트에서 작업을 맡은 에이전트가 없습니다.",
    checksOn: (n) => "검증 " + n + "개가 남아 있습니다",
    checksRunningBody: "실행 중인 검증은 세션에서 계속 돌고, 결과는 다음에 열 때 볼 수 있습니다.",
    checksIdleBody: "다음에 열 때 이어서 볼 수 있습니다.",
    checksOff: "남은 검증이 없습니다",
    checksOffBody: "기록된 검증에 모두 결과가 있습니다.",
    activityLoading: "작업 중과 검증을 읽는 중…",
    activityUnknown: "작업 중과 검증을 읽지 못했습니다",
    activityUnknownBody: "어느 쪽이든 에이전트의 작업은 계속됩니다.",
    writeLoading: "앱에서 쓰는 작업을 확인하는 중…",
    writeOn: "OAH가 프로젝트에 쓰는 중입니다",
    writeOnBody: "지금 닫으면 쓰기가 중단됩니다. 앱은 열린 채로 두고, 끝나면 안전하게 종료할 수 있습니다.",
    writeOff: "OAH가 프로젝트에 쓰는 작업이 없습니다",
    writeOffBody: "지금 닫아도 중단되는 작업이 없습니다.",
    writeUnknown: "프로젝트에 쓰는 중인지 확인하지 못했습니다",
    writeUnknownBody: "앱에서 쓰는 작업이 있다면 지금 닫을 때 중단됩니다.",
    writeDone: "쓰기가 끝났습니다. 이제 안전하게 종료할 수 있습니다.",
    seal: {
      active: "작업 중",
      safe: "안전",
      reading: "읽는 중",
      unknown: "알 수 없음",
      attention: "확인 필요",
      running: (n) => "실행 중 " + n,
      pending: (n) => "미실행 " + n,
      landing: (n) => "착지 시 " + n,
      failed: (n) => "실패 " + n,
      needsReview: (n) => "확인 필요 " + n,
    },
    cancel: "취소",
    quit: "OAH 종료",
    waiting: "쓰기가 끝나길 기다리는 중…",
    cancelled: "종료를 취소했습니다.",
    closeFailed: "OAH를 닫지 못했습니다. 다시 시도하세요.",
    bye: "오늘 작업을 닫았습니다",
    byeNext: (name) => "다음에 열면 " + name + "부터 이어집니다.",
    byeActive: (n) => "에이전트의 작업 중 표시 " + n + "개는 그대로 유지됩니다.",
    byeGeneric: "앱 밖에서 하던 에이전트의 작업은 계속됩니다.",
  },
};

// ── Small hooks ──

const REDUCE_QUERY = "(prefers-reduced-motion: reduce)";

function useReducedMotion(): boolean {
  const [reduced, setReduced] = useState(() => typeof matchMedia === "function" && matchMedia(REDUCE_QUERY).matches);
  useEffect(() => {
    if (typeof matchMedia !== "function") return;
    const query = matchMedia(REDUCE_QUERY);
    const change = () => setReduced(query.matches);
    change();
    query.addEventListener("change", change);
    return () => query.removeEventListener("change", change);
  }, []);
  return reduced;
}

/** The latest value of a prop, for timers and native listeners that must not restart when it changes. */
function useLatest<T>(value: T): RefObject<T> {
  const ref = useRef(value);
  useLayoutEffect(() => {
    ref.current = value;
  });
  return ref;
}

/** Whether all three photo layers decoded; `null` while waiting. A missing layer falls back to the plain dark look. */
function useLayersReady(): boolean | null {
  const [ready, setReady] = useState<boolean | null>(null);
  useEffect(() => {
    let live = true;
    const load = (src: string) =>
      new Promise<void>((resolve, reject) => {
        const image = new Image();
        image.onload = () => {
          if (typeof image.decode === "function") image.decode().then(resolve, resolve);
          else resolve();
        };
        image.onerror = () => reject(new Error("layer"));
        image.src = src;
      });
    const wait = window.setTimeout(() => live && setReady((now) => (now === null ? true : now)), IMAGE_WAIT_MS);
    Promise.all([load(scene), load(mid), load(near)]).then(
      () => live && setReady(true),
      () => live && setReady(false),
    );
    return () => {
      live = false;
      window.clearTimeout(wait);
    };
  }, []);
  return ready;
}

// ── The photo stage: background (scene) · ring of letters · copy · desk (mid) · near props, then dim and lamp ──

type StageRefs = {
  root: RefObject<HTMLDivElement | null>;
  frame: RefObject<HTMLDivElement | null>;
  slot: RefObject<HTMLDivElement | null>;
  mid: RefObject<HTMLImageElement | null>;
  near: RefObject<HTMLImageElement | null>;
  dim: RefObject<HTMLDivElement | null>;
  lamp: RefObject<HTMLSpanElement | null>;
};

type Stage = {
  refs: StageRefs;
  /** zoom of the whole frame, e = how far through the window (0..1), dim and lamp opacity. */
  pose: (zoom: number, e: number, dim: number, lamp: number) => void;
  /** The zoom at which the window fills the screen. */
  throughZoom: () => number;
};

function useStage(reduced: boolean): Stage {
  const refs: StageRefs = {
    root: useRef<HTMLDivElement>(null),
    frame: useRef<HTMLDivElement>(null),
    slot: useRef<HTMLDivElement>(null),
    mid: useRef<HTMLImageElement>(null),
    near: useRef<HTMLImageElement>(null),
    dim: useRef<HTMLDivElement>(null),
    lamp: useRef<HTMLSpanElement>(null),
  };
  // Transient values live in refs: they change every frame and never need a render.
  const pointer = useRef({ px: 0, py: 0, tx: 0, ty: 0 });
  const size = useRef({ w: 1, h: 1, d: 1 });

  const layout = useCallback(() => {
    const root = refs.root.current;
    const frame = refs.frame.current;
    if (!root || !frame) return;
    const w = root.clientWidth || window.innerWidth;
    const h = root.clientHeight || window.innerHeight;
    const fw = Math.max(w, (h * 16) / 9) * 1.08;
    const fh = (fw * 9) / 16;
    size.current = { w, h, d: fh * CIRCLE };
    frame.style.width = fw + "px";
    frame.style.height = fh + "px";
    frame.style.left = (w - fw) / 2 + "px";
    frame.style.top = (h - fh) / 2 + "px";
    frame.style.setProperty("--lc-d", size.current.d.toFixed(1) + "px");
  }, []);

  useLayoutEffect(() => {
    layout();
    window.addEventListener("resize", layout);
    return () => window.removeEventListener("resize", layout);
  }, [layout]);

  useEffect(() => {
    if (reduced) return;
    const move = (event: PointerEvent) => {
      pointer.current.tx = (event.clientX / window.innerWidth) * 2 - 1;
      pointer.current.ty = (event.clientY / window.innerHeight) * 2 - 1;
    };
    window.addEventListener("pointermove", move, { passive: true });
    return () => window.removeEventListener("pointermove", move);
  }, [reduced]);

  const pose = useCallback((zoom: number, e: number, dim: number, lamp: number) => {
    const p = pointer.current;
    p.px += (p.tx - p.px) * 0.06;
    p.py += (p.ty - p.py) * 0.06;
    const { frame, mid: midLayer, near: nearLayer, slot, dim: dimLayer, lamp: lampDot } = refs;
    if (frame.current) frame.current.style.transform = "translate(" + (-p.px * 7).toFixed(1) + "px," + (-p.py * 5).toFixed(1) + "px) scale(" + zoom.toFixed(4) + ")";
    if (midLayer.current) midLayer.current.style.transform = "translate(" + ((p.px * 12) / zoom).toFixed(1) + "px," + ((p.py * 6) / zoom).toFixed(1) + "px) scale(" + lerp(1, 1.4, e).toFixed(3) + ")";
    if (nearLayer.current) {
      nearLayer.current.style.transform = "translate(" + ((p.px * 34) / zoom).toFixed(1) + "px," + ((p.py * 20) / zoom).toFixed(1) + "px) scale(" + lerp(1, 2.6, e).toFixed(3) + ")";
      nearLayer.current.style.opacity = (1 - smooth(0, 0.5, e)).toFixed(3);
    }
    if (slot.current) slot.current.style.opacity = (1 - smooth(0, 0.3, e)).toFixed(3);
    if (dimLayer.current) dimLayer.current.style.opacity = dim.toFixed(3);
    if (lampDot.current) lampDot.current.style.opacity = lamp.toFixed(3);
  }, []);

  const throughZoom = useCallback(() => (1.1 * Math.hypot(size.current.w, size.current.h)) / size.current.d, []);

  const stable = useRef<Stage | null>(null);
  if (!stable.current) stable.current = { refs, pose, throughZoom };
  return stable.current;
}

const RING_TEXT = "OPEN AGENT HARNESS · ".repeat(7);
const RING_TEXT_OUTER = "OPEN AGENT HARNESS · ".repeat(8);

function PhotoStage({ stage, photo, children }: { stage: Stage; photo: boolean; children: ReactNode }) {
  const id = useId();
  const inner = "lc-r1" + id;
  const outer = "lc-r2" + id;
  const { refs } = stage;
  return (
    <div className="lc-pstage" hidden={!photo}>
      <div className="lc-pframe" ref={refs.frame}>
        <img className="lc-pl" src={scene} alt="" draggable={false} />
        <svg className="lc-pl lc-ring" viewBox="0 0 1600 900" aria-hidden="true">
          <defs>
            <path id={inner} d="M799.4 164.3a288 288 0 1 1-.01 0" />
            <path id={outer} d="M799.4 112.3a340 340 0 1 1-.01 0" />
          </defs>
          <g className="lc-r1">
            <text fontSize="15" textLength="1800" lengthAdjust="spacing">
              <textPath href={"#" + inner}>{RING_TEXT}</textPath>
            </text>
          </g>
          <g className="lc-r2">
            <text fontSize="15" textLength="2126" lengthAdjust="spacing">
              <textPath href={"#" + outer}>{RING_TEXT_OUTER}</textPath>
            </text>
          </g>
        </svg>
        <div className="lc-pslot" ref={refs.slot}>
          {children}
        </div>
        <img className="lc-pl" ref={refs.mid} src={mid} alt="" draggable={false} />
        <img className="lc-pl" ref={refs.near} src={near} alt="" draggable={false} />
        <div className="lc-pdim" ref={refs.dim} />
        <span className="lc-plamp" ref={refs.lamp} />
      </div>
    </div>
  );
}

// ── Startup ──

type LineState = "" | "run" | "done" | "none";

type Line = { label: string; value: string | null; state: LineState; num?: boolean; raw?: boolean };

function startupLines(props: LifecycleProps, s: Strings, reached: number, stalled: boolean): Line[] {
  // A line that is reached shows its recorded result when it is known. Missing state is never shown as known:
  // while booting it reads; once boot ended (or stalled) it says it was not read.
  const missing = props.boot ? (stalled ? s.notYet : s.reading) : s.unavailable;
  const settled = !props.boot || stalled;
  const line = (index: number, label: string, value: string | null, extra: Partial<Line> = {}, known = value !== null): Line => {
    if (index >= reached) return { label, value: null, state: "" };
    if (known) return { label, value, state: "done", ...extra };
    return { label, value: missing, state: settled ? "none" : "run" };
  };
  const { agents, project, activity, preparation } = props;
  const projectValue = project ? (project.restored ? project.name : s.notReopened(project.name)) : props.boot ? null : s.noProject;
  return [
    line(0, s.lines[0], agents ? agents.installed + " / " + agents.total : null, { num: true }),
    line(1, s.lines[1], projectValue, { raw: project !== null }),
    line(2, s.lines[2], preparation, { raw: true }),
    line(3, s.lines[3], activity ? s.activity(activity) : null, { num: true }),
  ];
}

function StartupCopy({ lines, version, s, draw }: { lines: Line[]; version: string | null; s: Strings; draw: boolean }) {
  const done = lines.filter((line) => line.state === "done" || line.state === "none").length;
  return (
    <div className="lc-mid" data-draw={draw ? "" : undefined} role="status" aria-label={s.starting}>
      <p className="lc-word" translate="no">
        <span className="lc-wm" dangerouslySetInnerHTML={{ __html: WORDMARK }} />
        <span className="lc-sr">Open Agent Harness</span>
      </p>
      <p className="lc-ver">
        <span translate="no">{version ? "Open Agent Harness · v" + version : "Open Agent Harness"}</span>
        <span className="lc-ver-sub">{s.verSub}</span>
      </p>
      <div className="lc-bar" aria-hidden="true">
        <span style={{ "--lc-p": clamp(done / lines.length) } as CSSProperties} />
      </div>
      <ul className="lc-lines">
        {lines.map((line) => (
          <li key={line.label} data-s={line.state}>
            <span>{line.label}</span>
            {line.value === null ? (
              <span />
            ) : (
              <span className={line.num && line.state === "done" ? "lc-num" : undefined} translate={line.raw && line.state === "done" ? "no" : undefined}>
                {line.value}
              </span>
            )}
          </li>
        ))}
      </ul>
    </div>
  );
}

function Startup({ props, s, reduced, onDone }: { props: LifecycleProps; s: Strings; reduced: boolean; onDone: () => void }) {
  const stage = useStage(reduced);
  const layers = useLayersReady();
  const photo = layers !== false;
  const [reached, setReached] = useState(reduced ? MARKS.length : 0);
  const [stalled, setStalled] = useState(false);
  const [leaving, setLeaving] = useState(false);
  const [skipped, setSkipped] = useState(false);
  const ready = !props.boot || stalled || skipped;
  const readyRef = useLatest(ready);
  const doneRef = useLatest(onDone);

  useEffect(() => {
    const timer = window.setTimeout(() => setStalled(true), STALL_MS);
    return () => window.clearTimeout(timer);
  }, []);

  // Skip leaves at once, without waiting for the camera.
  useEffect(() => {
    if (!skipped) return;
    setLeaving(true);
    const timer = window.setTimeout(() => doneRef.current(), reduced ? 0 : 260);
    return () => window.clearTimeout(timer);
  }, [skipped, reduced, doneRef]);

  // Reduced motion: one still frame, every line reached, gone soon after boot ends.
  useEffect(() => {
    if (reduced && layers !== null) stage.pose(1, 0, 0, 1);
  }, [reduced, layers, stage]);
  useEffect(() => {
    if (!reduced || skipped) return;
    setReached(MARKS.length);
    let shownLongEnough = false;
    let finished = false;
    const finish = () => {
      if (finished) return;
      finished = true;
      doneRef.current();
    };
    const min = window.setTimeout(() => {
      shownLongEnough = true;
      if (readyRef.current) finish();
    }, STILL_MIN_MS);
    const poll = window.setInterval(() => {
      if (shownLongEnough && readyRef.current) finish();
    }, 100);
    return () => {
      window.clearTimeout(min);
      window.clearInterval(poll);
    };
  }, [reduced, skipped, readyRef, doneRef]);

  // Full motion: the mock's camera, on a clock that pauses at the window until boot ends.
  useEffect(() => {
    if (reduced || skipped || layers === null) return;
    const zoomThrough = stage.throughZoom();
    let t = 0;
    let last = performance.now();
    let raf = 0;
    let fade = 0;
    let reachedNow = 0;
    const at = (time: number) => {
      const lights = smooth(0.25, 1.3, time);
      const settle = 1 - Math.pow(1 - clamp(time / 3.3), 3);
      const e = ease(clamp((time - HOLD) / 1.5));
      stage.pose(lerp(1.07, 1, settle) * Math.pow(zoomThrough, e), e, 0.94 * (1 - lights), 1 - smooth(0.7, 1, e));
    };
    const frame = (now: number) => {
      const dt = Math.min((now - last) / 1000, 0.1);
      last = now;
      t = readyRef.current ? t + dt : Math.min(t + dt, HOLD);
      if (photo) at(t);
      const count = MARKS.filter((mark) => mark / 1000 <= t).length;
      if (count !== reachedNow) {
        reachedNow = count;
        setReached(count);
      }
      if (t < LAUNCH_END) {
        raf = requestAnimationFrame(frame);
      } else {
        setLeaving(true);
        fade = window.setTimeout(() => doneRef.current(), FADE_MS);
      }
    };
    raf = requestAnimationFrame(frame);
    return () => {
      cancelAnimationFrame(raf);
      window.clearTimeout(fade);
    };
  }, [reduced, skipped, layers, photo, stage, readyRef, doneRef]);

  const lines = startupLines(props, s, reached, stalled);
  return (
    <div className="lc-boot" ref={stage.refs.root} data-look={photo ? "photo" : undefined} data-leaving={leaving ? "" : undefined} data-skipped={skipped ? "" : undefined}>
      <PhotoStage stage={stage} photo={photo}>
        {photo ? <StartupCopy lines={lines} version={props.version} s={s} draw={!reduced} /> : null}
      </PhotoStage>
      {photo ? null : <StartupCopy lines={lines} version={props.version} s={s} draw={!reduced} />}
      <button type="button" className="lc-btn lc-skip" onClick={() => setSkipped(true)} disabled={leaving}>
        {s.skip}
      </button>
    </div>
  );
}

// ── Leave: the confirmation sheet ──

type SealKind = "ok" | "warn" | "run" | "idle" | "later" | "fail";

const ICON_PATHS = {
  lock: "M6.5 11h11A1.5 1.5 0 0 1 19 12.5v6a1.5 1.5 0 0 1-1.5 1.5h-11A1.5 1.5 0 0 1 5 18.5v-6A1.5 1.5 0 0 1 6.5 11zM8 11V8a4 4 0 0 1 8 0v3",
  clipboard: "M7 5h10a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2zM9 5V3.5h6V5M8.5 13l2.2 2.2L15.5 10.5",
  book: "M4 5.5c3-1 5.5-.5 8 1 2.5-1.5 5-2 8-1V18c-3-1-5.5-.5-8 1-2.5-1.5-5-2-8-1zM12 6.5V19",
  check: "M5 12.5l4.5 4.5L19 7.5",
  alert: "M12 6.5v7M12 17.2v.3",
  dots: "M6 12h.01M12 12h.01M18 12h.01",
  ring: "M12 5.5a6.5 6.5 0 1 0 0 13a6.5 6.5 0 1 0 0-13",
  clock: "M12 4a8 8 0 1 0 0 16a8 8 0 1 0 0-16M12 8v4.5l3 2",
  x: "M6.5 6.5l11 11M17.5 6.5l-11 11",
} as const;

const SEAL_ICON: Record<SealKind, keyof typeof ICON_PATHS> = { ok: "check", warn: "alert", fail: "x", run: "dots", idle: "ring", later: "clock" };

function Icon({ name }: { name: keyof typeof ICON_PATHS }) {
  return (
    <svg className="lc-i" viewBox="0 0 24 24" aria-hidden="true" focusable="false">
      <path d={ICON_PATHS[name]} />
    </svg>
  );
}

function Seal({ kind, children }: { kind: SealKind; children: string }) {
  return (
    <span className={"lc-seal" + (kind === "idle" ? "" : " lc-seal-" + kind)}>
      <Icon name={SEAL_ICON[kind]} />
      {children}
    </span>
  );
}

type Row = { icon: keyof typeof ICON_PATHS; title: string; body: string; seals: { kind: SealKind; text: string }[] };

type QuitView =
  | { status: "loading" }
  | { status: "ready"; writing: boolean | null; activity: LifecycleActivity | null; nextProject: string | null };

function quitRows(view: QuitView, s: Strings): Row[] {
  if (view.status === "loading") {
    return [
      { icon: "lock", title: s.activityLoading, body: s.activityUnknownBody, seals: [{ kind: "idle", text: s.seal.reading }] },
      { icon: "book", title: s.writeLoading, body: s.writeUnknownBody, seals: [{ kind: "idle", text: s.seal.reading }] },
    ];
  }
  const rows: Row[] = [];
  const a = view.activity;
  if (a) {
    rows.push(
      a.active > 0
        ? { icon: "lock", title: s.leasesOn(a.active), body: s.leasesOnBody, seals: [{ kind: "run", text: s.seal.active }] }
        : { icon: "lock", title: s.leasesOff, body: s.leasesOffBody, seals: [{ kind: "ok", text: s.seal.safe }] },
    );
    const left = remaining(a);
    if (left > 0) {
      const seals: Row["seals"] = [];
      if (a.running > 0) seals.push({ kind: "run", text: s.seal.running(a.running) });
      if (a.pending > 0) seals.push({ kind: "idle", text: s.seal.pending(a.pending) });
      if (a.landing > 0) seals.push({ kind: "later", text: s.seal.landing(a.landing) });
      if (a.failed > 0) seals.push({ kind: "fail", text: s.seal.failed(a.failed) });
      if (a.attention) seals.push({ kind: "warn", text: s.seal.needsReview(a.attention) });
      rows.push({ icon: "clipboard", title: s.checksOn(left), body: a.running > 0 ? s.checksRunningBody : s.checksIdleBody, seals });
    } else {
      rows.push({ icon: "clipboard", title: s.checksOff, body: s.checksOffBody, seals: [{ kind: "ok", text: s.seal.safe }] });
    }
  } else {
    rows.push({ icon: "lock", title: s.activityUnknown, body: s.activityUnknownBody, seals: [{ kind: "idle", text: s.seal.unknown }] });
  }
  if (view.writing === true) rows.push({ icon: "book", title: s.writeOn, body: s.writeOnBody, seals: [{ kind: "warn", text: s.seal.attention }] });
  else if (view.writing === false) rows.push({ icon: "book", title: s.writeOff, body: s.writeOffBody, seals: [{ kind: "ok", text: s.seal.safe }] });
  else rows.push({ icon: "book", title: s.writeUnknown, body: s.writeUnknownBody, seals: [{ kind: "warn", text: s.seal.unknown }] });
  return rows;
}

const FOCUSABLE = 'button:not([disabled]), [href], input:not([disabled]), [tabindex]:not([tabindex="-1"])';

function QuitSheet({ view, s, note, onCancel, onConfirm }: { view: QuitView; s: Strings; note: string | null; onCancel: () => void; onConfirm: () => void }) {
  const titleId = useId();
  const sheet = useRef<HTMLDivElement>(null);
  const title = useRef<HTMLHeadingElement>(null);
  const [on, setOn] = useState(false);
  useEffect(() => {
    // Two frames so the sheet's entrance transition runs, as in the mock; focus moves to the title.
    let second = 0;
    const first = requestAnimationFrame(() => {
      second = requestAnimationFrame(() => setOn(true));
    });
    title.current?.focus({ preventScroll: true });
    return () => {
      cancelAnimationFrame(first);
      cancelAnimationFrame(second);
    };
  }, []);
  const writing = view.status === "ready" && view.writing === true;
  const blocked = view.status === "loading" || writing;
  const keydown = (event: KeyboardEvent) => {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      onCancel();
      return;
    }
    if (event.key !== "Tab" || !sheet.current) return;
    const items = Array.from(sheet.current.querySelectorAll<HTMLElement>(FOCUSABLE));
    if (items.length === 0) {
      event.preventDefault();
      return;
    }
    const first = items[0]!;
    const last = items[items.length - 1]!;
    const active = document.activeElement;
    if (event.shiftKey && (active === first || active === title.current || !sheet.current.contains(active))) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && (active === last || !sheet.current.contains(active))) {
      event.preventDefault();
      first.focus();
    }
  };
  return (
    <>
      <div className="lc-scrim" data-on={on ? "" : undefined} onClick={onCancel} />
      <div
        className="lc-sheet"
        ref={sheet}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        aria-busy={view.status === "loading"}
        data-on={on ? "" : undefined}
        onKeyDown={keydown}
      >
        <h2 id={titleId} ref={title} tabIndex={-1}>
          {s.quitTitle}
        </h2>
        <p>{s.quitLede}</p>
        <ul className="lc-ledger">
          {quitRows(view, s).map((row) => (
            <li key={row.icon} data-many={row.seals.reduce((sum, seal) => sum + seal.text.length, 0) > 24 ? "" : undefined}>
              <span className="lc-glyph">
                <Icon name={row.icon} />
              </span>
              <div className="lc-what">
                <strong>{row.title}</strong>
                <p>{row.body}</p>
              </div>
              <div className="lc-side">
                {row.seals.map((seal) => (
                  <Seal key={seal.text} kind={seal.kind}>
                    {seal.text}
                  </Seal>
                ))}
              </div>
            </li>
          ))}
        </ul>
        <p className="lc-note" role="status" aria-live="polite">
          {note ?? ""}
        </p>
        <div className="lc-actions">
          <button type="button" className="lc-btn" onClick={onCancel}>
            {s.cancel}
          </button>
          <button type="button" className="lc-btn lc-btn-primary" onClick={onConfirm} disabled={blocked}>
            {writing ? s.waiting : s.quit}
          </button>
        </div>
      </div>
    </>
  );
}

// ── Leave: the farewell ──

function Farewell({ s, version, text, reduced, onEnd }: { s: Strings; version: string | null; text: string; reduced: boolean; onEnd: () => void }) {
  const stage = useStage(reduced);
  const layers = useLayersReady();
  const photo = layers !== false;
  const [shown, setShown] = useState(false);
  const [visible, setVisible] = useState(reduced);
  const endRef = useLatest(onEnd);

  useEffect(() => {
    if (!reduced) return;
    setShown(true);
    setVisible(true);
    const timer = window.setTimeout(() => endRef.current(), STILL_QUIT_MS);
    return () => window.clearTimeout(timer);
  }, [reduced, endRef]);
  useEffect(() => {
    if (layers === null) return;
    if (reduced) {
      stage.pose(1, 0, 0, 1);
      return;
    }
    const zoomThrough = stage.throughZoom();
    const at = (t: number) => {
      const e = 1 - ease(clamp((t - 0.25) / 1.9));
      stage.pose(Math.pow(zoomThrough, e) * lerp(1, 1.05, smooth(2.2, 7, t)), e, 0.96 * smooth(4.6, 6, t), smooth(0.6, 1.6, t) * (1 - smooth(6.6, 7.4, t)));
    };
    if (photo) at(0);
    const show = requestAnimationFrame(() => setVisible(true));
    const reveal = window.setTimeout(() => setShown(true), FAREWELL_TEXT_AT);
    const t0 = performance.now();
    let raf = 0;
    let ended = false;
    const frame = (now: number) => {
      const t = (now - t0) / 1000;
      if (photo) at(t);
      if (t < QUIT_END) raf = requestAnimationFrame(frame);
      else if (!ended) {
        ended = true;
        endRef.current();
      }
    };
    raf = requestAnimationFrame(frame);
    return () => {
      cancelAnimationFrame(show);
      cancelAnimationFrame(raf);
      window.clearTimeout(reveal);
    };
  }, [layers, photo, reduced, stage, endRef]);

  const copy = (
    <div className="lc-mid lc-farewell" data-on={shown ? "" : undefined} role="status">
      <img src={appIcon} alt="" width={64} height={64} />
      <h2 className="lc-bye">{s.bye}</h2>
      <p>{text}</p>
      <p className="lc-ver" translate="no">
        {version ? "Open Agent Harness · v" + version : "Open Agent Harness"}
      </p>
    </div>
  );
  return (
    <div className="lc-boot lc-quit" ref={stage.refs.root} data-look={photo ? "photo" : undefined} data-visible={visible ? "" : undefined}>
      <PhotoStage stage={stage} photo={photo}>
        {photo ? copy : null}
      </PhotoStage>
      {photo ? null : copy}
    </div>
  );
}

// ── The whole lifecycle ──

type Phase = "launch" | "app" | "ask" | "farewell";

export function Lifecycle(props: LifecycleProps) {
  const { locale } = useI18n();
  const s = STRINGS[locale];
  const reduced = useReducedMotion();
  const [phase, setPhase] = useState<Phase>("launch");
  const [view, setView] = useState<QuitView>({ status: "loading" });
  const [note, setNote] = useState<string | null>(null);
  const [toast, setToast] = useState<string | null>(null);
  const opener = useRef<Element | null>(null);
  const phaseRef = useLatest(phase);
  const propsRef = useLatest(props);
  const localeRef = useLatest(locale);
  const { onObscureChange } = props;
  useLayoutEffect(() => {
    onObscureChange?.(phase !== "app");
  }, [onObscureChange, phase]);

  // Native close and quit both arrive here; the parent keeps the window open until closeApp.
  const { onCloseRequest } = props;
  useEffect(() => {
    if (!onCloseRequest) return;
    let off: (() => void) | null = null;
    let gone = false;
    const listener = () => {
      const now = phaseRef.current;
      if (now === "ask" || now === "farewell") return;
      opener.current = document.activeElement;
      setView({ status: "loading" });
      setNote(null);
      setPhase("ask");
    };
    onCloseRequest(listener).then(
      (unlisten) => {
        if (gone) unlisten();
        else off = unlisten;
      },
      () => undefined,
    );
    return () => {
      gone = true;
      off?.();
    };
  }, [onCloseRequest, phaseRef]);

  // While the sheet is open: read the current state, and keep reading while an in-app write runs.
  useEffect(() => {
    if (phase !== "ask") return;
    let live = true;
    let timer = 0;
    let wasWriting = false;
    const read = async () => {
      const load = propsRef.current.loadQuitState;
      let next: QuitView;
      if (!load) {
        const activity = propsRef.current.activity;
        next = { status: "ready", writing: null, activity, nextProject: null };
      } else {
        try {
          const state = await load();
          next = { status: "ready", writing: state.writing, activity: state.activity, nextProject: state.nextProject ?? null };
        } catch {
          next = { status: "ready", writing: null, activity: null, nextProject: null };
        }
      }
      if (!live) return;
      setView(next);
      const writing = next.status === "ready" && next.writing === true;
      if (wasWriting && next.writing === false) setNote(STRINGS[localeRef.current].writeDone);
      wasWriting = writing;
      if (writing) timer = window.setTimeout(read, QUIT_POLL_MS);
    };
    void read();
    return () => {
      live = false;
      window.clearTimeout(timer);
    };
  }, [phase]);

  useEffect(() => {
    if (!toast) return;
    const timer = window.setTimeout(() => setToast(null), 2600);
    return () => window.clearTimeout(timer);
  }, [toast]);

  const cancel = () => {
    setPhase("app");
    setToast(s.cancelled);
    const back = opener.current;
    opener.current = null;
    if (back instanceof HTMLElement && back.isConnected) {
      if (onObscureChange) {
        requestAnimationFrame(() => back.focus({ preventScroll: true }));
      } else {
        back.focus({ preventScroll: true });
      }
    }
  };

  const confirm = () => {
    if (view.status !== "ready" || view.writing === true) return;
    setPhase("farewell");
  };

  const closing = useRef(false);
  const end = () => {
    if (closing.current) return;
    const close = propsRef.current.closeApp;
    if (!close) return;
    closing.current = true;
    close().then(
      () => undefined,
      () => {
        closing.current = false;
        setPhase("app");
        setToast(STRINGS[localeRef.current].closeFailed);
      },
    );
  };

  const farewellText = (() => {
    const a = view.status === "ready" ? view.activity : props.activity;
    const parts: string[] = [];
    if (view.status === "ready" && view.nextProject) parts.push(s.byeNext(view.nextProject));
    if (a && a.active > 0) parts.push(s.byeActive(a.active));
    if (parts.length === 0) parts.push(s.byeGeneric);
    return parts.join(" ");
  })();

  return (
    <div className="lc-root" lang={locale}>
      {phase === "launch" ? <Startup props={props} s={s} reduced={reduced} onDone={() => setPhase((now) => (now === "launch" ? "app" : now))} /> : null}
      {phase === "ask" ? <QuitSheet view={view} s={s} note={note} onCancel={cancel} onConfirm={confirm} /> : null}
      {phase === "farewell" ? <Farewell s={s} version={props.version} text={farewellText} reduced={reduced} onEnd={end} /> : null}
      <div className="lc-toast" role="status" aria-live="polite" data-on={toast ? "" : undefined}>
        {toast ?? ""}
      </div>
    </div>
  );
}
