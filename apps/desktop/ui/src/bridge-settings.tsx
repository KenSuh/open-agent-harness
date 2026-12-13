// 한국어: Bridge on Gemini 기기 설정 카드 — 기본값은 꺼짐이며, 스위치로 바로 켜고 끄고 켜면 Chrome 설정 단계를 이어 가며 실패하면 입력을 보존한다. 열린 프로젝트의 워커 접근은 명시적으로 누를 때만 바꾼다.
import { useCallback, useEffect, useId, useMemo, useRef, useState, type FormEvent } from "react";
import type { ErrorDto, ProjectDto } from "./contract";
import {
  isAbsoluteLocalPath,
  parseBridgeSettings,
  parseBridgeSetup,
  parseBridgeWorkerAccess,
  type BridgeSetReq,
  type BridgeSettingsDto,
  type BridgeSetupAction,
  type BridgeSetupPhase,
  type BridgeWorkerAccessAction,
  type BridgeWorkerAccessDto,
} from "./bridgeContract";
import { CoreText, rich, useT, type MessageId } from "./i18n";
import { toErrorDto, type Transport } from "./transport/types";

/** What turning it on means, shown whether it is on or off, so nobody turns it on without reading it. */
const NOTES: readonly MessageId[] = [
  "When it is on, interactive agent sessions can send eligible text to Gemini when it helps, without a separate request each time.",
  "Background workers in approved projects can use the bridge when started through OAH. Gemini receives question text and returns advice.",
  "If the official compatibility adapter or its private Node.js is missing, OAH downloads and verifies them, and only after you turn this on. Reading this page downloads nothing.",
  "Chrome must allow local remote debugging. OAH sets up no tunnel, relay or new browser profile.",
  "Agent sessions that are already open must be restarted or reloaded to pick up a change.",
];

interface Feedback {
  tone: "info" | "success" | "error";
  /** Shown in the language on screen when it is read, so it follows a language change. */
  message: MessageId | "";
  /** Core's refusal, shown as it came ({code, message, hint}). */
  error: ErrorDto | null;
}

const QUIET: Feedback = { tone: "info", message: "", error: null };

const UNREADABLE: ErrorDto = {
  code: "UI_BRIDGE_REPLY_INVALID",
  message: "OAH could not read the Bridge on Gemini setting.",
  hint: null,
};

const SETUP_UNREADABLE: ErrorDto = {
  code: "UI_BRIDGE_SETUP_REPLY_INVALID",
  message: "OAH could not read the Chrome setup state.",
  hint: null,
};

/** While Chrome's remote debugging setting is still off after an explicit step, the status is read this often… */
const WATCH_EVERY_MS = 2000;
/** …for up to one minute. */
const WATCH_READS = 30;

interface SetupView {
  phase: BridgeSetupPhase | null;
  busy: BridgeSetupAction | null;
  error: ErrorDto | null;
  /** The step "Try again" repeats after an error. */
  last: BridgeSetupAction;
  /** The step whose answer gave the phase shown (the watch reads only the status). */
  found: BridgeSetupAction | null;
  /** Reading the status every 2 seconds until the remote debugging setting is on. */
  watching: boolean;
  /** A whole minute passed without the setting turning on. */
  watchEnded: boolean;
}

const SETUP_IDLE: SetupView = { phase: null, busy: null, error: null, last: "status", found: null, watching: false, watchEnded: false };

/** How a step was started: by the user or the save (explicit), as the one automatic check, or only to look. */
type SetupMode = "explicit" | "auto" | "observe";

/**
 * Chrome setup steps for the current setting. A newer step, `cancel` or leaving the screen makes every older answer
 * and timer do nothing. Only an explicit step (or the one automatic check it allows) asks Chrome for the connection;
 * loading the card and the 2-second watch only read the status.
 */
