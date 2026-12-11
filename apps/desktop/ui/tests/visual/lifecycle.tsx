// 한국어: 켜짐·꺼짐 화면 브라우저 고정물 — 네이티브 콜백 자리에 이벤트·닫기 대역을 넣는다(운영 번들에 포함되지 않음).
import { StrictMode, useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import "../../src/styles.css";
import { I18nProvider } from "../../src/i18n";
import { Lifecycle, type LifecycleProps } from "../../src/lifecycle";

// Every value comes from the address so that one page drives each compared state; nothing here is product data.
const params = new URLSearchParams(window.location.search);
const locale = params.get("lang") === "ko" ? "ko" : "en";
/** "hold" keeps native start-up running forever; a number ends it after that many ms. */
const bootParam = params.get("boot") ?? "2400";
/** none: no native callbacks · open: a close request after start-up · writing · unavailable */
const quit = params.get("quit") ?? "none";
const data = params.get("data") ?? "full";
const projectName = params.get("project") ?? "example-project";

const activity = { active: 2, running: 1, failed: 0, pending: 1, landing: 1 };
let listener: (() => void) | null = null;
let writing = quit === "writing";
const fixture = {
  requestClose: () => listener?.(),
  finishWrite: () => {
    writing = false;
  },
  closed: false,
};
(window as unknown as { lifecycleFixture: typeof fixture }).lifecycleFixture = fixture;

const callbacks: Pick<LifecycleProps, "onCloseRequest" | "readQuitDetails" | "isWriting" | "closeApp"> =
  quit === "none"
    ? {}
    : {
        onCloseRequest: async (next) => {
          listener = next;
          return () => {
            if (listener === next) listener = null;
          };
        },
        readQuitDetails: async () => {
          if (quit === "unavailable") throw new Error("unavailable");
          return { activity, nextProject: projectName };
        },
        isWriting: async () => {
          if (quit === "unavailable") throw new Error("unavailable");
          return writing;
        },
        closeApp: async () => {
          fixture.closed = true;
          document.title = "closed";
        },
      };

function Fixture() {
  const [boot, setBoot] = useState(true);
  const [state, setState] = useState<Pick<LifecycleProps, "agents" | "project" | "preparation" | "activity">>({ agents: null, project: null, preparation: null, activity: null });
  useEffect(() => {
    if (data === "none") return;
    // Results arrive one by one, as native start-up would report them.
    const timers = [
      window.setTimeout(() => setState((now) => ({ ...now, agents: { installed: 5, total: 7 } })), 100),
      window.setTimeout(() => setState((now) => ({ ...now, project: { name: projectName, restored: true } })), 200),
      data === "full" ? window.setTimeout(() => setState((now) => ({ ...now, preparation: locale === "ko" ? "위키 · 영향 지도" : "Wiki · Impact Map" })), 300) : 0,
      data === "full" ? window.setTimeout(() => setState((now) => ({ ...now, activity })), 400) : 0,
    ];
    return () => timers.forEach((timer) => window.clearTimeout(timer));
  }, []);
  useEffect(() => {
    if (bootParam === "hold") return;
    const timer = window.setTimeout(() => setBoot(false), Number(bootParam) || 0);
    return () => window.clearTimeout(timer);
  }, []);
  return (
    <>
      {quit !== "none" ? (
        <div aria-label="Lifecycle test controls">
          <button type="button" onClick={fixture.requestClose}>Request close</button>
          {quit === "writing" ? <button type="button" onClick={fixture.finishWrite}>Finish test write</button> : null}
        </div>
      ) : null}
      <Lifecycle version="1.7.11" boot={boot} {...state} {...callbacks} />
    </>
  );
}

document.documentElement.lang = locale;
document.documentElement.dataset.theme = params.get("theme") === "dark" ? "dark" : "light";
const root = document.getElementById("root");
if (!root) throw new Error("root element missing");
createRoot(root).render(
  <StrictMode>
    <I18nProvider locale={locale}>
      <Fixture />
    </I18nProvider>
  </StrictMode>,
);
