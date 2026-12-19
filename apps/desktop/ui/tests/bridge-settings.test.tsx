// 한국어: Bridge on Gemini 설정 카드 테스트 — 기본값 꺼짐, 스위치 즉시 적용, Chrome 설정 단계, 저장 실패 시 입력 보존을 가짜 전송 계층으로만 확인한다(Chrome·Gemini 로 아무것도 보내지 않음).
import { afterEach, describe, expect, it, vi } from "vitest";
import { App } from "../src/App";
import { button, click, emit, flush, mount, projectButton, settingsTab, unmount } from "./support/dom";
import { createFakeTransport, deferred, sampleProject, sampleSettings, type FakeTransport } from "./support/fakeTransport";
import type { BridgeSettingsDto, BridgeSetupDto, BridgeSetupPhase, BridgeWorkerAccessDto } from "../src/bridgeContract";
import type { ProjectDto } from "../src/contract";

afterEach(async () => {
  await unmount();
  vi.useRealTimers();
});

const checkout = "/opt/bridge-on-gemini";
const card = () => document.querySelector<HTMLElement>(".bridge-settings")!;
const toggle = () => card().querySelector<HTMLInputElement>('input[role="switch"]')!;
const pathField = () => card().querySelector<HTMLInputElement>('input[type="text"]');
const state = () => card().querySelector(".bridge-state")!;
/** The checkout in use, kept in the device setting's Details. */
const checkoutLine = () => card().querySelector(".bridge-checkout-line")?.textContent ?? "";
const feedback = () => card().querySelector(".bridge-feedback")!;
const save = () => button(/^(Save Bridge setting|연동 설정 저장|Saving…|저장하는 중…)$/);
const saveButton = () => card().querySelector<HTMLButtonElement>(".tool-save");
const setupBox = () => card().querySelector<HTMLElement>(".bridge-setup");
const phase = () => setupBox()?.getAttribute("data-setup-phase");
const setupText = () => setupBox()?.querySelector(".bridge-setup-state")?.textContent ?? "";
const setupButton = () => setupBox()?.querySelector<HTMLButtonElement>("[data-setup-action]") ?? null;
const sets = (t: FakeTransport) => t.bridgeRequests.filter((call) => call.command === "bridge_set");
const actions = (t: FakeTransport) => t.bridgeSetupRequests.map((req) => req.action);

/** Answers each `bridge_setup` action from its own queue; the last answer of a queue repeats. */
function script(t: FakeTransport, answers: Partial<Record<"status" | "prepare" | "check", BridgeSetupPhase[]>>) {
  t.override.bridgeSetup = async ({ action }) => {
    const queue = answers[action] ?? [];
    const next = queue.length > 1 ? queue.shift()! : queue[0];
    if (!next) throw new Error(`no ${action} answer scripted`);
    return { phase: next };
  };
}

/** Moves fake time by one watch interval and lets the status read that it starts land. */
async function wait(ms = 2000) {
  await emit(() => { vi.advanceTimersByTime(ms); });
  await flush();
  await flush();
}
const submit = () => emit(() => card().querySelector<HTMLFormElement>("form")!.requestSubmit());

async function settings(transport: FakeTransport = createFakeTransport()) {
  await mount(<App transport={transport} />);
  await click(button("Settings"));
  await settingsTab("gemini");
  return transport;
}

