// 한국어: 켜지는 화면·종료 확인 동작 테스트 — 실제 상태만 보이는지, 키보드와 쓰기 보호가 지켜지는지 본다.
import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { App } from "../src/App";
import type { ProjectDto } from "../src/contract";
import { I18nProvider, type Locale } from "../src/i18n";
import { Lifecycle, type LifecycleProps, type LifecycleQuitDetails } from "../src/lifecycle";
import { button, byText, click, emit, flush, mount, unmount } from "./support/dom";
import { createFakeTransport, deferred } from "./support/fakeTransport";

function reduceMotion(reduce: boolean) {
  vi.stubGlobal("matchMedia", (query: string) => ({
    matches: reduce && query.includes("reduce"),
    media: query,
    addEventListener: () => undefined,
    removeEventListener: () => undefined,
  }));
}

const base: LifecycleProps = {
  version: "1.7.11",
  boot: true,
  project: null,
  agents: null,
  preparation: null,
  activity: null,
};

function view(props: Partial<LifecycleProps>, locale: Locale = "en") {
  return (
    <I18nProvider locale={locale}>
      <button type="button" id="opener">Opener</button>
      <Lifecycle {...base} {...props} />
    </I18nProvider>
  );
}

/** A native close event double: the listener the component registers, and whether it unregistered. */
function closeEvents() {
  const state: { listener: (() => void) | null; unlistened: boolean } = { listener: null, unlistened: false };
  const onCloseRequest = async (listener: () => void) => {
    state.listener = listener;
    return () => {
      state.unlistened = true;
    };
  };
  return { state, onCloseRequest };
}

const lines = () => Array.from(document.querySelectorAll<HTMLElement>(".lc-lines li")).map((li) => [li.dataset.s, li.textContent]);

/** Moves fake time in small steps so that timers an effect sets after a render also run. */
async function advance(ms: number) {
  for (let left = ms; left > 0; left -= 100) {
    await emit(() => {
      vi.advanceTimersByTime(Math.min(100, left));
    });
  }
  await flush();
}

beforeEach(() => {
  vi.useFakeTimers();
  reduceMotion(true);
});

afterEach(async () => {
  await unmount();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

it("shows only the recorded startup results and leaves after boot ends", async () => {
  await mount(view({}));
  await advance(300);
  expect(document.querySelector(".lc-boot")).not.toBeNull();
  expect(lines()).toEqual([
    ["run", "Check agentsReading…"],
    ["run", "Reopen projectReading…"],
    ["run", "Read preparationReading…"],
    ["run", "Read work and checksReading…"],
  ]);
  await unmount();
  await mount(
    view({
      boot: false,
      agents: { installed: 5, total: 7 },
      project: { name: "repo-a", restored: true },
      preparation: "Wiki · Impact Map",
      activity: { active: 2, running: 1, failed: 0, pending: 1, landing: 1 },
    }),
  );
  expect(lines()).toEqual([
    ["done", "Check agents5 / 7"],
    ["done", "Reopen projectrepo-a"],
    ["done", "Read preparationWiki · Impact Map"],
    ["done", "Read work and checks2 · 3 left"],
  ]);
  await advance(20);
  expect(document.querySelector(".lc-boot")).toBeNull();
});

it("holds fast startup on screen before fading to the app", async () => {
  reduceMotion(false);
  const onObscureChange = vi.fn();
  await mount(view({ boot: false, onObscureChange }));

  await advance(319);
  expect(button("Skip").disabled).toBe(false);
  await advance(1);
  expect(button("Skip").disabled).toBe(true);
  await advance(219);
  expect(onObscureChange).toHaveBeenLastCalledWith(true);
  await advance(1);
  expect(document.querySelector(".lc-boot")).toBeNull();
  expect(onObscureChange).toHaveBeenLastCalledWith(false);
});

it("does not pretend missing state is known once boot ends or stalls", async () => {
  reduceMotion(false);
  await mount(view({ boot: false, agents: { installed: 3, total: 7 } }));
  expect(lines()).toEqual([
    ["done", "Check agents3 / 7"],
    ["done", "Reopen projectNone"],
    ["none", "Read preparationNot available"],
    ["none", "Read work and checksNot available"],
  ]);
  await unmount();
  await mount(view({}));
  await advance(899);
  expect(button("Skip").disabled).toBe(false);
  await advance(1);
  expect(button("Skip").disabled).toBe(true);
  expect(lines().every(([state]) => state === "none")).toBe(true);
  await advance(220);
  expect(document.querySelector(".lc-boot")).toBeNull();
});

it("keeps pending background reads distinct from unavailable results as the startup screen leaves", async () => {
  await mount(view({
    boot: false,
    project: { name: "repo-a", restored: true },
    startupReading: { agents: true, preparation: false, activity: true },
  }));
  expect(lines()).toEqual([
    ["run", "Check agentsReading…"],
    ["done", "Reopen projectrepo-a"],
    ["none", "Read preparationNot available"],
    ["run", "Read work and checksReading…"],
  ]);
  await advance(20);
  expect(document.querySelector(".lc-boot")).toBeNull();
});

it("shows preparation and work as pending while the app checks for the last project", async () => {
  const transport = createFakeTransport();
  const restored = deferred<ProjectDto | null>();
  transport.override.projectCurrent = () => restored.promise;
  await mount(<App transport={transport} lifecycle={{
    onCloseRequest: closeEvents().onCloseRequest,
    isWriting: async () => false,
    closeApp: async () => undefined,
  }} />);
  expect(lines().slice(1)).toEqual([
    ["run", "Reopen projectReading…"],
    ["run", "Read preparationReading…"],
    ["run", "Read work and checksReading…"],
  ]);
  await emit(() => restored.resolve(null));
  await advance(20);
  expect(document.querySelector(".lc-boot")).toBeNull();
});

it("skips the minimum startup hold while boot is still pending", async () => {
  reduceMotion(false);
  await mount(view({}));
  await click(button("Skip"));
  await advance(219);
  expect(button("Skip").disabled).toBe(true);
  await advance(1);
  expect(document.querySelector(".lc-boot")).toBeNull();
});

it("opens a keyboard modal on a native close request and restores focus on cancel", async () => {
  const events = closeEvents();
  const readQuitDetails = async (): Promise<LifecycleQuitDetails> => ({ activity: { active: 2, running: 1, failed: 0, pending: 1, landing: 1 }, nextProject: null });
  const closeApp = vi.fn(async () => undefined);
  await mount(view({ boot: false, onCloseRequest: events.onCloseRequest, readQuitDetails, isWriting: async () => false, closeApp }));
  await advance(3000);
  const opener = document.getElementById("opener") as HTMLButtonElement;
  opener.focus();
  await emit(() => events.state.listener?.());
  await flush();
  const dialog = document.querySelector<HTMLElement>('[role="dialog"]');
  expect(dialog?.getAttribute("aria-modal")).toBe("true");
  expect(document.activeElement?.tagName).toBe("H2");
  expect(byText("strong", "2 active tasks stay as they are")).not.toBeNull();
  expect(byText("strong", "3 checks remain")).not.toBeNull();
  expect(byText("strong", "OAH is not writing to the project")).not.toBeNull();
  expect(Array.from(dialog!.querySelectorAll(".lc-seal")).map((seal) => seal.textContent)).toEqual(["Active", "Running 1", "Not run 1", "At landing 1", "Safe"]);

  // Tab stays inside the sheet.
  const quit = button("Quit OAH");
  quit.focus();
  await act(async () => {
    quit.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true }));
  });
  expect(document.activeElement?.textContent).toBe("Cancel");

  await act(async () => {
    document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
  });
  await flush();
  expect(document.querySelector('[role="dialog"]')).toBeNull();
  expect(document.activeElement).toBe(opener);
  expect(closeApp).not.toHaveBeenCalled();
});

