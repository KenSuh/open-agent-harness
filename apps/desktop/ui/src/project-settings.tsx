// 한국어: 프로젝트 설정 화면의 Jev 승인 요약과 Gemini 워커 접근 — 화면을 열 때는 상태만 읽고, 승인·허용·거두기는 사람이 버튼을 누를 때만 기존 요청으로 보낸다.
import { useCallback, useEffect, useId, useRef, useState, type ReactNode } from "react";
import type { ErrorDto } from "./contract";
import { parseBridgeWorkerAccess, type BridgeWorkerAccessAction, type BridgeWorkerAccessDto } from "./bridgeContract";
import { CoreText, rich, useT, type MessageId } from "./i18n";
import { Icon, type IconName } from "./icons";
import { JevControls } from "./jev-controls";
import {
  JEV_SCOPES,
  parseJevDeviceReply,
  parseJevReply,
  recordedScopes,
  type JevDeviceReply,
  type JevEnvelope,
  type JevScopeName,
} from "./jevContract";
import { toErrorDto, type Transport } from "./transport/types";

type Tone = "ok" | "warn" | "idle";

const TONE_ICON: Record<Tone, IconName> = { ok: "check", warn: "alert", idle: "minus" };

/** A state in a word, with a shape of its own beside the colour, as on the Wiki and Impact Map pages. */
function StateChip({ tone, children }: { tone: Tone; children: ReactNode }) {
  return (
    <span className="status-chip" data-tone={tone}>
      <Icon name={TONE_ICON[tone]} size={14} />
      {children}
    </span>
  );
}

const SCOPE_LABEL: Record<JevScopeName, MessageId> = {
  impact: "Impact Map ordering",
  skills: "Skill ordering",
  difficulty: "Difficulty advice",
  model: "Model choice",
};

const KEY_TEXT: Record<string, MessageId> = {
  present: "A key is stored on this device.",
  missing: "No key is stored on this device.",
  locked: "The device key store is locked.",
  denied: "The device key store refused access.",
  unsupported: "This device has no key store OAH can use.",
  error: "The device key store failed.",
};

/**
 * Why core refuses this project's Jev status, by its status word. The word is the cause: only "destination" blames the
 * destination, and a word without text here is named as it came.
 */
const REFUSAL_TEXT = {
  "config-invalid": "This project's settings file could not be read, so Jev stays blocked for it here.",
  destination: "This project's destination cannot be used, so Jev stays blocked for it here.",
} as const satisfies Record<string, MessageId>;

interface ApprovalRead {
  readonly projectId: string;
  readonly status: JevEnvelope<"status"> | null;
  readonly keys: JevDeviceReply | null;
  readonly error: string | null;
}

/**
 * This device's approvals for the open project's Jev features, in one row: how many are approved, which are in use,
 * and the next step. Showing the row or another project, or the page's Check Again, only reads the status. Review,
 * approval and revocation stay in the Jev controls, which open from the row's one button; while they are open they
 * show the state themselves, and closing them reads the saved state again.
 */