async function typePath(text: string) {
  const input = pathField()!;
  await emit(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, text);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

async function choose(language: "en" | "ko") {
  const select = document.getElementById("ui-language") as HTMLSelectElement;
  await emit(() => {
    Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")!.set!.call(select, language);
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
}

describe("Bridge on Gemini in app Settings", () => {
  it("reads the device setting with bridge_get { req: {} }, starts off and keeps the existing Settings cards", async () => {
    const t = await settings();
    expect(t.bridgeRequests).toEqual([{ command: "bridge_get", req: {} }]);
    // Its own tab: General stays as it was, and the Jev tab, never opened, read nothing.
    expect(document.getElementById("language-title")).not.toBeNull();
    expect(document.getElementById("jev-key-title")).toBeNull();
    expect(t.deviceJevRequests).toEqual([]);
    expect(card().closest('[role="tabpanel"]')?.id).toBe("settings-panel-gemini");
    expect(document.getElementById("settings-tab-gemini")?.getAttribute("aria-selected")).toBe("true");
    expect(state().getAttribute("data-bridge-state")).toBe("off");
    expect(state().textContent).toContain("Off for this device");
    expect(toggle().checked).toBe(false);
    expect(pathField()).toBeNull();
    expect(saveButton()).toBeNull();
    // Off: no Chrome setup, and no setup request at all.
    expect(setupBox()).toBeNull();
    expect(t.bridgeSetupRequests).toEqual([]);
    const text = card().textContent ?? "";
    expect(text).toContain("downloads and verifies them, and only after you turn this on");
    expect(text).toContain("Chrome must allow local remote debugging");
    expect(text).toContain("restarted or reloaded");
    expect(text).toContain("without a separate request each time");
    expect(text).toContain("Background workers");
  });

  it("is a native, labelled, keyboard-reachable switch", async () => {
    await settings();
    const input = toggle();
    expect(input.tagName).toBe("INPUT");
    expect(input.type).toBe("checkbox");
    expect(input.tabIndex).toBe(0);
    expect(input.labels?.[0]?.textContent).toBe("Use Bridge on Gemini on this device");
    expect(input.getAttribute("aria-describedby")).toBeTruthy();
    input.focus();
    expect(document.activeElement).toBe(input);
  });

  it("applies ON at once with checkout:null, prepares Chrome, and finishes after the sign-in check (happy path)", async () => {
    const t = await settings();
    script(t, { prepare: ["gemini_sign_in_required"], check: ["ready"] });
    toggle().focus();
    await click(toggle());
    expect(sets(t)).toEqual([{ command: "bridge_set", req: { enabled: true, checkout: null } }]);
    expect(state().getAttribute("data-bridge-state")).toBe("on");
    expect(checkoutLine()).toBe("Uses a compatible copy OAH finds on this device.");
    expect(feedback().textContent).toContain("Bridge on Gemini is on for this device. Restart or reload");
    // No separate Save, no folder field, and the focus stays on the switch.
    expect(saveButton()).toBeNull();
    expect(pathField()).toBeNull();
    expect(document.activeElement).toBe(toggle());
    // Fresh setup: prepare opened Gemini for sign-in; nothing asked for the connection yet.
    expect(actions(t)).toEqual(["prepare"]);
    expect(phase()).toBe("gemini_sign_in_required");
    expect(setupText()).toContain("Sign in to Google in the Gemini page Chrome opened.");
    expect(setupButton()?.textContent).toBe("Continue after signing in");
    expect(setupButton()?.getAttribute("data-setup-action")).toBe("check");
    await click(setupButton()!);
    expect(actions(t)).toEqual(["prepare", "check"]);
    expect(phase()).toBe("ready");
    expect(setupText()).toContain("Ready. Gemini sign-in was confirmed in this Chrome session.");
    expect(setupButton()?.textContent).toBe("Check sign-in again");
  });

  it("shows the check as busy while it waits for Chrome's Allow and Google's sign-in", async () => {
    const t = await settings();
    const pending = deferred<BridgeSetupDto>();
    t.override.bridgeSetup = async ({ action }) => (action === "check" ? pending.promise : { phase: "chrome_approval_required" });
    await click(toggle());
    // prepare answered chrome_approval_required right away: the one automatic check starts.
    expect(actions(t)).toEqual(["prepare", "check"]);
    expect(setupBox()?.getAttribute("data-setup-busy")).toBe("check");
    expect(setupText()).toContain("This can take up to a minute");
    await emit(() => pending.resolve({ phase: "ready" }));
    await flush();
    expect(phase()).toBe("ready");
    expect(actions(t)).toEqual(["prepare", "check"]);
  });

  it("watches the status every 2 s while remote debugging is missing and checks once when Chrome asks for approval", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const t = await settings();
    script(t, {
      prepare: ["needs_chrome_debugging"],
      status: ["needs_chrome_debugging", "needs_chrome_debugging", "chrome_approval_required"],
      check: ["ready"],
    });
    await click(toggle());
    expect(actions(t)).toEqual(["prepare"]);
    expect(phase()).toBe("needs_chrome_debugging");
    expect(setupText()).toContain("allow remote debugging for this browser");
    expect(setupText()).toContain("Checking every 2 seconds for up to a minute.");
    expect(setupButton()?.textContent).toBe("Open the Chrome setting again");
    await wait(1999);
    expect(actions(t)).toEqual(["prepare"]);
    await wait(1);
    expect(actions(t)).toEqual(["prepare", "status"]);
    await wait();
    expect(actions(t)).toEqual(["prepare", "status", "status"]);
    // The status read sees the approval request: exactly one automatic check, and the watch stops.
    await wait();
    expect(actions(t)).toEqual(["prepare", "status", "status", "status", "check"]);
    expect(phase()).toBe("ready");
    await wait(10_000);
    expect(actions(t)).toEqual(["prepare", "status", "status", "status", "check"]);
    await click(button("Check sign-in again"));
    expect(actions(t).at(-1)).toBe("check");
  });

  it("stops watching after one minute and offers to open the Chrome setting again", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const t = await settings();
    script(t, { prepare: ["needs_chrome_debugging"], status: ["needs_chrome_debugging"] });
    await click(toggle());
    for (let i = 0; i < 30; i += 1) await wait();
    expect(actions(t).filter((action) => action === "status")).toHaveLength(30);
    expect(setupText()).toContain("OAH stopped checking after a minute.");
    await wait(10_000);
    expect(actions(t).filter((action) => action === "status")).toHaveLength(30);
    // Only status was read: nothing asked Chrome for the connection.
    expect(actions(t)).not.toContain("check");
    await click(setupButton()!);
    expect(actions(t).at(-1)).toBe("prepare");
  });

  it("only reads the status on an enabled device's first view, and retries a missing Chrome with prepare", async () => {
    const t = createFakeTransport();
    t.bridge = { enabled: true, checkout };
    t.bridgeSetupPhase = "chrome_missing";
    await settings(t);
    expect(actions(t)).toEqual(["status"]);
    expect(phase()).toBe("chrome_missing");
    expect(setupText()).toContain("Install Chrome, then set up again.");
    t.bridgeSetupPhase = "chrome_update_required";
    await click(button("Set up Chrome again"));
    expect(actions(t)).toEqual(["status", "prepare"]);
    expect(setupText()).toContain("This Chrome is too old.");
    t.bridgeSetupPhase = "gemini_sign_in_unverified";
    await click(button("Set up Chrome again"));
    expect(button("Check sign-in again").getAttribute("data-setup-action")).toBe("check");
  });

  it("re-enables a saved long Windows drive path in one switch", async () => {
    const t = createFakeTransport();
    const longCheckout = "\\\\?\\C:\\" + "workspace\\".repeat(30) + "bridge-on-gemini";
    t.bridge = { enabled: false, checkout: longCheckout };
    t.bridgeSetupPhase = "ready";
    await settings(t);

    await click(toggle());

    expect(t.bridge).toEqual({ enabled: true, checkout: longCheckout });
    expect(state().getAttribute("data-bridge-state")).toBe("on");
    expect(phase()).toBe("ready");
    expect(pathField()).toBeNull();
  });

  it("shows a setup step's error and repeats that step on retry", async () => {
    const t = createFakeTransport();
    t.bridge = { enabled: true, checkout };
    t.bridgeSetupPhase = "gemini_sign_in_required";
    await settings(t);
    t.override.bridgeSetup = async () => {
      throw { code: "OAH_BRIDGE_CHROME_UNREACHABLE", message: "Chrome did not answer.", hint: "Open Chrome, then try again." };
    };
    await click(button("Continue after signing in"));
    expect(setupBox()?.querySelector('[role="alert"]')?.textContent).toContain("OAH_BRIDGE_CHROME_UNREACHABLE");
    expect(setupBox()?.textContent).toContain("Open Chrome, then try again.");
    delete t.override.bridgeSetup;
    t.bridgeSetupPhase = "ready";
    await click(button("Try this step again"));
    expect(actions(t)).toEqual(["status", "check", "check"]);
    expect(phase()).toBe("ready");
  });

  it("turns off while prepare is pending: the late setup answer and the watch change nothing", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const t = await settings();
    const pending = deferred<BridgeSetupDto>();
    t.override.bridgeSetup = ({ action }) => (action === "prepare" ? pending.promise : Promise.resolve({ phase: "chrome_approval_required" }));
    await click(toggle());
    expect(setupBox()?.getAttribute("data-setup-busy")).toBe("prepare");
    // The switch stays usable while setup runs.
    expect(toggle().disabled).toBe(false);
    await click(toggle());
    expect(sets(t).at(-1)).toEqual({ command: "bridge_set", req: { enabled: false, checkout: null } });
    expect(state().getAttribute("data-bridge-state")).toBe("off");
    expect(setupBox()).toBeNull();
    await emit(() => pending.resolve({ phase: "needs_chrome_debugging" }));
    await wait(10_000);
    expect(setupBox()).toBeNull();
    expect(actions(t)).toEqual(["prepare"]);
  });

  it("stops the watch when the screen is left", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const t = await settings();
    script(t, { prepare: ["needs_chrome_debugging"], status: ["chrome_approval_required"], check: ["ready"] });
    await click(toggle());
    expect(phase()).toBe("needs_chrome_debugging");
    await click(button("Team Workflow"));
    await wait(10_000);
    expect(actions(t)).toEqual(["prepare"]);
  });

  it("turns off at once with bridge_set { enabled: false, checkout: null }, without a checkout folder", async () => {
    const t = createFakeTransport();
    t.bridge = { enabled: true, checkout };
    await settings(t);
    expect(state().getAttribute("data-bridge-state")).toBe("on");
    expect(checkoutLine()).toContain(checkout);
    expect(pathField()).toBeNull();
    await click(toggle());
    expect(sets(t)).toEqual([{ command: "bridge_set", req: { enabled: false, checkout: null } }]);
    expect(t.bridge).toEqual({ enabled: false, checkout: null });
    expect(state().getAttribute("data-bridge-state")).toBe("off");
    expect(feedback().textContent).toContain("Bridge on Gemini is off for this device");
    expect(setupBox()).toBeNull();
    // Turning off never asks Chrome for anything beyond the first view's status read.
    expect(actions(t)).toEqual(["status"]);
  });

  it("asks for a folder only after ON is refused, rejects a non-local one locally, then turns on with it", async () => {
    const t = await settings();
    t.override.bridgeSet = async (req) => {
      if (req.checkout === null) {
        throw { code: "OAH_BRIDGE_CHECKOUT_NOT_FOUND", message: "No compatible Bridge on Gemini copy was found.", hint: "Enter its folder." };
      }
      t.bridge = { enabled: req.enabled, checkout: req.checkout };
      return { ...t.bridge };
    };
    await click(toggle());
    expect(sets(t)).toEqual([{ command: "bridge_set", req: { enabled: true, checkout: null } }]);
    expect(state().getAttribute("data-bridge-state")).toBe("off");
    expect(feedback().textContent).toContain("OAH_BRIDGE_CHECKOUT_NOT_FOUND");
    expect(document.activeElement).toBe(feedback());
    expect(toggle().checked).toBe(true);
    expect(pathField()!.labels?.[0]?.textContent).toBe("Bridge on Gemini checkout folder");
    expect(card().textContent).toContain("Leave it blank to let OAH download and verify the official adapter itself.");
    expect(save().disabled).toBe(false);
    expect(t.bridgeSetupRequests).toEqual([]);
    await typePath("relative/bridge");
    await submit();
    expect(feedback().textContent).toContain("Enter the full path of a folder on this device");
    await typePath("\\\\server\\share\\bridge");
    await submit();
    expect(feedback().textContent).toContain("Enter the full path of a folder on this device");
    expect(pathField()!.value).toBe("\\\\server\\share\\bridge");
    await typePath("\\\\?\\UNC\\server\\share\\bridge");
    await submit();
    expect(feedback().textContent).toContain("Enter the full path of a folder on this device");
    expect(sets(t)).toHaveLength(1);
    await typePath("  " + checkout + " ");
    await click(save());
    expect(sets(t).at(-1)).toEqual({ command: "bridge_set", req: { enabled: true, checkout } });
    expect(state().getAttribute("data-bridge-state")).toBe("on");
    expect(checkoutLine()).toContain(checkout);
    expect(document.activeElement).toBe(feedback());
    expect(saveButton()).toBeNull();
    expect(pathField()).toBeNull();
    expect(actions(t)).toEqual(["prepare"]);
  });

  it("switching back off after a refused ON saves nothing", async () => {
    const t = await settings();
    t.override.bridgeSet = async () => {
      throw { code: "OAH_BRIDGE_CHECKOUT_NOT_FOUND", message: "No compatible copy was found.", hint: null };
    };
    await click(toggle());
    expect(pathField()).not.toBeNull();
    await click(toggle());
    expect(pathField()).toBeNull();
    expect(saveButton()).toBeNull();
    expect(sets(t)).toHaveLength(1);
  });

  it("shows a save refusal (a collision) without enabling and keeps the entries", async () => {
    const t = createFakeTransport();
    await settings(t);
    t.override.bridgeSet = async () => {
      throw {
        code: "OAH_BRIDGE_COLLISION",
        message: "Codex already has an MCP server named gemini-bridge that OAH did not add.",
        hint: "Rename or remove that entry, then try again.",
      };
    };
    await click(toggle());
    expect(t.bridgeRequests.slice(-2)).toEqual([
      { command: "bridge_set", req: { enabled: true, checkout: null } },
      { command: "bridge_get", req: {} },
    ]);
    await typePath(checkout);
    await click(save());
    expect(t.bridgeRequests.slice(-2)).toEqual([
      { command: "bridge_set", req: { enabled: true, checkout } },
      { command: "bridge_get", req: {} },
    ]);
    expect(feedback().getAttribute("data-tone")).toBe("error");
    expect(feedback().textContent).toContain("Could not finish updating Bridge on Gemini.");
    expect(feedback().textContent).toContain("OAH_BRIDGE_COLLISION");
    expect(feedback().textContent).toContain("gemini-bridge that OAH did not add");
    expect(feedback().textContent).toContain("Rename or remove that entry");
    expect(state().getAttribute("data-bridge-state")).toBe("off");
    expect(toggle().checked).toBe(true);
    expect(pathField()!.value).toBe(checkout);
    expect(save().disabled).toBe(false);
    expect(t.bridgeSetupRequests).toEqual([]);
  });

  it("re-reads the device setting after a refusal and shows OFF that core saved before its cleanup failed", async () => {
    const t = createFakeTransport();
    t.bridge = { enabled: true, checkout };
    await settings(t);
    expect(state().getAttribute("data-bridge-state")).toBe("on");
    t.override.bridgeSet = async (req) => {
      // Core revokes the device setting first, then fails while removing an agent registration.
      t.bridge = { enabled: req.enabled, checkout: req.checkout };
      throw { code: "OAH_BRIDGE_CLEANUP_FAILED", message: "Could not remove the Codex MCP entry.", hint: "Close Codex, then turn it off again." };
    };
    await click(toggle());
    expect(t.bridgeRequests.slice(-2)).toEqual([
      { command: "bridge_set", req: { enabled: false, checkout: null } },
      { command: "bridge_get", req: {} },
    ]);
    expect(state().getAttribute("data-bridge-state")).toBe("off");
    expect(state().textContent).toContain("Off for this device");
    expect(feedback().getAttribute("data-tone")).toBe("error");
    expect(feedback().textContent).toContain("Could not finish updating Bridge on Gemini. The status above shows the device setting now.");
    expect(feedback().textContent).not.toContain("not changed");
    expect(feedback().textContent).toContain("OAH_BRIDGE_CLEANUP_FAILED");
    expect(feedback().textContent).toContain("Could not remove the Codex MCP entry.");
    expect(feedback().textContent).toContain("Close Codex, then turn it off again.");
    expect(toggle().checked).toBe(false);
    expect(document.activeElement).toBe(feedback());
    expect(setupBox()).toBeNull();
    // The same OFF save stays available to finish removing the registrations, without marking anything unsaved.
    expect(card().querySelector("[data-unsaved]")).toBeNull();
    expect(card().querySelector("[data-retry-off]")?.textContent).toContain("Turning off did not finish");
    expect(save().disabled).toBe(false);
    delete t.override.bridgeSet;
    await click(save());
    expect(t.bridgeRequests.at(-1)).toEqual({ command: "bridge_set", req: { enabled: false, checkout: null } });
    expect(sets(t)).toHaveLength(2);
    expect(feedback().textContent).toContain("Bridge on Gemini is off for this device");
    expect(card().querySelector("[data-retry-off]")).toBeNull();
    expect(saveButton()).toBeNull();
  });

  it("offers Save again when OFF is refused and the device is still on", async () => {
    const t = createFakeTransport();
    t.bridge = { enabled: true, checkout };
    await settings(t);
    t.override.bridgeSet = async () => {
      throw { code: "OAH_FILE_BUSY", message: "settings.toml is busy.", hint: null };
    };
    await click(toggle());
    expect(state().getAttribute("data-bridge-state")).toBe("on");
    expect(card().querySelector("[data-unsaved]")?.textContent).toContain("stays on until you save");
    expect(save().disabled).toBe(false);
    delete t.override.bridgeSet;
    await click(save());
    expect(sets(t).at(-1)).toEqual({ command: "bridge_set", req: { enabled: false, checkout: null } });
    expect(state().getAttribute("data-bridge-state")).toBe("off");
  });

  it("keeps the old status and the refusal when the re-read after a refusal also fails", async () => {
    const t = await settings();
    t.override.bridgeSet = async () => {
      throw { code: "OAH_FILE_BUSY", message: "settings.toml is busy.", hint: null };
    };
    await click(toggle());
    await typePath(checkout);
    t.override.bridgeGet = async () => {
      throw { code: "OAH_FILE_BUSY", message: "settings.toml is busy.", hint: null };
    };
    await click(save());
    expect(state().getAttribute("data-bridge-state")).toBe("off");
    expect(feedback().textContent).toContain("OAH could not read the setting again");
    expect(feedback().textContent).toContain("OAH_FILE_BUSY");
    expect(pathField()!.value).toBe(checkout);
    expect(toggle().checked).toBe(true);
  });

  it("never shows an answer with a blank checkout for 'on' as enabled", async () => {
    const t = await settings();
    t.override.bridgeSet = async () => ({ enabled: true, checkout: "  " }) as BridgeSettingsDto;
    await click(toggle());
    expect(feedback().textContent).toContain("OAH could not confirm the result");
    expect(state().getAttribute("data-bridge-state")).toBe("off");
    expect(t.bridgeSetupRequests).toEqual([]);
  });

  it("is busy during a save, ignores a second save and keeps the saved status until core answers", async () => {
    const t = await settings();
    const pending = deferred<BridgeSettingsDto>();
    t.override.bridgeSet = () => pending.promise;
    await click(toggle());
    expect(card().getAttribute("aria-busy")).toBe("true");
    // The first click shows no folder field while it is pending: it appears only after a refusal.
    expect(pathField()).toBeNull();
    expect(save().disabled).toBe(true);
    expect(save().textContent).toBe("Saving…");
    expect(toggle().disabled).toBe(true);
    await submit();
    expect(sets(t)).toHaveLength(1);
    expect(state().getAttribute("data-bridge-state")).toBe("off");
    expect(t.bridgeSetupRequests).toEqual([]);
    await emit(() => pending.resolve({ enabled: true, checkout }));
    await flush();
    expect(card().getAttribute("aria-busy")).toBe("false");
    expect(state().getAttribute("data-bridge-state")).toBe("on");
    expect(actions(t)).toEqual(["prepare"]);
  });

  it("ignores a reply that lands after the card is gone", async () => {
    const t = createFakeTransport();
    const pending = deferred<BridgeSettingsDto>();
    t.override.bridgeGet = () => pending.promise;
    await settings(t);
    expect(state().textContent).toContain("Reading the device setting…");
    await click(button("Team Workflow"));
    expect(document.querySelector(".bridge-settings")).toBeNull();
    await emit(() => pending.resolve({ enabled: true, checkout }));
    await flush();
    expect(document.querySelector(".bridge-settings")).toBeNull();
    expect(t.bridgeSetupRequests).toEqual([]);
  });

  it("follows a change made elsewhere on Refresh status, but keeps a typed retry draft", async () => {
    const t = createFakeTransport();
    t.bridge = { enabled: true, checkout };
    await settings(t);
    expect(toggle().checked).toBe(true);
    // `oah bridge off` in another process, then Refresh status.
    t.bridge = { enabled: false, checkout: null };
    await click(button("Refresh status"));
    expect(state().getAttribute("data-bridge-state")).toBe("off");
    expect(toggle().checked).toBe(false);
    expect(setupBox()).toBeNull();
    expect(saveButton()).toBeNull();
    // `oah bridge on` elsewhere with another folder.
    t.bridge = { enabled: true, checkout: "/srv/bridge-on-gemini" };
    await click(button("Refresh status"));
    expect(state().getAttribute("data-bridge-state")).toBe("on");
    expect(toggle().checked).toBe(true);
    expect(saveButton()).toBeNull();
    expect(sets(t)).toEqual([]);
    // A refused ON with a typed folder is a local draft: a refresh keeps it.
    t.bridge = { enabled: false, checkout: null };
    await click(button("Refresh status"));
    t.override.bridgeSet = async () => {
      throw { code: "OAH_BRIDGE_CHECKOUT_NOT_FOUND", message: "No compatible copy was found.", hint: null };
    };
    await click(toggle());
    await typePath(checkout);
    await click(button("Refresh status"));
    expect(state().getAttribute("data-bridge-state")).toBe("off");
    expect(toggle().checked).toBe(true);
    expect(pathField()?.value).toBe(checkout);
    expect(save().disabled).toBe(false);
  });

  it("shows a read failure with retry, and the retry reads again", async () => {
    const t = createFakeTransport();
    t.override.bridgeGet = async () => {
      throw { code: "OAH_CONFIG_INVALID", message: "settings.toml is invalid.", hint: null };
    };
    await settings(t);
    expect(card().querySelector('[role="alert"]')?.textContent).toContain("OAH_CONFIG_INVALID");
    expect(toggle().disabled).toBe(true);
    delete t.override.bridgeGet;
    await click(button("Retry"));
    expect(card().querySelector('[role="alert"]')).toBeNull();
    expect(state().getAttribute("data-bridge-state")).toBe("off");
    expect(toggle().disabled).toBe(false);
  });

  it("shows the card, its feedback and the Chrome setup in Korean", async () => {
    const t = await settings();
    await choose("ko");
    expect(card().querySelector("h2")?.textContent).toBe("Bridge on Gemini 연동");
    expect(state().textContent).toContain("이 기기에서 꺼져 있음");
    expect(toggle().labels?.[0]?.textContent).toBe("이 기기에서 Bridge on Gemini 연동 사용");
    expect(card().textContent).toContain("내려받아 검증합니다");
    expect(card().textContent).toContain("로컬 원격 디버깅");
    expect(card().textContent).toContain("다시 시작하거나 다시 불러와야");
    script(t, { prepare: ["gemini_sign_in_required"], check: ["ready"] });
    await click(toggle());
    expect(t.bridgeRequests.at(-1)).toEqual({ command: "bridge_set", req: { enabled: true, checkout: null } });
    expect(feedback().textContent).toContain("이 기기에서 Bridge on Gemini 연동을 켰습니다.");
    expect(setupBox()?.querySelector("h3")?.textContent).toBe("Chrome 설정");
    expect(setupText()).toContain("Google에 로그인하세요");
    await click(button("로그인한 뒤 계속"));
    expect(setupText()).toBe("준비되었습니다. 이 Chrome 세션에서 Gemini 로그인을 확인했습니다.");
    await choose("en");
    expect(feedback().textContent).toContain("Bridge on Gemini is on for this device.");
    expect(setupText()).toContain("Ready.");
  });
  it("offers Request Chrome access when only a status read found the approval missing", async () => {
    const t = createFakeTransport();
    t.bridge = { enabled: true, checkout };
    t.bridgeSetupPhase = "chrome_approval_required";
    await settings(t);
    expect(actions(t)).toEqual(["status"]);
    expect(setupText()).toContain("Chrome needs your permission for the connection.");
    expect(setupButton()?.textContent).toBe("Request Chrome access");
    expect(setupButton()?.getAttribute("data-setup-action")).toBe("check");
    t.bridgeSetupPhase = "ready";
    await click(setupButton()!);
    expect(actions(t)).toEqual(["status", "check"]);
    expect(setupText()).toContain("Ready. Gemini sign-in was confirmed in this Chrome session.");
  });

  it("keeps the folder field while a retry with an entered path is pending", async () => {
    const t = await settings();
    t.override.bridgeSet = async () => {
      throw { code: "OAH_BRIDGE_CHECKOUT_NOT_FOUND", message: "No compatible copy was found.", hint: null };
    };
    await click(toggle());
    expect(pathField()).not.toBeNull();
    const pending = deferred<BridgeSettingsDto>();
    t.override.bridgeSet = () => pending.promise;
    await typePath(checkout);
    await click(save());
    expect(card().getAttribute("aria-busy")).toBe("true");
    expect(pathField()?.value).toBe(checkout);
    await emit(() => pending.resolve({ enabled: true, checkout }));
    await flush();
    expect(state().getAttribute("data-bridge-state")).toBe("on");
    expect(pathField()).toBeNull();
  });
});


