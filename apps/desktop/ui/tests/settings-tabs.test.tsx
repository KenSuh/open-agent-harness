// 한국어: 설정 탭 테스트 — 처음에는 일반 탭만 그리고 읽으며, Jev·Gemini 탭은 고를 때 처음 읽는다. 한 번 연 탭의 입력은 설정을 떠날 때까지 남고, 화살표 키로 탭을 옮기며, Jev 키 안내는 Jev 탭의 키 칸으로 데려간다.
import { afterEach, describe, expect, it } from "vitest";
import { App } from "../src/App";
import { button, click, emit, mount, settingsTab, unmount } from "./support/dom";
import { createFakeTransport, sampleProject } from "./support/fakeTransport";

afterEach(async () => {
  await unmount();
});

const tabs = () => Array.from(document.querySelectorAll<HTMLButtonElement>('[role="tab"]'));
const selected = () => tabs().find((tab) => tab.getAttribute("aria-selected") === "true")?.dataset.settingsTab;
const mounted = () => Array.from(document.querySelectorAll<HTMLElement>("[data-settings-panel][data-visited]")).map((panel) => panel.dataset.settingsPanel);
const visible = () => Array.from(document.querySelectorAll<HTMLElement>("[data-settings-panel]")).filter((panel) => !panel.hidden).map((panel) => panel.dataset.settingsPanel);
const keyField = () => document.getElementById("jev-api-key") as HTMLInputElement | null;
const rail = (page: string) => click(document.querySelector<HTMLElement>(`.rail-item[data-page="${page}"]`)!);

async function typeKey(text: string) {
  const input = keyField()!;
  await emit(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, text);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

async function key(target: HTMLElement, name: string) {
  await emit(() => target.dispatchEvent(new KeyboardEvent("keydown", { key: name, bubbles: true, cancelable: true })));
}

describe("Settings tabs", () => {
  it("opens on General and reads nothing for the Jev or Gemini tabs until they are chosen", async () => {
    const t = createFakeTransport({ project: sampleProject });
    await mount(<App transport={t} />);
    await click(button("Settings"));
    expect(tabs().map((tab) => tab.textContent)).toEqual(["General", "Jev", "Gemini connection"]);
    expect(document.querySelector('[role="tablist"]')?.getAttribute("aria-label")).toBe("Settings");
    expect(selected()).toBe("general");
    expect(mounted()).toEqual(["general"]);
    expect(document.getElementById("settings-panel-jev")?.childElementCount).toBe(0);
    expect(document.getElementById("settings-panel-gemini")?.childElementCount).toBe(0);
    expect(document.getElementById("ui-language")).not.toBeNull();
    expect(document.getElementById("ui-theme")).not.toBeNull();
    expect(t.bridgeRequests).toEqual([]);
    expect(t.deviceJevRequests).toEqual([]);
    expect(t.jevRequests).toEqual([]);
    await settingsTab("gemini");
    expect(t.bridgeRequests).toEqual([{ command: "bridge_get", req: {} }]);
    expect(t.deviceJevRequests).toEqual([]);
    await settingsTab("jev");
    expect(t.deviceJevRequests.length).toBeGreaterThan(0);
    expect(mounted()).toEqual(["general", "jev", "gemini"]);
    expect(visible()).toEqual(["jev"]);
    // A tab once read is not read again by looking at it again.
    await settingsTab("gemini");
    expect(t.bridgeRequests).toHaveLength(1);
  });

  it("keeps a key being typed while another tab is looked at, and drops it when Settings is left", async () => {
    await mount(<App transport={createFakeTransport({ project: sampleProject })} />);
    await click(button("Settings"));
    await settingsTab("jev");
    await typeKey("draft-key");
    await settingsTab("general");
    await settingsTab("jev");
    expect(keyField()?.value).toBe("draft-key");
    await rail("home");
    await rail("settings");
    // Settings comes back on the tab it was left on, read afresh.
    expect(selected()).toBe("jev");
    expect(mounted()).toEqual(["jev"]);
    expect(keyField()?.value).toBe("");
  });

  it("moves between tabs with the arrow, Home and End keys, keeping one tab in the Tab order", async () => {
    await mount(<App transport={createFakeTransport({ project: sampleProject })} />);
    await click(button("Settings"));
    const [general, jev, gemini] = tabs();
    general!.focus();
    await key(general!, "ArrowRight");
    expect(selected()).toBe("jev");
    expect(document.activeElement).toBe(jev);
    await key(jev!, "End");
    expect(selected()).toBe("gemini");
    expect(document.activeElement).toBe(gemini);
    await key(gemini!, "ArrowRight");
    expect(selected()).toBe("general");
    await key(general!, "ArrowLeft");
    expect(selected()).toBe("gemini");
    await key(gemini!, "Home");
    expect(selected()).toBe("general");
    expect(tabs().map((tab) => tab.tabIndex)).toEqual([0, -1, -1]);
    // Every tab controls a real panel, even one not opened yet; an unopened panel is empty and hidden.
    for (const tab of tabs()) {
      const panel = document.getElementById(tab.getAttribute("aria-controls")!);
      expect(panel?.getAttribute("role")).toBe("tabpanel");
      expect(panel?.getAttribute("aria-labelledby")).toBe(tab.id);
    }
  });

  it("takes the person from the Jev card to the key on the Jev tab", async () => {
    await mount(<App transport={createFakeTransport({ project: sampleProject })} />);
    await rail("project-tools");
    await click(button("Manage Jev on this device"));
    await click(button("Manage Jev API key in Settings"));
    expect(document.querySelector("h1")?.textContent).toBe("Settings");
    expect(selected()).toBe("jev");
    expect(document.activeElement).toBe(document.getElementById("jev-key-title")?.closest("section"));
  });
});