it("keeps the session open during an in-app write and offers a safe exit after it", async () => {
  const events = closeEvents();
  let writing = true;
  const details = deferred<LifecycleQuitDetails>();
  const readQuitDetails = vi.fn(() => details.promise);
  const closeApp = vi.fn(async () => undefined);
  await mount(view({ boot: false, onCloseRequest: events.onCloseRequest, readQuitDetails, isWriting: async () => writing, closeApp }, "ko"));
  await advance(3000);
  await emit(() => events.state.listener?.());
  await flush();
  expect(byText("strong", "OAH가 프로젝트에 쓰는 중입니다")).not.toBeNull();
  const waiting = button("쓰기가 끝나길 기다리는 중…");
  expect(waiting.disabled).toBe(true);
  await click(waiting);
  expect(closeApp).not.toHaveBeenCalled();

  writing = false;
  await advance(1600);
  expect(byText("p", "쓰기가 끝났습니다. 이제 안전하게 종료할 수 있습니다.")).not.toBeNull();
  const quit = button("OAH 종료");
  expect(quit.disabled).toBe(false);
  expect(readQuitDetails).toHaveBeenCalledTimes(1);
  await click(quit);
  expect(document.querySelector(".lc-farewell")).not.toBeNull();
  expect(byText("h2", "오늘 작업을 닫았습니다")).not.toBeNull();
  expect(closeApp).not.toHaveBeenCalled();
  await advance(1);
  expect(closeApp).toHaveBeenCalledTimes(1);
});

it("keeps the app covered during farewell and bounds the close when the animation event is unavailable", async () => {
  reduceMotion(false);
  const events = closeEvents();
  const closeApp = vi.fn(async () => undefined);
  const onObscureChange = vi.fn();
  await mount(view({ boot: false, onCloseRequest: events.onCloseRequest, isWriting: async () => false, closeApp, onObscureChange }));
  await advance(540);
  await emit(() => events.state.listener?.());
  await click(button("Quit OAH"));

  await advance(849);
  expect(closeApp).not.toHaveBeenCalled();
  expect(onObscureChange).toHaveBeenLastCalledWith(true);
  await advance(1);
  expect(closeApp).toHaveBeenCalledTimes(1);
  expect(document.querySelector(".lc-farewell")).not.toBeNull();
  expect(onObscureChange).toHaveBeenLastCalledWith(true);
});

it("shows unavailable state when the quit state cannot be read, and works without native callbacks", async () => {
  const events = closeEvents();
  await mount(view({
    boot: false, onCloseRequest: events.onCloseRequest,
    readQuitDetails: async () => Promise.reject(new Error("no")),
    isWriting: async () => Promise.reject(new Error("no")),
  }));
  await advance(3000);
  await emit(() => events.state.listener?.());
  await flush();
  expect(byText("strong", "Couldn't read active work and checks")).not.toBeNull();
  expect(byText("strong", "Couldn't tell whether OAH is writing")).not.toBeNull();
  await unmount();
  expect(events.state.unlistened).toBe(true);

  // A browser fixture without any native callback: startup still ends and nothing throws.
  await mount(view({ boot: false }));
  await advance(3000);
  expect(document.querySelector(".lc-boot")).toBeNull();
});