describe("first use of Bridge on Gemini", () => {
  const connect = () => card().querySelector<HTMLButtonElement>("[data-bridge-connect]");
  const advanced = () => card().querySelector<HTMLButtonElement>("[data-bridge-advanced]");

  it("connects with one click and no folder, reads nothing on its own, and Chrome sign-in stays manual", async () => {
    const t = await settings();
    // Reading the page only reads: nothing was enabled, set up or downloaded.
    expect(t.bridgeRequests).toEqual([{ command: "bridge_get", req: {} }]);
    expect(t.bridgeSetupRequests).toEqual([]);
    expect(connect()?.textContent).toBe("Connect Bridge on Gemini");
    expect(pathField()).toBeNull();
    expect(card().textContent).toContain("You sign in to Google and choose Allow in Chrome yourself");
    script(t, { prepare: ["chrome_approval_required"], check: ["gemini_sign_in_required"] });
    await click(connect()!);
    expect(sets(t)).toEqual([{ command: "bridge_set", req: { enabled: true, checkout: null } }]);
    expect(state().getAttribute("data-bridge-state")).toBe("on");
    expect(connect()).toBeNull();
    expect(pathField()).toBeNull();
    // prepare, then the one automatic connection check; sign-in is left to the person.
    expect(actions(t)).toEqual(["prepare", "check"]);
    expect(phase()).toBe("gemini_sign_in_required");
    expect(setupButton()?.textContent).toBe("Continue after signing in");
  });

  it("keeps the own-copy path as an advanced choice that sends the typed folder", async () => {
    const t = await settings();
    script(t, { prepare: ["gemini_sign_in_required"], check: ["ready"] });
    await click(advanced()!);
    expect(advanced()).toBeNull();
    expect(card().textContent).toContain("Advanced. Use this only to point OAH at your own copy");
    expect(pathField()).not.toBeNull();
    await typePath(checkout);
    await click(connect()!);
    expect(sets(t)).toEqual([{ command: "bridge_set", req: { enabled: true, checkout } }]);
    expect(state().getAttribute("data-bridge-state")).toBe("on");
  });

  it("shows the connect button, the automatic-preparation note and the advanced choice in Korean", async () => {
    {
      await settings();
      await choose("ko");
      expect(connect()?.textContent).toBe("Bridge on Gemini 연결");
      expect(advanced()?.textContent).toBe("내가 가진 Bridge on Gemini 사본을 대신 사용");
      expect(card().textContent).toContain("내려받아 검증합니다");
      expect(card().textContent).toContain("직접 하며");
    }
  });
});