function useBridgeSetup(transport: Transport) {
  const [view, setView] = useState<SetupView>(SETUP_IDLE);
  const control = useMemo(() => {
    let ticket = 0;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let running = false;
    /** One automatic check per explicit step, used when the phase reaches the connection approval. */
    let autoCheck = false;
    const stopTimer = () => {
      if (timer !== undefined) clearTimeout(timer);
      timer = undefined;
    };
    const dispose = () => {
      ticket += 1;
      stopTimer();
      running = false;
      autoCheck = false;
    };
    const ask = async (action: BridgeSetupAction) => parseBridgeSetup(await transport.bridgeSetup({ action }));
    const checkOnce = () => {
      if (!autoCheck) return;
      autoCheck = false;
      void run("check", "auto");
    };
    const watch = (step: number, left: number) => {
      timer = setTimeout(() => {
        timer = undefined;
        void (async () => {
          let phase: BridgeSetupPhase | null = null;
          try {
            phase = (await ask("status"))?.phase ?? null;
          } catch {
            phase = null;
          }
          if (step !== ticket) return;
          // An unreadable answer counts as "not yet": the watch keeps its one-minute limit either way.
          if (phase === null || phase === "needs_chrome_debugging") {
            if (left > 1) return watch(step, left - 1);
            running = false;
            setView((view) => ({ ...view, watching: false, watchEnded: true }));
            return;
          }
          running = false;
          setView((view) => ({ ...view, phase, found: "status", watching: false }));
          if (phase === "chrome_approval_required") checkOnce();
        })();
      }, WATCH_EVERY_MS);
    };
    const run = async (action: BridgeSetupAction, mode: SetupMode) => {
      const step = ++ticket;
      stopTimer();
      running = true;
      // A status read only looks, even when pressed: it never leads to the connection request.
      if (mode === "explicit") autoCheck = action !== "status";
      setView((view) => ({ ...view, busy: action, error: null, last: action, watching: false, watchEnded: false }));
      let phase: BridgeSetupPhase;
      try {
        const reply = await ask(action);
        if (step !== ticket) return;
        if (!reply) throw SETUP_UNREADABLE;
        phase = reply.phase;
      } catch (error) {
        if (step !== ticket) return;
        running = false;
        setView((view) => ({ ...view, busy: null, error: toErrorDto(error) }));
        return;
      }
      const watching = action !== "status" && phase === "needs_chrome_debugging";
      running = watching;
      setView((view) => ({ ...view, phase, found: action, busy: null, watching }));
      if (watching) watch(step, WATCH_READS);
      else if (action === "prepare" && phase === "chrome_approval_required") checkOnce();
    };
    return {
      run,
      /** Stops any step or watch; `clear` also forgets the phase (the setting is off). */
      cancel(clear: boolean) {
        dispose();
        setView(clear ? SETUP_IDLE : (view) => ({ ...view, busy: null, watching: false }));
      },
      /** Whether a step or the watch is in flight. */
      busy: () => running,
      dispose,
    };
  }, [transport]);
  useEffect(() => control.dispose, [control]);
  return [view, control] as const;
}

/** What each phase asks of the user. Chrome's and Google's own windows hold every choice; OAH never sees them. */
const PHASE_TEXT: Record<BridgeSetupPhase, MessageId> = {
  off: "Bridge on Gemini is off, so Chrome is not being set up.",
  chrome_missing: "Chrome is not installed, and OAH could not install it. Install Chrome, then set up again.",
  chrome_update_required: "This Chrome is too old. Update Chrome, then set up again.",
  needs_macos_permission:
    "macOS has not let the app that runs OAH use Google Chrome’s files. In System Settings → Privacy & Security → Files & Folders, find that app and turn on Google Chrome. Use Full Disk Access only if the app is not listed there.",
  needs_chrome_debugging: "In the Chrome page OAH opened, allow remote debugging for this browser. OAH notices when it is on.",
  chrome_debugging_unavailable:
    "OAH found Chrome’s remote debugging address but could not reach or read it. Check that Chrome is still open with remote debugging allowed, then try again.",
  chrome_approval_required: "Chrome needs your permission for the connection. Request access, then choose Allow in Chrome’s own window.",
  gemini_sign_in_required: "Sign in to Google in the Gemini page Chrome opened. OAH never sees your account.",
  gemini_sign_in_unverified: "OAH could not confirm the Gemini sign-in. Check that Gemini is signed in in Chrome, then check again.",
  ready: "Ready. Gemini sign-in was confirmed in this Chrome session.",
};