export function ProjectJevApprovals({ transport, projectId, configured, refresh = 0, onOpenSettings }: {
  transport: Transport;
  projectId: string;
  /** Whether this project's settings turn Jev on: approved features are used only then. */
  configured: boolean;
  /** Counts the page's Check Again presses: each reads the approvals again. */
  refresh?: number;
  onOpenSettings: () => void;
}) {
  const t = useT();
  const [read, setRead] = useState<ApprovalRead | null>(null);
  const [reread, setReread] = useState(0);
  const [controlsOpen, setControlsOpen] = useState(false);
  const ticket = useRef(0);
  // Check Again reads the approvals again. Open Jev controls show the state themselves and closing them reads it again,
  // so a check meanwhile leaves them as they are.
  const [refreshSeen, setRefreshSeen] = useState(refresh);
  if (refreshSeen !== refresh) {
    setRefreshSeen(refresh);
    if (!controlsOpen) setReread((count) => count + 1);
  }

  // Status only. An answer for another project or action, or one that lands after a newer read, is not used.
  useEffect(() => {
    const mine = ++ticket.current;
    setRead(null);
    const status = transport.projectJevAction({ project_id: projectId, input: { kind: "status" } }).then((raw) => {
      const reply = parseJevReply(raw);
      if (!reply || reply.action !== "status" || reply.project_id !== projectId) throw new Error("mismatch");
      return reply as JevEnvelope<"status">;
    });
    const keys = transport.deviceJevAction({ kind: "key-state" }).then(parseJevDeviceReply).catch(() => null);
    Promise.all([status, keys]).then(
      ([value, key]) => {
        if (mine !== ticket.current) return;
        setRead({ projectId, status: value, keys: key?.action === "key-state" && key.ok ? key : null, error: null });
      },
      (raw: unknown) => {
        if (mine !== ticket.current) return;
        const error = raw instanceof Error ? t("The answer was for another project or action, so it is not used.") : toErrorDto(raw).message;
        setRead({ projectId, status: null, keys: null, error });
      },
    );
    return () => { ticket.current += 1; };
  }, [transport, projectId, reread]);

  const onOpenChange = useCallback((open: boolean) => {
    setControlsOpen(open);
    if (!open) setReread((count) => count + 1);
  }, []);

  const current = read && read.projectId === projectId ? read : null;
  const status = current?.status ?? null;
  const recorded = recordedScopes(status?.scopes);
  const active = JEV_SCOPES.filter((name) => (status?.active_scopes ?? []).includes(name));
  const approved = JEV_SCOPES.filter((name) => recorded.get(name) === "granted");
  const stale = JEV_SCOPES.filter((name) => recorded.get(name) === "consent-stale");
  const dest = status?.destination;
  const usable = status?.ok === true && dest?.kind === "official";
  // The saved approval record has to be trusted before any count of it means anything.
  const trusted = status?.consent !== "device-state";
  const restale = stale.length > 0 || status?.consent === "consent-stale";
  const deviceKey = current?.keys?.key_state?.device;
  const keyReady = deviceKey === "present";
  const names = (list: readonly JevScopeName[]) => list.map((name) => t(SCOPE_LABEL[name])).join(", ");

  let chip: { tone: Tone; text: string } | null = null;
  let detail: ReactNode = null;
  let keyLink = false;
  if (!current) {
    detail = t("Reading Jev settings for this project…");
  } else if (current.error) {
    detail = current.error;
  } else if (status) {
    if (dest?.kind === "custom") {
      chip = { tone: "warn", text: t("Unavailable") };
      detail = t("This project names its own destination. A key stored on this device is never sent there, so Jev stays blocked for it here.");
    } else if (!usable) {
      chip = { tone: "warn", text: t("Unavailable") };
      // Only these two words are looked up; any other word, inherited property names included, is shown as it came.
      const refusal = status.status === "config-invalid" || status.status === "destination" ? REFUSAL_TEXT[status.status] : null;
      detail = refusal ? t(refusal) : t("Jev stays blocked for this project here ({status}).", { status: status.status });
    } else if (!trusted) {
      chip = { tone: "warn", text: t("Needs attention") };
      detail = t("The saved approval on this device cannot be trusted, so nothing is sent. Check the device's OAH state folder.");
    } else {
      chip = restale
        ? { tone: "warn", text: t("Needs attention") }
        : { tone: approved.length > 0 ? "ok" : "idle", text: t("{count} of 4 approved", { count: approved.length }) };
      const parts: string[] = [];
      if (stale.length > 0) parts.push(t("{features} changed since approval. Review and approve again to use them.", { features: names(stale) }));
      else if (restale) parts.push(t("What Jev would send changed since you approved it. Review and approve again."));
      if (approved.length > 0) parts.push(t("Approved: {features}.", { features: names(approved) }));
      else if (!restale) parts.push(t("No feature is approved on this device yet. Review what this project sends, then approve it."));
      if (active.length > 0) parts.push(t("In use now: {features}.", { features: names(active) }));
      else if (approved.length > 0 && !configured) parts.push(t("Jev is off in this project's settings, so approved features wait until it is on."));
      if (!keyReady) {
        // Only a key state that was read says whether a key is stored. A failed, malformed or refused read is unknown.
        parts.push(deviceKey && KEY_TEXT[deviceKey] ? t(KEY_TEXT[deviceKey]!) : t("This device's key state is unknown."));
        keyLink = true;
      }
      detail = parts.join(" ");
    }
  }

  return (
    <div className="settings-row jev-approvals" data-row="approvals" data-project={projectId}
      data-approvals={!current ? "loading" : current.error ? "error" : usable && trusted ? `${approved.length}` : "blocked"}>
      <div className="settings-row-text">
        <span className="settings-row-label">
          {t("Approvals on this device")}
          {chip && !controlsOpen ? <> <StateChip tone={chip.tone}>{chip.text}</StateChip></> : null}
        </span>
        {controlsOpen ? null : (
          <p className="settings-row-detail" role={current?.error ? "alert" : "status"}>{detail}</p>
        )}
        {!controlsOpen && current?.error ? (
          <button type="button" className="more" onClick={() => setReread((count) => count + 1)}>{t("Read Jev Settings Again")}</button>
        ) : null}
        {!controlsOpen && keyLink ? (
          <button type="button" className="more" data-open-device="jev" onClick={onOpenSettings}>
            {t("Manage Jev API key in Settings")}
            <Icon name="right" size={14} />
          </button>
        ) : null}
      </div>
      <JevControls transport={transport} projectId={projectId} onOpenSettings={onOpenSettings} onOpenChange={onOpenChange} />
    </div>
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
 * Whether agents OAH launches in the open project may use Bridge on Gemini. Showing it or another project, or the
 * page's Check Again, only reads the status; access changes only when the person presses Allow or Revoke. An answer
 * for an earlier project, or one that lands after a newer request, changes nothing. The device's own connection is a
 * link to its settings.
 */
export function BridgeWorkerAccess({ transport, projectId, refresh = 0, onOpenDevice }: {
  transport: Transport;
  projectId: string;
  /** Counts the page's Check Again presses: each reads the access again. */
  refresh?: number;
  onOpenDevice: () => void;
}) {
  const t = useT();
  const ids = useId();
  const [view, setView] = useState<AccessView | null>(null);
  const [reread, setReread] = useState(0);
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
    // Looking only: the status read never allows or revokes anything.
    void ask(projectId, "status");
    return () => {
      ticket.current += 1;
    };
  }, [ask, projectId, reread]);

  const titleId = `${ids}-worker-title`;
  const consentId = `${ids}-worker-consent`;
  const current = view !== null && view.projectId === projectId ? view : null;
  const status = current?.status ?? null;
  const busy = current?.busy ?? null;
  // Check Again reads the access again, so a grant changed with the OAH command line shows here. An allow or revoke
  // still on its way keeps its guard and its own answer.
  const [refreshSeen, setRefreshSeen] = useState(refresh);
  if (refreshSeen !== refresh) {
    setRefreshSeen(refresh);
    if (busy !== "allow" && busy !== "revoke") setReread((count) => count + 1);
  }

  return (
    <section className="bridge-worker-access" aria-labelledby={titleId} aria-busy={busy !== null}
      data-worker-access={status ? (status.allowed ? "allowed" : "not-allowed") : "unknown"}>
      <h3 id={titleId}>{t("Gemini worker access")}</h3>
      <div className="settings-row" data-row="access">
        <div className="settings-row-text">
          <span className="settings-row-label">{t("Agents OAH launches in this project")}</span>
          <p role="status" className="bridge-worker-state">
            {busy === "status" && !status
              ? t("Reading this project’s access…")
              : busy === "allow"
                ? t("Allowing agents in this project…")
                : busy === "revoke"
                  ? t("Revoking access for agents in this project…")
                  : status
                    ? <StateChip tone={status.allowed ? "ok" : "idle"}>{t(status.allowed ? "Allowed" : "Not allowed")}</StateChip>
                    : current?.error ? t("This project’s access is unknown.") : null}
          </p>
          <p className="settings-row-detail" id={consentId}>
            {t("When allowed, agents OAH launches in this project may send question text to Gemini while Bridge on Gemini is on for this device.")}
          </p>
        </div>
        <div className="settings-row-action">
          {status ? (
            status.allowed ? (
              <button type="button" data-worker-access-action="revoke" disabled={busy !== null}
                onClick={() => void ask(projectId, "revoke")}>{t("Revoke for this project")}</button>
            ) : (
              <button type="button" data-worker-access-action="allow" disabled={busy !== null} aria-describedby={consentId}
                onClick={() => void ask(projectId, "allow")}>{t("Allow for this project")}</button>
            )
          ) : null}
          {current?.error ? (
            <button type="button" data-worker-access-action="status" disabled={busy !== null}
              onClick={() => void ask(projectId, "status")}>{t("Check this project again")}</button>
          ) : null}
        </div>
      </div>
      {current?.differs ? (
        <p className="bridge-worker-differs" role="alert">{t("The saved access differs from the one you chose. The status above shows what is saved.")}</p>
      ) : null}
      {current?.error ? (
        <div className="error-box" role="alert">
          <strong translate="no">{current.error.code}</strong> <CoreText text={current.error.message} />
          {current.error.hint ? <span className="muted"> <CoreText text={current.error.hint} /></span> : null}
        </div>
      ) : null}
      <details className="tool-more" data-more="worker-access">
        <summary>{t("Details")}</summary>
        <p className="muted">
          {t("This grant is separate from this device's Gemini connection. No project has it until you allow it, here or with the OAH command line.")}
        </p>
        <p className="muted">
          {rich(t("After setting up Chrome, you can also run {command} from the project folder."), {
            command: <code translate="no">oah bridge run agy</code>,
          })}
        </p>
        {status ? (
          <p className="muted bridge-worker-root">
            {t("Project folder:")} <code translate="no">{status.root}</code>
            {status.launcher ? <> {t("Launcher:")} <code translate="no">{status.launcher}</code></> : null}
          </p>
        ) : null}
      </details>
      <button type="button" className="more" data-open-device="gemini" onClick={onOpenDevice}>
        {t("Gemini connection on this device")}
        <Icon name="right" size={14} />
      </button>
    </section>
  );
}