describe("Chrome setup diagnostics for Bridge on Gemini", () => {
  const command = 'open "x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders"';
  const fullDiskAccessCommand = 'open "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles"';
  const help = (name: string) => setupBox()?.querySelector(`[data-setup-help="${name}"]`) ?? null;
  const openSettingsButton = () => setupBox()?.querySelector<HTMLButtonElement>("[data-open-macos-settings]") ?? null;
  const restartButton = () => setupBox()?.querySelector<HTMLButtonElement>("[data-bridge-restart]") ?? null;
  const commandCode = () => setupBox()?.querySelector<HTMLElement>("[data-macos-command-code]") ?? null;

  it("explains a missing macOS permission found by a status read, falls back to Full Disk Access after one failed recheck, and retries with a status read only", async () => {
    const t = createFakeTransport();
    t.bridge = { enabled: true, checkout };
    t.bridgeSetupPhase = "needs_macos_permission";
    t.bridgeSetupMacosAdhocSigned = false;
    await settings(t);
    expect(actions(t)).toEqual(["status"]);
    expect(phase()).toBe("needs_macos_permission");
    expect(help("macos-permission")?.getAttribute("data-macos-permission-mode")).toBe("files-and-folders");
    expect(setupText()).toContain("System Settings → Privacy & Security → Files & Folders");
    expect(setupText()).toContain("turn on Google Chrome");
    expect(setupText()).toContain("Use Full Disk Access only if the app is not listed there.");
    expect(openSettingsButton()?.textContent).toBe("Open Files & Folders");
    expect(openSettingsButton()?.getAttribute("data-open-macos-settings")).toBe("files_and_folders");
    expect(restartButton()).toBeNull();
    expect(commandCode()?.textContent).toBe(command);
    expect(commandCode()?.getAttribute("translate")).toBe("no");
    expect(help("macos-permission")?.textContent).toContain("OAH does not change this macOS setting.");
    // One-click button opens the allowlisted Files & Folders pane.
    await click(openSettingsButton()!);
    expect(t.bridgeMacosSettingsRequests).toEqual([{ pane: "files_and_folders" }]);
    // Nothing claims an approval: no "allowed", "approved" or "ready" wording.
    expect(setupBox()?.textContent ?? "").not.toMatch(/approved|Ready\./);
    expect(setupButton()?.textContent).toBe("Check again");
    expect(setupButton()?.getAttribute("data-setup-action")).toBe("status");
    // Still blocked after one recheck: automatically falls back to Full Disk Access (Privacy_AllFiles).
    await click(setupButton()!);
    expect(actions(t)).toEqual(["status", "status"]);
    expect(phase()).toBe("needs_macos_permission");
    expect(help("macos-permission")?.getAttribute("data-macos-permission-mode")).toBe("full-disk-access");
    expect(setupText()).toContain("Grant Full Disk Access instead");
    expect(help("macos-permission")?.textContent).toContain("Cmd + Q");
    expect(help("macos-permission")?.textContent).toContain("OAH.app");
    expect(openSettingsButton()?.textContent).toBe("Open Full Disk Access");
    expect(openSettingsButton()?.getAttribute("data-open-macos-settings")).toBe("full_disk_access");
    expect(restartButton()?.textContent).toBe("Restart OAH");
    expect(commandCode()?.textContent).toBe(fullDiskAccessCommand);
    await click(openSettingsButton()!);
    await click(restartButton()!);
    expect(t.bridgeMacosSettingsRequests).toEqual([{ pane: "files_and_folders" }, { pane: "full_disk_access" }]);
    expect(t.appRestartRequests).toBe(1);
    // After the person allows it in macOS, the status read finds Chrome's approval missing: it never requests it.
    t.bridgeSetupPhase = "chrome_approval_required";
    await click(setupButton()!);
    expect(actions(t)).toEqual(["status", "status", "status"]);
    expect(phase()).toBe("chrome_approval_required");
    expect(help("macos-permission")).toBeNull();
    expect(setupButton()?.textContent).toBe("Request Chrome access");
    t.bridgeSetupPhase = "ready";
    await click(setupButton()!);
    expect(actions(t)).toEqual(["status", "status", "status", "check"]);
    expect(phase()).toBe("ready");
  });

  it("defaults to Full Disk Access immediately on ad-hoc signed macOS builds with one-click open and restart actions", async () => {
    const t = createFakeTransport();
    t.bridge = { enabled: true, checkout };
    t.bridgeSetupPhase = "needs_macos_permission";
    t.bridgeSetupMacosAdhocSigned = true;
    await settings(t);
    expect(actions(t)).toEqual(["status"]);
    expect(phase()).toBe("needs_macos_permission");
    expect(help("macos-permission")?.getAttribute("data-macos-permission-mode")).toBe("full-disk-access");
    expect(setupText()).toContain("ad-hoc signed");
    expect(setupText()).toContain("Grant Full Disk Access to OAH instead");
    expect(help("macos-permission")?.textContent).toContain("Cmd + Q");
    expect(help("macos-permission")?.textContent).toContain("OAH.app");
    expect(openSettingsButton()?.textContent).toBe("Open Full Disk Access");
    expect(openSettingsButton()?.getAttribute("data-open-macos-settings")).toBe("full_disk_access");
    expect(restartButton()?.textContent).toBe("Restart OAH");
    expect(commandCode()?.textContent).toBe(fullDiskAccessCommand);
    expect(setupBox()?.textContent ?? "").not.toMatch(/approved|Ready\./);

    await click(openSettingsButton()!);
    await click(restartButton()!);
    expect(t.bridgeMacosSettingsRequests).toEqual([{ pane: "full_disk_access" }]);
    expect(t.appRestartRequests).toBe(1);

    // Korean copy renders cleanly for ad-hoc Full Disk Access flow.
    await choose("ko");
    expect(setupText()).toContain("전체 디스크 접근 권한을 허용하고");
    expect(openSettingsButton()?.textContent).toBe("전체 디스크 접근 권한 열기");
    expect(restartButton()?.textContent).toBe("OAH 재시작");
    expect(help("macos-permission")?.textContent).toContain("Cmd + Q");
    expect(help("macos-permission")?.textContent).toContain("OAH.app");
    expect(commandCode()?.textContent).toBe(fullDiskAccessCommand);
  });

  it("shows IPC errors from opening System Settings or restarting OAH without dropping the setup guidance", async () => {
    const t = createFakeTransport();
    t.bridge = { enabled: true, checkout };
    t.bridgeSetupPhase = "needs_macos_permission";
    t.bridgeSetupMacosAdhocSigned = true;
    t.override.bridgeOpenMacosSettings = async () => {
      throw { code: "OAH_BRIDGE_MACOS_SETTINGS_OPEN", message: "OAH could not open macOS System Settings.", hint: "Run the Terminal command shown below instead." };
    };
    t.override.appRestart = async () => {
      throw { code: "OAH_APP_CLOSE_BUSY", message: "A project operation is still applying changes.", hint: null };
    };
    await settings(t);
    await click(openSettingsButton()!);
    expect(help("macos-permission")?.querySelector('[role="alert"]')?.textContent).toContain("OAH_BRIDGE_MACOS_SETTINGS_OPEN");
    await click(restartButton()!);
    expect(help("macos-permission")?.querySelector('[role="alert"]')?.textContent).toContain("OAH_APP_CLOSE_BUSY");
    expect(phase()).toBe("needs_macos_permission");
  });

  it("retries a missing macOS permission found while preparing with prepare, keeping the one automatic check", async () => {
    const t = await settings();
    script(t, { prepare: ["needs_macos_permission", "chrome_approval_required"], check: ["ready"] });
    await click(toggle());
    expect(actions(t)).toEqual(["prepare"]);
    expect(phase()).toBe("needs_macos_permission");
    expect(setupButton()?.textContent).toBe("Set up Chrome again");
    expect(setupButton()?.getAttribute("data-setup-action")).toBe("prepare");
    await click(setupButton()!);
    expect(actions(t)).toEqual(["prepare", "prepare", "check"]);
    expect(phase()).toBe("ready");
  });

  it("stops the watch when a status read finds the macOS permission missing", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const t = await settings();
    script(t, { prepare: ["needs_chrome_debugging"], status: ["needs_macos_permission"] });
    await click(toggle());
    await wait();
    expect(actions(t)).toEqual(["prepare", "status"]);
    expect(phase()).toBe("needs_macos_permission");
    expect(setupBox()?.getAttribute("data-setup-watching")).toBeNull();
    await wait(10_000);
    expect(actions(t)).toEqual(["prepare", "status"]);
    expect(setupButton()?.getAttribute("data-setup-action")).toBe("status");
  });

  it("says an unreachable Chrome endpoint is unreachable and repeats the step that found it", async () => {
    const t = createFakeTransport();
    t.bridge = { enabled: true, checkout };
    t.bridgeSetupPhase = "chrome_approval_required";
    await settings(t);
    expect(help("devtools")?.textContent).toContain("Allowing another DevTools client in Chrome does not allow this OAH connection.");
    script(t, { check: ["chrome_debugging_unavailable", "ready"], status: ["chrome_debugging_unavailable"] });
    await click(button("Request Chrome access"));
    expect(phase()).toBe("chrome_debugging_unavailable");
    expect(setupText()).toContain("could not reach or read it");
    expect(setupText()).toContain("Windows Controlled Folder Access");
    expect(setupText()).toContain("Linux sandbox/file permissions");
    expect(setupText()).toContain("restart Chrome completely");
    // macOS-only Full Disk Access and Cmd+Q controls never appear on non-macOS phases.
    expect(help("macos-permission")).toBeNull();
    expect(openSettingsButton()).toBeNull();
    expect(restartButton()).toBeNull();
    expect(help("devtools")?.textContent).toContain("does not allow this OAH connection");
    expect(help("devtools")?.textContent).toContain("needs no browser extension, Node.js or separate DevTools server");
    expect(setupButton()?.textContent).toBe("Try the connection again");
    expect(setupButton()?.getAttribute("data-setup-action")).toBe("check");
    await click(setupButton()!);
    expect(actions(t)).toEqual(["status", "check", "check"]);
    expect(phase()).toBe("ready");
    expect(help("devtools")).toBeNull();
  });

  it("only reads the status again when a status read found the endpoint unreachable", async () => {
    const t = createFakeTransport();
    t.bridge = { enabled: true, checkout };
    t.bridgeSetupPhase = "chrome_debugging_unavailable";
    await settings(t);
    expect(setupButton()?.textContent).toBe("Check again");
    expect(setupButton()?.getAttribute("data-setup-action")).toBe("status");
    t.bridgeSetupPhase = "chrome_approval_required";
    await click(setupButton()!);
    expect(actions(t)).toEqual(["status", "status"]);
    expect(phase()).toBe("chrome_approval_required");
  });

  it("shows the macOS permission, automatic Full Disk Access fallback, and unreachable endpoint in Korean", async () => {
    const t = createFakeTransport();
    t.bridge = { enabled: true, checkout };
    t.bridgeSetupPhase = "needs_macos_permission";
    t.bridgeSetupMacosAdhocSigned = false;
    await settings(t);
    await choose("ko");
    expect(setupText()).toContain("시스템 설정 → 개인정보 보호 및 보안 → 파일 및 폴더");
    expect(setupText()).toContain("전체 디스크 접근 권한");
    expect(openSettingsButton()?.textContent).toBe("파일 및 폴더 설정 열기");
    expect(commandCode()?.textContent).toBe(command);
    expect(help("macos-permission")?.textContent).toContain("터미널에서 이 명령을 실행하세요.");
    expect(setupButton()?.textContent).toBe("다시 확인");
    // One failed recheck in Korean switches to Full Disk Access fallback.
    await click(setupButton()!);
    expect(help("macos-permission")?.getAttribute("data-macos-permission-mode")).toBe("full-disk-access");
    expect(setupText()).toContain("다시 확인한 뒤에도 macOS가 Chrome 파일 접근을 막고 있습니다");
    expect(openSettingsButton()?.textContent).toBe("전체 디스크 접근 권한 열기");
    expect(restartButton()?.textContent).toBe("OAH 재시작");
    expect(commandCode()?.textContent).toBe(fullDiskAccessCommand);
    t.bridgeSetupPhase = "chrome_debugging_unavailable";
    await click(setupButton()!);
    expect(setupText()).toContain("연결하거나 읽지 못했습니다");
    expect(setupText()).toContain("Windows 제어된 폴더 액세스");
    expect(setupText()).toContain("리눅스 샌드박스/파일 권한");
    expect(help("macos-permission")).toBeNull();
    expect(openSettingsButton()).toBeNull();
    expect(restartButton()).toBeNull();
    expect(help("devtools")?.textContent).toContain("다른 개발자 도구 클라이언트를 허용해도");
  });
});

