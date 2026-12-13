// 한국어: 설정 일반 탭의 'oah' CLI PATH 등록 — 탭을 열 때는 상태만 읽고, 설치는 버튼을 한 번 누를 때마다 한 번만 요청한다.
import { useCallback, useEffect, useRef, useState } from "react";
import type { CliPathState, CliPathStatusDto, ErrorDto } from "./contract";
import { CoreText, rich, useT, type MessageId } from "./i18n";
import { toErrorDto, type Transport } from "./transport/types";

type Read = { phase: "loading" } | { phase: "ready"; status: CliPathStatusDto } | { phase: "error"; error: ErrorDto };
/** The last press of the install button: running, answered, or refused with core's error (cleared by the next press). */
type Attempt = { phase: "idle" | "busy" | "done" } | { phase: "error"; error: ErrorDto };

const STATE_TEXT: Record<CliPathState, MessageId> = {
  "not-installed": "A terminal cannot find the '{cmd}' command yet. Installing adds it to PATH for your user account only.",
  installed: "The '{cmd}' command is on PATH. A terminal that was already open needs to be opened again to find it.",
  "needs-shell-setup": "A terminal cannot find the '{cmd}' command yet. Add the folder of the verified CLI location to PATH in your shell's startup file, then open a new terminal.",
  conflict: "Another '{cmd}' command is already set up, so OAH leaves it as it is. Remove or rename it yourself, then check again.",
  unavailable: "Installing the '{cmd}' command to PATH is not available on this computer.",
};

const DONE_TEXT: Record<CliPathState, MessageId> = {
  installed: "Installed. Open a new terminal to use '{cmd}'.",
  "needs-shell-setup": "Your shell still needs one step before a terminal can find '{cmd}'.",
  "not-installed": "The '{cmd}' command was not installed.",
  conflict: "The '{cmd}' command was not installed.",
  unavailable: "The '{cmd}' command was not installed.",
};

const LOCATION_LABEL: Partial<Record<CliPathState, MessageId>> = {
  installed: "Installed at",
  // Core found a maintained CLI it verified, but cannot tell whether the shell finds it: nothing claims it was installed.
  "needs-shell-setup": "Verified CLI location",
  conflict: "Existing command",
};

/** The command's own name stays as it is in every language. */
const COMMAND = { cmd: <span translate="no">oah</span> };

function Problem({ error }: { error: ErrorDto }) {
  return (
    <>
      <span translate="no">{error.code}</span>: <CoreText text={error.message} />
      {error.hint ? <> <CoreText text={error.hint} /></> : null}
    </>
  );
}

/** Opening it only reads; each press of the one install button sends exactly one `cli_path_install`. */
export function CliPathSettings({ transport }: { transport: Transport }) {
  const t = useT();
  const say = (id: MessageId) => rich(t(id), COMMAND);
  const [read, setRead] = useState<Read>({ phase: "loading" });
  const [attempt, setAttempt] = useState<Attempt>({ phase: "idle" });
  // Set before React re-renders, so a second press in the same moment is ignored rather than sent.
  const busy = useRef(false);
  const ticket = useRef(0);
  const live = useRef(true);

  const load = useCallback(() => {
    const mine = ++ticket.current;
    setRead({ phase: "loading" });
    transport.cliPathStatus().then(
      (status) => { if (live.current && mine === ticket.current) setRead({ phase: "ready", status }); },
      (raw: unknown) => { if (live.current && mine === ticket.current) setRead({ phase: "error", error: toErrorDto(raw) }); },
    );
  }, [transport]);

  useEffect(() => {
    live.current = true;
    load();
    return () => { live.current = false; ticket.current += 1; };
  }, [load]);

  const recheck = () => {
    if (busy.current) return;
    setAttempt({ phase: "idle" });
    load();
  };

  const install = () => {
    if (busy.current) return;
    busy.current = true;
    // A status read still on its way must not replace the answer of this install.
    ticket.current += 1;
    setAttempt({ phase: "busy" });
    transport.cliPathInstall().then(
      (status) => {
        busy.current = false;
        if (!live.current) return;
        setRead({ phase: "ready", status });
        setAttempt({ phase: "done" });
      },
      (raw: unknown) => {
        busy.current = false;
        if (live.current) setAttempt({ phase: "error", error: toErrorDto(raw) });
      },
    );
  };

  const pending = attempt.phase === "busy";
  const status = read.phase === "ready" ? read.status : null;
  const location = status?.path && LOCATION_LABEL[status.state];
  const announcement = read.phase === "loading" ? say("Checking the '{cmd}' command…")
    : pending ? say("Installing the '{cmd}' command…")
    : attempt.phase === "done" && status ? say(DONE_TEXT[status.state])
    : null;

  return (
    <section className="tool-settings cli-path-settings" aria-labelledby="cli-path-title"
      data-cli-path={status?.state ?? read.phase}>
      <h2 id="cli-path-title">{t("Terminal command")}</h2>
      <div className="settings-row" data-row="cli">
        <div className="settings-row-text">
          {status ? (
            <>
              <p id="cli-path-state">{say(STATE_TEXT[status.state])}</p>
              {location ? (
                <p className="cli-path-location">
                  {t(location)}{" "}
                  <code translate="no">{status.path}</code>
                </p>
              ) : null}
            </>
          ) : null}
          {read.phase === "error" ? (
            <div className="status-error" role="alert" data-cli-path-error="status">
              <p><Problem error={read.error} /></p>
              <button type="button" onClick={recheck}>{t("Retry")}</button>
            </div>
          ) : null}
          {attempt.phase === "error" ? (
            <p className="status-error" role="alert" data-cli-path-error="install"><Problem error={attempt.error} /></p>
          ) : null}
        </div>
        {status?.state === "not-installed" ? (
          <div className="settings-row-action tool-settings-actions">
            <button type="button" data-cli-path-install="" disabled={pending} aria-describedby="cli-path-state" onClick={install}>
              {pending ? t("Installing…") : say("Install '{cmd}' CLI to PATH")}
            </button>
          </div>
        ) : null}
        {status?.state === "conflict" ? (
          <div className="settings-row-action tool-settings-actions">
            <button type="button" onClick={recheck}>{t("Check again")}</button>
          </div>
        ) : null}
      </div>
      <p role="status" className="tool-settings-feedback">{announcement ? <span>{announcement}</span> : null}</p>
    </section>
  );
}