const BUSY_TEXT: Record<BridgeSetupAction, MessageId> = {
  status: "Checking the Chrome setup…",
  prepare: "Setting up Chrome… Answer any question in Chrome’s or Google’s own window.",
  check: "Checking the Chrome connection and Gemini sign-in. This can take up to a minute; answer Chrome’s and Google’s own windows.",
};

/** Opens the Files & Folders page of macOS Privacy & Security; shown for the person to run, never run by OAH. */
const FILES_AND_FOLDERS_COMMAND = 'open "x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders"';

/** A retry that repeats the step which found the phase, but only a status read when a status read found it. */
const REPEAT: Record<BridgeSetupAction, { action: BridgeSetupAction; label: MessageId }> = {
  status: { action: "status", label: "Check again" },
  prepare: { action: "prepare", label: "Set up Chrome again" },
  check: { action: "check", label: "Try the connection again" },
};

/** The retry for each phase: preparation for Chrome itself, the check for the connection and sign-in. */
function phaseAction(phase: BridgeSetupPhase | null, found: BridgeSetupAction | null): { action: BridgeSetupAction; label: MessageId } | null {
  switch (phase) {
    case null:
    case "off":
      return { action: "prepare", label: "Set up Chrome" };
    case "chrome_missing":
    case "chrome_update_required":
      return { action: "prepare", label: "Set up Chrome again" };
    case "needs_macos_permission":
      // The permission lives in macOS: after granting it, read the status again (or repeat a preparation that found it).
      return REPEAT[found === "prepare" ? "prepare" : "status"];
    case "needs_chrome_debugging":
      return { action: "prepare", label: "Open the Chrome setting again" };
    case "chrome_debugging_unavailable":
      return REPEAT[found ?? "status"];
    case "chrome_approval_required":
      // Chrome's own permission prompt starts with the check, never with a status read.
      return { action: "check", label: "Request Chrome access" };
    case "gemini_sign_in_required":
      return { action: "check", label: "Continue after signing in" };
    case "gemini_sign_in_unverified":
    case "ready":
      return { action: "check", label: "Check sign-in again" };
  }
}

