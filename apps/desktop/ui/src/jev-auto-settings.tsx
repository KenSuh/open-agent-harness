// 한국어: 기기 전체 Jev 자동 사용 설정과 현재 프로젝트의 승인·사용 가능 상태 — 프로젝트를 열거나 바꿀 때는 상태만 읽고, 승인은 사람이 정확한 미리보기를 승인할 때만 저장된다.
import { useEffect, useRef, useState } from "react";
import type { ProjectDto } from "./contract";
import { FeatureArt } from "./brand";
import { useT, type MessageId } from "./i18n";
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
import { projectNameOf } from "./projectSetup";
import { toErrorDto, type Transport } from "./transport/types";

type Device = { phase: "loading" } | { phase: "ready"; on: boolean } | { phase: "error"; text: string };

interface ProjectRead {
  readonly projectId: string;
  readonly status: JevEnvelope<"status"> | null;
  readonly keys: JevDeviceReply | null;
  readonly error: string | null;
}

const SCOPE_LABEL: Record<JevScopeName, MessageId> = {
  impact: "Impact Map ordering",
  skills: "Skill ordering",
  difficulty: "Difficulty advice",
  model: "Model choice",
};

const SCOPE_STATE: Record<"granted" | "consent-stale" | "none", MessageId> = {
  granted: "Approved on this device.",
  "consent-stale": "Approved before, but what is sent changed. Approve again to use it.",
  none: "Not approved on this device.",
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
 * Settings' Jev automation. The device preference only says that features a project has individually approved are
 * used without turning each one on again. It never approves a project, and reading a project's status calls no
 * provider.
 */
export function JevAutoSettings({ transport, project, onOpenSettings }: {
  transport: Transport;
  project: ProjectDto | null;
  onOpenSettings: () => void;
}) {
  const t = useT();
  const [device, setDevice] = useState<Device>({ phase: "loading" });
  const [busy, setBusy] = useState(false);
  const [read, setRead] = useState<ProjectRead | null>(null);
  const [reviewing, setReviewing] = useState<string | null>(null);
  /** Read the project's status again after the person closes a review, so the list shows what was saved. */
  const [reread, setReread] = useState(0);
  const deviceTicket = useRef(0);
  const projectTicket = useRef(0);
  const projectId = project?.id ?? null;

  const deviceCall = async (kind: "auto-status" | "auto-enable" | "auto-disable") => {
    const reply = parseJevDeviceReply(await transport.deviceJevAction({ kind }));
    if (!reply || reply.action !== kind || !reply.ok || typeof reply.auto_enabled !== "boolean") throw new Error("unconfirmed");
    return reply.auto_enabled;
  };

  useEffect(() => {
    const mine = ++deviceTicket.current;
    deviceCall("auto-status").then(
      (on) => { if (mine === deviceTicket.current) setDevice({ phase: "ready", on }); },
      () => { if (mine === deviceTicket.current) setDevice({ phase: "error", text: t("OAH could not read the automatic Jev preference.") }); },
    );
    return () => { deviceTicket.current += 1; };
  }, [transport]);

  // Status only: the open project's approvals and availability. A project change drops an answer still on its way.
  useEffect(() => {
    setReviewing(null);
    if (projectId === null) {
      setRead(null);
      return;
    }
    const mine = ++projectTicket.current;
    setRead(null);
    const status = transport.projectJevAction({ project_id: projectId, input: { kind: "status" } }).then((raw) => {
      const reply = parseJevReply(raw);
      if (!reply || reply.action !== "status" || reply.project_id !== projectId) throw new Error("mismatch");
      return reply as JevEnvelope<"status">;
    });
    const keys = transport.deviceJevAction({ kind: "key-state" }).then(parseJevDeviceReply).catch(() => null);
    Promise.all([status, keys]).then(
      ([value, key]) => {
        if (mine !== projectTicket.current) return;
        setRead({ projectId, status: value, keys: key?.action === "key-state" && key.ok ? key : null, error: null });
      },
      (raw: unknown) => {
        if (mine !== projectTicket.current) return;
        const error = raw instanceof Error ? t("The answer was for another project or action, so it is not used.") : toErrorDto(raw).message;
        setRead({ projectId, status: null, keys: null, error });
      },
    );
    return () => { projectTicket.current += 1; };
  }, [transport, projectId, reread]);

  const toggle = (on: boolean) => {
    if (busy) return;
    setBusy(true);
    const mine = ++deviceTicket.current;
    deviceCall(on ? "auto-enable" : "auto-disable").then(
      (now) => { if (mine === deviceTicket.current) setDevice({ phase: "ready", on: now }); },
      () => { if (mine === deviceTicket.current) setDevice({ phase: "error", text: t("OAH could not confirm the change. Read the preference again.") }); },
    ).finally(() => setBusy(false));
  };

  const current = read && read.projectId === projectId ? read : null;
  const status = current?.status ?? null;
  const recorded = recordedScopes(status?.scopes);
  const active = new Set(status?.active_scopes ?? []);
  const dest = status?.destination;
  const usable = status?.ok === true && dest?.kind === "official";
  const missing = JEV_SCOPES.filter((name) => recorded.get(name) !== "granted");
  const deviceKey = current?.keys?.key_state?.device;
  const on = device.phase === "ready" && device.on;

  return (
    <section className="tool-settings jev-auto-settings" aria-labelledby="jev-auto-title" aria-busy={busy || device.phase === "loading"}>
      <div className="settings-head">
        <FeatureArt feature="jev" size={36} />
        <h2 id="jev-auto-title">{t("Use Jev automatically")}</h2>
      </div>
      <p className="muted" id="jev-auto-help">
        {t("On this device, features a project has approved are used whenever that project is open, without turning each one on again. Opening a project only reads its status: nothing is approved or sent.")}
      </p>
      {device.phase === "error" ? (
        <p className="status-error" role="alert">{device.text}</p>
      ) : (
        <label className="tool-check" htmlFor="jev-auto-toggle">
          <input
            id="jev-auto-toggle"
            type="checkbox"
            checked={on}
            disabled={device.phase !== "ready"}
            aria-disabled={busy || undefined}
            aria-describedby="jev-auto-help"
            onChange={(event) => toggle(event.target.checked)}
          />
          {device.phase === "loading" ? t("Reading the preference…") : t("Use approved Jev features automatically on this device")}
        </label>
      )}
      {project ? (
        <div className="jev-auto-project" data-project={project.id}>
          <h3>
            {t("Current project")} <span translate="no">{projectNameOf(project)}</span>
          </h3>
          {!current ? (
            <p className="muted" role="status">{t("Reading Jev settings for this project…")}</p>
          ) : current.error ? (
            <p className="status-error" role="alert">{current.error}</p>
          ) : status ? (
            <>
              <ul className="jev-auto-scopes">
                {JEV_SCOPES.map((name) => {
                  const state = recorded.get(name) ?? "none";
                  return (
                    <li key={name} data-scope={name} data-state={state} data-active={active.has(name) || undefined}>
                      <span className="status-stamp" data-stamp={state === "granted" ? "passed" : state === "consent-stale" ? "pending" : "unavailable"}>
                        <span aria-hidden="true">{state === "granted" ? "✓ " : state === "consent-stale" ? "! " : "○ "}</span>
                        {t(SCOPE_LABEL[name])}
                      </span>{" "}
                      <span className="muted">{t(SCOPE_STATE[state])}</span>
                      {active.has(name) ? <span className="chip">{t("In use now")}</span> : null}
                    </li>
                  );
                })}
              </ul>
              <p className="muted" data-availability={dest?.kind ?? "none"}>
                {dest?.kind === "custom"
                  ? t("This project names its own destination. A key stored on this device is never sent there, so Jev stays blocked for it here.")
                  : dest?.kind === "refused" || !usable
                    ? t("This project's destination cannot be used, so Jev stays blocked for it here.")
                    : deviceKey && KEY_TEXT[deviceKey]
                      ? t(KEY_TEXT[deviceKey]!)
                      : t("Not read.")}
              </p>
              {usable && missing.length > 0 && reviewing !== project.id ? (
                <button type="button" className="tool-save" data-review-all onClick={() => setReviewing(project.id)}>
                  {missing.length === JEV_SCOPES.length ? t("Review All Four Features") : t("Review the Remaining Features")}
                </button>
              ) : null}
              {reviewing === project.id ? (
                <JevControls transport={transport} projectId={project.id} onOpenSettings={onOpenSettings} reviewAll onClose={() => setReread((n) => n + 1)} />
              ) : null}
            </>
          ) : null}
        </div>
      ) : (
        <p className="muted">{t("Open a project to see which features it has approved.")}</p>
      )}
    </section>
  );
}