describe("Gemini worker access on the open project's Project Settings page", () => {
  const otherProject: ProjectDto = { ...sampleProject, id: "proj-other", root: "/work/other-project" };
  const access = () => document.querySelector<HTMLElement>(".project-tools .bridge-worker-access")!;
  const accessState = () => access().getAttribute("data-worker-access");
  const accessText = () => access().querySelector(".bridge-worker-state")?.textContent ?? "";
  const accessButton = (action: "allow" | "revoke" | "status") =>
    access().querySelector<HTMLButtonElement>(`[data-worker-access-action="${action}"]`);
  const more = () => access().querySelector<HTMLDetailsElement>('details[data-more="worker-access"]')!;

  /** Opens Project Tools from the rail: the project's own Gemini permission is there, apart from the device's connection. */
  async function projectTools(transport: FakeTransport = createFakeTransport({ project: sampleProject })) {
    await mount(<App transport={transport} />);
    await click(document.querySelector<HTMLElement>('.rail-item[data-page="project-tools"]')!);
    return transport;
  }

  it("is not part of the device's Gemini connection, and with no project open nothing asks for access", async () => {
    const withProject = await settings(createFakeTransport({ project: sampleProject }));
    expect(document.querySelector(".bridge-worker-access")).toBeNull();
    expect(withProject.bridgeWorkerAccessRequests).toEqual([]);
    await unmount();
    const t = await projectTools(createFakeTransport());
    expect(document.querySelector(".bridge-worker-access")).toBeNull();
    expect(document.querySelector(".empty-state")?.textContent).toContain("Open a project to see its wiki, Impact Map and Jev settings.");
    expect(t.bridgeWorkerAccessRequests).toEqual([]);
  });

  it("reads the open project's access, allows and revokes it only on a press, and leaves the device setting alone", async () => {
    const t = await projectTools();
    // Loading only reads: nothing is allowed by default.
    expect(t.bridgeWorkerAccessRequests).toEqual([{ project_id: sampleProject.id, action: "status" }]);
    expect(t.bridgeWorkerAllowed.size).toBe(0);
    expect(accessState()).toBe("not-allowed");
    expect(accessText()).toBe("Not allowed");
    // What allowing authorizes sits beside the action; the command line and the folder wait in Details.
    expect(access().querySelector(".settings-row")?.textContent).toContain(
      "When allowed, agents OAH launches in this project may send question text to Gemini while Bridge on Gemini is on for this device.",
    );
    expect(more().open).toBe(false);
    expect(more().textContent).toContain("This grant is separate from this device's Gemini connection.");
    expect(more().textContent).toContain("No project has it until you allow it, here or with the OAH command line.");
    expect(more().querySelector("code[translate=no]")?.textContent).toBe("oah bridge run agy");
    expect(more().textContent).toContain("After setting up Chrome, you can also run oah bridge run agy from the project folder.");
    expect(accessButton("revoke")).toBeNull();
    await click(accessButton("allow")!);
    expect(t.bridgeWorkerAccessRequests.at(-1)).toEqual({ project_id: sampleProject.id, action: "allow" });
    expect(accessState()).toBe("allowed");
    expect(accessText()).toBe("Allowed");
    expect(more().textContent).toContain("Launcher: oah");
    expect(more().textContent).toContain(sampleProject.root);
    await click(accessButton("revoke")!);
    expect(t.bridgeWorkerAccessRequests.at(-1)).toEqual({ project_id: sampleProject.id, action: "revoke" });
    expect(accessState()).toBe("not-allowed");
    // The project control never touches the device-wide setting or the Chrome setup.
    expect(t.bridgeRequests).toEqual([]);
    expect(t.bridgeSetupRequests).toEqual([]);
    // The device's connection is one press away, in Settings, and opening it only reads the device setting.
    await click(access().querySelector<HTMLElement>('[data-open-device="gemini"]')!);
    expect(document.querySelector("h1")?.textContent).toBe("Settings");
    expect(document.activeElement).toBe(card());
    expect(toggle().checked).toBe(false);
    expect(t.bridgeRequests).toEqual([{ command: "bridge_get", req: {} }]);
    expect(t.bridgeWorkerAccessRequests.map((req) => req.action)).toEqual(["status", "allow", "revoke"]);
  });

  it("disables the press while a change is pending and shows the saved state when core answers otherwise", async () => {
    const t = await projectTools();
    const pending = deferred<BridgeWorkerAccessDto>();
    t.override.bridgeWorkerAccess = () => pending.promise;
    await click(accessButton("allow")!);
    expect(access().getAttribute("aria-busy")).toBe("true");
    expect(accessButton("allow")?.disabled).toBe(true);
    expect(accessText()).toBe("Allowing agents in this project…");
    await emit(() => pending.resolve({ root: sampleProject.root, allowed: false, launcher: null }));
    await flush();
    expect(accessState()).toBe("not-allowed");
    expect(access().querySelector(".bridge-worker-differs")?.textContent).toContain("The saved access differs from the one you chose.");
  });

  it("shows a refused read with a retry and keeps the controls hidden until the status is known", async () => {
    const t = createFakeTransport({ project: sampleProject });
    t.override.bridgeWorkerAccess = async () => {
      throw { code: "OAH_BRIDGE_PROJECT_STALE", message: "That project is no longer the open project.", hint: "Open it again." };
    };
    await projectTools(t);
    expect(accessState()).toBe("unknown");
    expect(accessText()).toBe("This project’s access is unknown.");
    expect(access().querySelector('[role="alert"]')?.textContent).toContain("OAH_BRIDGE_PROJECT_STALE");
    expect(access().textContent).toContain("Open it again.");
    expect(accessButton("allow")).toBeNull();
    delete t.override.bridgeWorkerAccess;
    await click(accessButton("status")!);
    expect(access().querySelector('[role="alert"]')).toBeNull();
    expect(accessState()).toBe("not-allowed");
    expect(t.bridgeWorkerAccessRequests.map((req) => req.action)).toEqual(["status", "status"]);
  });

  it("clears the status at a project change and ignores the earlier project's late answer", async () => {
    const t = createFakeTransport({ project: sampleProject });
    t.bridgeWorkerAllowed.add(sampleProject.id);
    const late = deferred<BridgeWorkerAccessDto>();
    t.override.bridgeWorkerAccess = () => late.promise;
    await projectTools(t);
    expect(accessState()).toBe("unknown");
    delete t.override.bridgeWorkerAccess;
    t.override.projectOpenDialog = async () => otherProject;
    await click(projectButton());
    expect(t.bridgeWorkerAccessRequests).toEqual([
      { project_id: sampleProject.id, action: "status" },
      { project_id: otherProject.id, action: "status" },
    ]);
    expect(accessState()).toBe("not-allowed");
    expect(more().textContent).toContain(otherProject.root);
    // The first project's answer arrives late: it changes nothing on screen.
    await emit(() => late.resolve({ root: sampleProject.root, allowed: true, launcher: "oah" }));
    await flush();
    expect(accessState()).toBe("not-allowed");
    expect(access().textContent).not.toContain(sampleProject.root + " ");
    expect(more().textContent).toContain(otherProject.root);
  });

  it("treats another project ID at the same folder as another project and reads its status again", async () => {
    const t = createFakeTransport({ project: sampleProject });
    t.bridgeWorkerAllowed.add(sampleProject.id);
    await projectTools(t);
    expect(accessState()).toBe("allowed");
    const reopened: ProjectDto = { ...sampleProject, id: "proj-reopened" };
    t.override.projectOpenDialog = async () => reopened;
    await click(projectButton());
    expect(t.bridgeWorkerAccessRequests).toEqual([
      { project_id: sampleProject.id, action: "status" },
      { project_id: reopened.id, action: "status" },
    ]);
    expect(accessState()).toBe("not-allowed");
  });

  it("drops a pending allow when the project changes before core answers", async () => {
    const t = await projectTools();
    const pending = deferred<BridgeWorkerAccessDto>();
    t.override.bridgeWorkerAccess = (req) => (req.action === "allow" ? pending.promise : Promise.resolve({ root: otherProject.root, allowed: false, launcher: null }));
    await click(accessButton("allow")!);
    t.override.projectOpenDialog = async () => otherProject;
    await click(projectButton());
    expect(t.bridgeWorkerAccessRequests.at(-1)).toEqual({ project_id: otherProject.id, action: "status" });
    await emit(() => pending.resolve({ root: sampleProject.root, allowed: true, launcher: "oah" }));
    await flush();
    expect(accessState()).toBe("not-allowed");
    expect(accessButton("allow")?.disabled).toBe(false);
  });

  it("shows the project access controls in Korean", async () => {
    const t = createFakeTransport({ project: sampleProject });
    t.override.settingsGet = async () => ({ ...sampleSettings, ui: { theme: "light", quick_start_dismissed: true, language: "ko" } });
    await projectTools(t);
    expect(access().querySelector("h3")?.textContent).toBe("에이전트의 Gemini 사용");
    expect(access().querySelector(".settings-row-label")?.textContent).toBe("이 프로젝트에서 OAH가 실행하는 에이전트");
    expect(accessText()).toBe("허용 안 됨");
    expect(access().textContent).toContain("허용하면 이 기기에서 Bridge on Gemini 연동이 켜져 있는 동안");
    expect(more().querySelector("summary")?.textContent).toBe("상세보기");
    expect(more().textContent).toContain("이 기기의 Gemini 연결과 따로입니다.");
    expect(more().textContent).toContain("여기서나 OAH 명령줄에서");
    expect(more().textContent).toContain("oah bridge run agy");
    expect(accessButton("allow")?.textContent).toBe("이 프로젝트에 허용");
    await click(accessButton("allow")!);
    expect(accessText()).toBe("허용됨");
    expect(accessButton("revoke")?.textContent).toBe("이 프로젝트에서 거두기");
    expect(access().querySelector('[data-open-device="gemini"]')?.textContent).toBe("이 기기의 Gemini 연결");
  });
});