export function BridgeSettings({ transport, project = null }: { transport: Transport; project?: ProjectDto | null }) {
  const t = useT();
  const ids = useId();
  const [saved, setSaved] = useState<BridgeSettingsDto | null>(null);
  const [loadError, setLoadError] = useState<ErrorDto | null>(null);
  const [draftOn, setDraftOn] = useState(false);
  const [draftPath, setDraftPath] = useState("");
  const [busy, setBusy] = useState<"load" | "save" | null>("load");
  const [feedback, setFeedback] = useState<Feedback>(QUIET);
  /** Turning on was refused or mistyped, so the folder field is shown for a correction (and stays during its retry). */
  const [askFolder, setAskFolder] = useState(false);
  /** The advanced choice to point OAH at one's own copy was opened before turning on. */
  const [advanced, setAdvanced] = useState(false);
  /** Turning off was refused after core had already saved OFF: the same OFF save stays available to finish the cleanup. */
  const [offUnfinished, setOffUnfinished] = useState(false);
  const ticket = useRef(0);
  const active = useRef(false);
  const feedbackRef = useRef<HTMLDivElement>(null);
  const shouldFocus = useRef(false);
  /** Whether drafts have been filled from a saved setting at least once. */
  const seeded = useRef(false);
  /** Whether the user holds a local draft (a refused change, a folder being corrected, or an OFF retry) a read must keep. */
  const draftHeld = useRef(false);
  const [setup, setupControl] = useBridgeSetup(transport);

  const read = useCallback(async () => {
    if (active.current) return;
    const step = ++ticket.current;
    active.current = true;
    setBusy("load");
    setLoadError(null);
    try {
      const reply = parseBridgeSettings(await transport.bridgeGet());
      if (ticket.current !== step) return;
      if (!reply) {
        setLoadError(UNREADABLE);
        return;
      }
      setSaved(reply);
      // Without a local draft, the switch and folder follow the device setting (another process may have changed it).
      if (!seeded.current || !draftHeld.current) {
        seeded.current = true;
        setDraftOn(reply.enabled);
        setDraftPath(reply.checkout ?? "");
      }
      // Looking only: the status never starts Chrome or asks for the connection. A running step is left alone.
      if (!reply.enabled) setupControl.cancel(true);
      else if (!setupControl.busy()) void setupControl.run("status", "observe");
    } catch (error) {
      if (ticket.current === step) setLoadError(toErrorDto(error));
    } finally {
      if (ticket.current === step) {
        active.current = false;
        setBusy(null);
      }
    }
  }, [transport, setupControl]);

  useEffect(() => {
    void read();
    return () => {
      // A reply that lands after the card is gone, or after a newer request, changes nothing.
      ticket.current += 1;
      active.current = false;
    };
  }, [read]);

  useEffect(() => {
    if (busy === null && shouldFocus.current) {
      shouldFocus.current = false;
      feedbackRef.current?.focus();
    }
  }, [busy, feedback]);

  const path = draftPath.trim();
  // The switch applies at once, so a difference only remains after a refusal (or while it is being saved).
  const dirty = saved !== null && draftOn !== saved.enabled;
  // The folder field appears only when turning on needs a correction: a refused or mistyped folder.
  const correcting = (askFolder && draftOn && saved !== null && !saved.enabled) || (advanced && saved !== null && !saved.enabled);
  // Only while the device is off and the draft still asks for off; any other state needs no retry.
  const retryOff = offUnfinished && saved !== null && !saved.enabled && !draftOn;
  const savable = dirty || retryOff;
  draftHeld.current = dirty || askFolder || offUnfinished || advanced;

  const refuse = (message: MessageId) => {
    shouldFocus.current = true;
    setFeedback({ tone: "error", message, error: null });
  };

  /**
   * Saves `on`. The switch calls it as soon as it changes (turning it on is the opt-in); the Save button only retries
   * after a refusal. A blank folder sends `checkout: null` so core can find a known compatible copy.
   */
  const apply = async (on: boolean, fromSwitch: boolean) => {
    if (active.current || !saved) return;
    if (on && path && !isAbsoluteLocalPath(path)) {
      setAskFolder(true);
      return refuse("Enter the full path of a folder on this device, such as /opt/bridge-on-gemini or C:\\bridge-on-gemini.");
    }
    const req: BridgeSetReq = on ? { enabled: true, checkout: path || null } : { enabled: false, checkout: null };
    const before = saved;
    // Whatever setup was doing belongs to the old setting: its answers and timers must change nothing now.
    setupControl.cancel(false);
    const step = ++ticket.current;
    active.current = true;
    setBusy("save");
    setFeedback(QUIET);
    try {
      const reply = parseBridgeSettings(await transport.bridgeSet(req));
      if (ticket.current !== step) return;
      if (!reply) {
        if (req.enabled) setAskFolder(true);
        shouldFocus.current = true;
        setFeedback({ tone: "error", message: "OAH could not confirm the result. Refresh the status before trying again.", error: null });
        return;
      }
      // The status shows what core saved, never what was asked for.
      setSaved(reply);
      setOffUnfinished(false);
      if (!reply.enabled) setupControl.cancel(true);
      else if (req.enabled && !before.enabled) void setupControl.run("prepare", "explicit");
      else void setupControl.run("status", "observe");
      setAskFolder(req.enabled && !reply.enabled);
      if (reply.enabled !== req.enabled) {
        shouldFocus.current = true;
        setFeedback({ tone: "error", message: "The saved setting differs from the one you chose. Your entries are kept.", error: null });
        return;
      }
      if (reply.enabled) setDraftPath(reply.checkout ?? "");
      // A switch keeps the focus where the user is; a Save press moves it to the result.
      shouldFocus.current = !fromSwitch;
      setFeedback({
        tone: "success",
        message: reply.enabled
          ? "Bridge on Gemini is on for this device. Restart or reload agent sessions that are already open."
          : "Bridge on Gemini is off for this device. Restart or reload agent sessions that are already open.",
        error: null,
      });
    } catch (error) {
      if (ticket.current !== step) return;
      const refusal = toErrorDto(error);
      // Core can refuse after part of the change is saved (turning off revokes the setting before it removes agent
      // registrations), so read the device setting again instead of assuming nothing changed. Drafts stay as typed.
      const current = await transport.bridgeGet().then(parseBridgeSettings, () => null);
      if (ticket.current !== step) return;
      if (current) setSaved(current);
      if (current?.enabled) void setupControl.run("status", "observe");
      else if (current) setupControl.cancel(true);
      setOffUnfinished(!req.enabled && current !== null && !current.enabled);
      if (req.enabled) setAskFolder(true);
      shouldFocus.current = true;
      setFeedback({
        tone: "error",
        message: current
          ? "Could not finish updating Bridge on Gemini. The status above shows the device setting now. Your entries are kept."
          : "Could not finish updating Bridge on Gemini, and OAH could not read the setting again. Refresh the status. Your entries are kept.",
        error: refusal,
      });
    } finally {
      if (ticket.current === step) {
        active.current = false;
        setBusy(null);
      }
    }
  };

  const submit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (savable) void apply(draftOn, false);
  };

  const toggle = (on: boolean) => {
    setDraftOn(on);
    setFeedback(QUIET);
    if (!on) {
      setAskFolder(false);
      setAdvanced(false);
    }
    // Back to what the device already has (after a refused change): nothing to save.
    if (saved && on !== saved.enabled) void apply(on, true);
  };

  const setupStep = setup.error ? { action: setup.last, label: "Try this step again" as MessageId } : phaseAction(setup.phase, setup.found);

  const titleId = `${ids}-title`;
  const switchId = `${ids}-switch`;
  const pathId = `${ids}-checkout`;
  const pathHelpId = `${ids}-checkout-help`;
  const notesId = `${ids}-notes`;
  const setupTitleId = `${ids}-setup-title`;
  const locked = busy !== null || saved === null;

  return (
    <section className="tool-settings bridge-settings" aria-labelledby={titleId} aria-busy={busy !== null}>
      <div>
        <h2 id={titleId}>{t("Bridge on Gemini")}</h2>
        <p className="muted">{t("One setting for this whole device, shared with the OAH command line. It is off until you turn it on.")}</p>
      </div>
      <p className="bridge-state" data-bridge-state={saved ? (saved.enabled ? "on" : "off") : "unknown"}>
        <strong>
          {saved
            ? t(saved.enabled ? "On for this device" : "Off for this device")
            : busy === "load" ? t("Reading the device setting…") : t("Setting status unavailable")}
        </strong>
        {saved?.enabled ? (
          saved.checkout ? (
            <> <span className="muted">{t("Checkout folder:")} <code translate="no">{saved.checkout}</code></span></>
          ) : (
            <> <span className="muted">{t("Uses a compatible copy OAH finds on this device.")}</span></>
          )
        ) : null}
      </p>
      {loadError ? (
        <div className="error-box" role="alert">
          <strong translate="no">{loadError.code}</strong> <CoreText text={loadError.message} />
          {loadError.hint ? <span className="muted"> <CoreText text={loadError.hint} /></span> : null}
          <div className="tool-actions">
            <button type="button" disabled={busy !== null} onClick={() => void read()}>{t("Retry")}</button>
          </div>
        </div>
      ) : null}
      <ul className="bridge-notes" id={notesId}>
        {NOTES.map((note) => <li key={note}>{t(note)}</li>)}
      </ul>
      <form className="tool-field bridge-form" onSubmit={(event) => void submit(event)} noValidate>
        <label className="bridge-switch" htmlFor={switchId}>
          <input id={switchId} type="checkbox" role="switch" checked={draftOn} disabled={locked}
            aria-describedby={notesId} onChange={(event) => toggle(event.currentTarget.checked)} />
          <span>{t("Use Bridge on Gemini on this device")}</span>
        </label>
        {saved !== null && !saved.enabled && !draftOn ? (
          <div className="bridge-connect">
            <button type="button" className="btn btn-primary" data-bridge-connect disabled={locked} onClick={() => toggle(true)}>
              {t("Connect Bridge on Gemini")}
            </button>
            <p className="muted">{t("OAH then prepares Chrome. You sign in to Google and choose Allow in Chrome yourself; OAH never sees either.")}</p>
            {!advanced ? (
              <button type="button" className="more" data-bridge-advanced disabled={locked} onClick={() => setAdvanced(true)}>
                {t("Use my own Bridge on Gemini copy instead")}
              </button>
            ) : null}
          </div>
        ) : null}
        {correcting ? (
          <div className="bridge-checkout">
            {advanced ? <p className="muted">{t("Advanced. Use this only to point OAH at your own copy or to recover from a download error.")}</p> : null}
            <label htmlFor={pathId}>{t("Bridge on Gemini checkout folder")}</label>
            <input id={pathId} type="text" value={draftPath} disabled={locked} required
              autoComplete="off" spellCheck={false} autoCapitalize="none" translate="no"
              placeholder={t("Full folder path, such as /opt/bridge-on-gemini")}
              aria-describedby={pathHelpId} onChange={(event) => setDraftPath(event.currentTarget.value)} />
            <p className="muted" id={pathHelpId}>
              {t("Your own copy of a compatible Bridge on Gemini, on this device. OAH points agents to it and copies nothing from it.")}{" "}
              {t("Leave it blank to let OAH download and verify the official adapter itself.")}
            </p>
          </div>
        ) : null}
        {retryOff && !dirty ? (
          <p className="bridge-unsaved" data-retry-off="true">
            {t("Turning off did not finish. After fixing the problem below, save again to remove the remaining agent registrations.")}
          </p>
        ) : null}
        {dirty && busy !== "save" ? (
          <p className="bridge-unsaved" data-unsaved="true">
            {t(saved?.enabled ? "Not saved yet. The device setting stays on until you save." : "Not saved yet. The device setting stays off until you save.")}
          </p>
        ) : null}
        <div className="tool-actions">
          {savable || busy === "save" ? (
            <button type="submit" className="tool-save" disabled={locked || !savable}>
              {busy === "save" ? t("Saving…") : t("Save Bridge setting")}
            </button>
          ) : null}
          <button type="button" disabled={busy !== null} onClick={() => void read()}>{t("Refresh status")}</button>
        </div>
      </form>
      {saved?.enabled ? (
        <div className="bridge-setup" aria-labelledby={setupTitleId} data-setup-phase={setup.phase ?? "unknown"}
          data-setup-busy={setup.busy ?? ""} data-setup-watching={setup.watching ? "true" : undefined}>
          <h3 id={setupTitleId}>{t("Chrome setup")}</h3>
          <p role="status" className="bridge-setup-state">
            {setup.busy
              ? t(BUSY_TEXT[setup.busy])
              : setup.phase
                ? t(PHASE_TEXT[setup.phase])
                : t("Chrome setup has not been checked yet.")}
            {!setup.busy && setup.watching ? <> {t("Checking every 2 seconds for up to a minute.")}</> : null}
            {!setup.busy && setup.watchEnded ? <> {t("OAH stopped checking after a minute. Open the setting again when you are ready.")}</> : null}
          </p>
          {!setup.busy && setup.phase === "needs_macos_permission" ? (
            <div className="bridge-command" data-setup-help="macos-permission">
              <p className="muted">{t("To open that page, run this command in Terminal:")}</p>
              <code translate="no">{FILES_AND_FOLDERS_COMMAND}</code>
              <p className="muted">{t("OAH does not change this macOS setting. Turn it on yourself, then use the button below.")}</p>
            </div>
          ) : null}
          {!setup.busy && (setup.phase === "chrome_debugging_unavailable" || setup.phase === "chrome_approval_required") ? (
            <p className="muted" data-setup-help="devtools">
              {t("Allowing another DevTools client in Chrome does not allow this OAH connection.")}
              {setup.phase === "chrome_debugging_unavailable"
                ? <> {t("This step needs no browser extension, Node.js or separate DevTools server.")}</>
                : null}
            </p>
          ) : null}
          {setup.error ? (
            <div className="error-box" role="alert">
              <strong translate="no">{setup.error.code}</strong> <CoreText text={setup.error.message} />
              {setup.error.hint ? <span className="muted"> <CoreText text={setup.error.hint} /></span> : null}
            </div>
          ) : null}
          {setupStep ? (
            <div className="tool-actions">
              <button type="button" data-setup-action={setupStep.action} disabled={setup.busy !== null || busy !== null}
                onClick={() => void setupControl.run(setupStep.action, "explicit")}>{t(setupStep.label)}</button>
            </div>
          ) : null}
        </div>
      ) : null}
      <BridgeWorkerAccess transport={transport} projectId={project?.id ?? null} />
      <div ref={feedbackRef} tabIndex={-1} role="status" className="tool-settings-feedback bridge-feedback" data-tone={feedback.tone}>
        {feedback.message ? <span>{t(feedback.message)}</span> : null}
        {feedback.error ? (
          <span className="bridge-refusal">
            <strong translate="no">{feedback.error.code}</strong> <CoreText text={feedback.error.message} />
            {feedback.error.hint ? <span className="muted"> <CoreText text={feedback.error.hint} /></span> : null}
          </span>
        ) : null}
      </div>
    </section>
  );
}

