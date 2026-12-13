// 한국어: 기기 전체 Jev 자동 사용 설정 — 켜면 각 프로젝트가 이 기기에서 승인한 기능을 다시 켜지 않고 쓴다. 프로젝트별 승인은 프로젝트 설정 화면에서만 다룬다.
import { useEffect, useRef, useState } from "react";
import type { ProjectDto } from "./contract";
import { useT } from "./i18n";
import { Icon } from "./icons";
import { parseJevDeviceReply } from "./jevContract";
import { projectNameOf } from "./projectSetup";
import type { Transport } from "./transport/types";

type Device = { phase: "loading" } | { phase: "ready"; on: boolean } | { phase: "error"; text: string };

/**
 * Settings' Jev automation. The device preference only says that features a project has individually approved are
 * used without turning each one on again. It never approves a project; each project's approvals are on its own
 * Project Settings page, which the link opens while a project is open.
 */
export function JevAutoSettings({ transport, project, onOpenProject }: {
  transport: Transport;
  project: ProjectDto | null;
  onOpenProject: () => void;
}) {
  const t = useT();
  const [device, setDevice] = useState<Device>({ phase: "loading" });
  const [busy, setBusy] = useState(false);
  const deviceTicket = useRef(0);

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

  const toggle = (on: boolean) => {
    if (busy) return;
    setBusy(true);
    const mine = ++deviceTicket.current;
    deviceCall(on ? "auto-enable" : "auto-disable").then(
      (now) => { if (mine === deviceTicket.current) setDevice({ phase: "ready", on: now }); },
      () => { if (mine === deviceTicket.current) setDevice({ phase: "error", text: t("OAH could not confirm the change. Read the preference again.") }); },
    ).finally(() => setBusy(false));
  };

  const on = device.phase === "ready" && device.on;

  return (
    <section className="tool-settings jev-auto-settings" aria-labelledby="jev-auto-title" aria-busy={busy || device.phase === "loading"}>
      <h2 id="jev-auto-title">{t("Use Jev automatically")}</h2>
      <div className="settings-row" data-row="jev-auto">
        <div className="settings-row-text">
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
          <p className="settings-row-detail" id="jev-auto-help">
            {t("When on, the features each project approved on this device are used while that project is open, with this device's key. Turning it on approves no feature.")}
          </p>
        </div>
      </div>
      {project ? (
        <div className="settings-row" data-row="jev-project" data-project={project.id}>
          <div className="settings-row-text">
            <span className="settings-row-label">
              {t("Current project")} <span translate="no">{projectNameOf(project)}</span>
            </span>
            <p className="settings-row-detail">{t("This project's features are approved on its Project Settings page.")}</p>
          </div>
          <div className="settings-row-action">
            <button type="button" className="more" data-open-project="jev" onClick={onOpenProject}>
              {t("Open Project Settings")}
              <Icon name="right" size={14} />
            </button>
          </div>
        </div>
      ) : (
        <p className="muted">{t("Open a project to see which features it has approved.")}</p>
      )}
    </section>
  );
}
