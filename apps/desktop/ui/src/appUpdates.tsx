// 한국어: 앱 업데이트 확인·설치 — 시작 때와 정해진 간격으로 한 곳에서만 확인하고, 왼쪽 아래와 설정의 일반 탭이 같은 상태를 보여 준다.
import { useCallback, useEffect, useRef, useState } from "react";
import { useT } from "./i18n";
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

/** What the window's update check says, and its button. Every copy shows and drives the same check. */
export function AppUpdatesView({ updates }: { updates: AppUpdateState }) {
  const t = useT();
  const { state, check, install } = updates;
  const available = state.phase === "available" || state.phase === "installing";
  return (
    <section className="app-updates" aria-label={t("App updates")}>
      <div role="status">
        {state.phase === "available" ? <strong>{t("OAH v{version} is available", { version: state.version })}</strong> : null}
        {state.phase === "installing" ? t("Installing OAH v{version}…", { version: state.version }) : null}
        {state.phase === "current" ? t("OAH is up to date.") : null}
        {state.phase === "error" ? <span className="app-update-error">{state.message}</span> : null}
      </div>
      {available ? (
        <button className="install-app-update" type="button" disabled={state.phase === "installing"}
          onClick={() => void install(state.version)}>{t("Install and restart")}</button>
      ) : (
        <button type="button" disabled={state.phase === "checking"} onClick={() => void check(true)}>
          {state.phase === "checking" ? t("Checking…") : t("Check for app updates")}
        </button>
      )}
    </section>
  );
}