const ACCESS_UNREADABLE: ErrorDto = {
  code: "UI_BRIDGE_WORKER_ACCESS_REPLY_INVALID",
  message: "OAH could not read this project's Bridge access.",
  hint: null,
};

interface AccessView {
  /** The opaque project ID the request named; a view for another project is never shown. */
  readonly projectId: string;
  readonly status: BridgeWorkerAccessDto | null;
  readonly busy: BridgeWorkerAccessAction | null;
  readonly error: ErrorDto | null;
  /** An allow or revoke answered with the other state. */
  readonly differs: boolean;
}

/**
 * Whether agents OAH launches in the open project may use the bridge. Opening the card or another project only reads
 * the status; access changes only when the person presses Allow or Revoke. An answer for an earlier project, or one
 * that lands after a newer request, changes nothing.
 */
function BridgeWorkerAccess({ transport, projectId }: { transport: Transport; projectId: string | null }) {
  const t = useT();
  const ids = useId();
  const [view, setView] = useState<AccessView | null>(null);
  const ticket = useRef(0);

  const ask = useCallback(async (id: string, action: BridgeWorkerAccessAction) => {
    const step = ++ticket.current;
    setView((view) => ({ projectId: id, status: view?.projectId === id ? view.status : null, busy: action, error: null, differs: false }));
    try {
      const reply = parseBridgeWorkerAccess(await transport.bridgeWorkerAccess({ project_id: id, action }));
      if (step !== ticket.current) return;
      if (!reply) throw ACCESS_UNREADABLE;
      setView({ projectId: id, status: reply, busy: null, error: null, differs: action !== "status" && reply.allowed !== (action === "allow") });
    } catch (error) {
      if (step !== ticket.current) return;
      setView((view) => ({ projectId: id, status: view?.projectId === id ? view.status : null, busy: null, error: toErrorDto(error), differs: false }));
    }
  }, [transport]);

  useEffect(() => {
    if (projectId === null) {
      ticket.current += 1;
      setView(null);
      return;
    }
    // Looking only: the status read never allows or revokes anything.
    void ask(projectId, "status");
    return () => {
      ticket.current += 1;
    };
  }, [ask, projectId]);

  const titleId = `${ids}-worker-title`;
  const current = view !== null && view.projectId === projectId ? view : null;
  const status = current?.status ?? null;
  const busy = current?.busy ?? null;

  return (
    <div className="bridge-worker-access" role="group" aria-labelledby={titleId} aria-busy={busy !== null}
      data-worker-access={projectId === null ? "no-project" : status ? (status.allowed ? "allowed" : "not-allowed") : "unknown"}>
      <h3 id={titleId}>{t("Agents OAH launches in this project")}</h3>
      {projectId === null ? (
        <p className="muted">{t("Open a project to choose whether agents OAH launches in it may use Bridge on Gemini.")}</p>
      ) : (
        <>
          <p className="muted">
            {t("This grant lets agents that OAH launches in this project use Bridge on Gemini. It is separate from the device setting above. No project has it until you allow it, here or with the OAH command line.")}
          </p>
          <p className="muted">
            {rich(t("After setting up Chrome, you can also run {command} from the project folder."), {
              command: <code translate="no">oah bridge run agy</code>,
            })}
          </p>
          <p role="status" className="bridge-worker-state">
            {busy === "status" && !status
              ? t("Reading this project’s access…")
              : busy === "allow"
                ? t("Allowing agents in this project…")
                : busy === "revoke"
                  ? t("Revoking access for agents in this project…")
                  : status
                    ? t(status.allowed
                      ? "Allowed: this project has the grant. Agents use Bridge on Gemini only while it is on for this device and the session was launched by OAH."
                      : "Not allowed: agents OAH launches in this project cannot use Bridge on Gemini.")
                    : current?.error ? t("This project’s access is unknown.") : null}
          </p>
          {status ? (
            <p className="muted bridge-worker-root">
              {t("Project folder:")} <code translate="no">{status.root}</code>
              {status.launcher ? <> {t("Launcher:")} <code translate="no">{status.launcher}</code></> : null}
            </p>
          ) : null}
          {current?.differs ? (
            <p className="bridge-worker-differs" role="alert">{t("The saved access differs from the one you chose. The status above shows what is saved.")}</p>
          ) : null}
          {current?.error ? (
            <div className="error-box" role="alert">
              <strong translate="no">{current.error.code}</strong> <CoreText text={current.error.message} />
              {current.error.hint ? <span className="muted"> <CoreText text={current.error.hint} /></span> : null}
            </div>
          ) : null}
          <div className="tool-actions">
            {status ? (
              status.allowed ? (
                <button type="button" data-worker-access-action="revoke" disabled={busy !== null}
                  onClick={() => void ask(projectId, "revoke")}>{t("Revoke for this project")}</button>
              ) : (
                <button type="button" data-worker-access-action="allow" disabled={busy !== null}
                  onClick={() => void ask(projectId, "allow")}>{t("Allow for this project")}</button>
              )
            ) : null}
            {current?.error ? (
              <button type="button" data-worker-access-action="status" disabled={busy !== null}
                onClick={() => void ask(projectId, "status")}>{t("Check this project again")}</button>
            ) : null}
          </div>
        </>
      )}
    </div>
  );
}
