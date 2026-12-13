// 한국어: 앱 업데이트 확인·설치 — 시작 때와 정해진 간격으로 한 곳에서만 확인하고, 설치 버튼은 설정의 일반 탭에만 있으며 왼쪽 아래는 그 버튼으로 가는 알림만 보여 준다.
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { useT } from "./i18n";
import { Icon } from "./icons";
import { toErrorDto, type Transport } from "./transport/types";

type State =
  | { readonly phase: "idle" | "checking" | "current" }
  | { readonly phase: "available" | "installing"; readonly version: string }
  | { readonly phase: "error"; readonly message: string };

const CHECK_INTERVAL_MS = 6 * 60 * 60 * 1000;

/** The window's one update check: the startup and periodic checks, a manual check and the install. */
export interface AppUpdateState {
  readonly state: State;
  check(manual: boolean): Promise<void>;
  install(version: string): Promise<void>;
}

export function useAppUpdates(transport: Transport): AppUpdateState {
  const [state, setState] = useState<State>({ phase: "idle" });
  const busy = useRef(false);
  const offered = useRef(false);

  const check = useCallback(async (manual: boolean) => {
    if (busy.current || (!manual && offered.current)) return;
    busy.current = true;
    if (manual) setState({ phase: "checking" });
    try {
      const update = await transport.checkAppUpdate();
      offered.current = update !== null;
      setState(update ? { phase: "available", version: update.version } : { phase: manual ? "current" : "idle" });
    } catch (error) {
      if (manual) setState({ phase: "error", message: toErrorDto(error).message });
    } finally {
      busy.current = false;
    }
  }, [transport]);

  useEffect(() => {
    const startup = window.setTimeout(() => void check(false), 0);
    const refresh = window.setInterval(() => void check(false), CHECK_INTERVAL_MS);
    return () => {
      window.clearTimeout(startup);
      window.clearInterval(refresh);
    };
  }, [check]);

  const install = useCallback(async (version: string) => {
    if (busy.current) return;
    busy.current = true;
    setState({ phase: "installing", version });
    try {
      await transport.installAppUpdate(version);
    } catch (error) {
      offered.current = false;
      const { message, hint } = toErrorDto(error);
      setState({ phase: "error", message: hint ? `${message} ${hint}` : message });
      busy.current = false;
    }
  }, [transport]);

  return { state, check, install };
}

/** The update controls of a window that has no shared check (tests and stand-alone views). */
export function AppUpdates({ transport }: { transport: Transport }) {
  return <AppUpdatesView updates={useAppUpdates(transport)} />;
}

/** The install button's ID: the one control that installs an update, which the rail's notice brings into view. */
export const APP_UPDATE_INSTALL_ID = "app-update-install";

/**
 * What the window's update check says, and its one button: install an offered update, or check again. `children` is
 * the version line shown before the status, so the version and the update are one area.
 */
export function AppUpdatesView({ updates, children }: { updates: AppUpdateState; children?: ReactNode }) {
  const t = useT();
  const { state, check, install } = updates;
  const available = state.phase === "available" || state.phase === "installing";
  return (
    <section className="app-updates" aria-label={t("App updates")}>
      <div className="app-updates-text">
        {children}
        <div role="status">
          {state.phase === "available" ? <strong>{t("OAH v{version} is available", { version: state.version })}</strong> : null}
          {state.phase === "installing" ? t("Installing OAH v{version}…", { version: state.version }) : null}
          {state.phase === "current" ? t("OAH is up to date.") : null}
          {state.phase === "error" ? <span className="app-update-error">{state.message}</span> : null}
        </div>
      </div>
      {available ? (
        <button className="install-app-update" id={APP_UPDATE_INSTALL_ID} type="button" disabled={state.phase === "installing"}
          onClick={() => void install(state.version)}>{t("Install and restart")}</button>
      ) : (
        <button type="button" disabled={state.phase === "checking"} onClick={() => void check(true)}>
          {state.phase === "checking" ? t("Checking…") : t("Check for app updates")}
        </button>
      )}
    </section>
  );
}

/**
 * Outside Settings an offered update is only announced. The notice installs nothing: it opens the General tab at the
 * one install button. It shows only while an update is offered or installing.
 */
export function AppUpdateNotice({ updates, onOpen }: { updates: AppUpdateState; onOpen: () => void }) {
  const t = useT();
  const { state } = updates;
  return (
    <div className="app-update-notice" role="status">
      {state.phase === "available" || state.phase === "installing" ? (
        <button type="button" className="rail-item" data-update={state.phase} onClick={onOpen}>
          <Icon name="download" />
          {state.phase === "available"
            ? t("OAH v{version} is available", { version: state.version })
            : t("Installing OAH v{version}…", { version: state.version })}
        </button>
      ) : null}
    </div>
  );
}
