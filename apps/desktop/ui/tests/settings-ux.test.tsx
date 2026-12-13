// 한국어: 설정 화면 정리 회귀 테스트 — 동작마다 버튼이 한 곳에만 있는지, 업데이트 알림이 하나뿐인 설치 버튼으로 가는지, 기기와 프로젝트 화면이 서로를 가리키는지, 화면을 열 때 읽기만 하는지, Jev 승인 요약의 상태(읽는 중·오래된 승인·신뢰할 수 없는 승인 기록·읽지 못한 설정 파일·사용자 지정 주소·키 없음·오류·두 프로젝트)와 상세보기가 접혀 있는지, 다시 확인이 두 권한 요약을 다시 읽되 진행 중인 변경과 프로젝트 구분을 지키는지, 숨겨 둔 화면이 권한을 읽지 않는지를 가짜 전송 계층으로만 본다.
import { act } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { App } from "../src/App";
import type { BridgeWorkerAccessDto } from "../src/bridgeContract";
import type { JevDeviceReply, JevReply } from "../src/jevContract";
import { button, click, emit, flush, mount, projectButton, settingsTab, unmount } from "./support/dom";
import {
  createFakeTransport,
  deferred,
  sampleImportReply,
  sampleJevReply,
  sampleProject,
  sampleProjectTools,
  sampleSettings,
  sampleWiki,
  type FakeTransport,
} from "./support/fakeTransport";

afterEach(async () => {
  await unmount();
});

const secondProject = { ...sampleProject, id: "second-project", root: "/example/second" };
const folder = (root: string) => root.split(/[\\/]/).filter(Boolean).at(-1);
const rail = (page: string) => click(document.querySelector<HTMLElement>(`.rail-item[data-page="${page}"]`)!);
const buttonsNamed = (text: string) => Array.from(document.querySelectorAll("button")).filter((node) => node.textContent?.trim() === text);
const versionLines = () => Array.from(document.querySelectorAll("p")).filter((node) => /^Version \S+ · /.test(node.textContent ?? ""));
const shown = (node: Element) => node.closest("[hidden]") === null;
const korean = (t: FakeTransport) => {
  t.override.settingsGet = async () => ({ ...sampleSettings, ui: { theme: "dark", quick_start_dismissed: true, language: "ko" } });
};

/** Lets the window's startup update check, queued behind a zero timer, run and answer. */
async function startupCheck() {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
  await flush();
}

describe("App Settings General: one home for preferences, the version and updates", () => {
  it("groups language and theme, shows the version once and keeps the explicit CLI install, with no copy in the shell", async () => {
    const t = createFakeTransport();
    await mount(<App transport={t} />);
    // Outside Settings the footer is the version's one place, and the title bar has no theme control.
    expect(document.querySelector(".titlebar select")).toBeNull();
    expect(versionLines()).toHaveLength(1);
    await rail("settings");
    // Settings' title stands alone: a crumb of its own name would only repeat it.
    expect(document.querySelector("section.page .crumb")).toBeNull();
    const general = document.querySelector<HTMLElement>('[data-settings-panel="general"]')!;
    // The terminal command comes before the version, so a short window still shows its action.
    expect(Array.from(general.querySelectorAll("h2")).map((node) => node.textContent)).toEqual(["Preferences", "Terminal command", "Version and updates"]);
    const preferences = general.querySelector<HTMLElement>(".preferences-settings")!;
    expect(Array.from(preferences.querySelectorAll("[data-row]")).map((row) => row.getAttribute("data-row"))).toEqual(["language", "theme"]);
    expect(preferences.querySelector('[data-row="language"] select')?.id).toBe("ui-language");
    expect(preferences.querySelector('[data-row="theme"] select')?.id).toBe("ui-theme");
    expect(preferences.querySelector<HTMLDetailsElement>('[data-row="language"] details')!.open).toBe(false);
    // On Settings the version is in the update area only.
    expect(versionLines()).toHaveLength(1);
    expect(versionLines()[0]!.closest(".version-settings")).not.toBeNull();
    expect(buttonsNamed("Check for app updates")).toHaveLength(1);
    expect(general.querySelector("[data-cli-path-install]")?.textContent).toBe("Install 'oah' CLI to PATH");
    // Opening General wrote, installed and checked nothing.
    expect(t.settingsEdits).toEqual([]);
    expect(t.cliPathRequests.every((request) => request.command === "cli_path_status")).toBe(true);
  });

  it("announces an offered update outside Settings and takes it to the one install button, installing nothing on the way", async () => {
    const t = createFakeTransport();
    t.override.checkAppUpdate = async () => ({ version: "1.3.0" });
    const install = vi.fn(async (): Promise<void> => {});
    t.override.installAppUpdate = install;
    await mount(<App transport={t} />);
    await startupCheck();
    const notice = document.querySelector<HTMLButtonElement>(".app-update-notice button")!;
    expect(notice.textContent).toBe("OAH v1.3.0 is available");
    // It comes first in the rail, so a short window that cuts the rail off still shows it.
    expect(document.querySelector(".rail-column")?.firstElementChild?.classList.contains("app-update-notice")).toBe(true);
    expect(notice.type).toBe("button");
    expect(buttonsNamed("Install and restart")).toHaveLength(0);
    await click(notice);
    expect(document.querySelector("h1")?.textContent).toBe("Settings");
    expect(document.getElementById("settings-tab-general")?.getAttribute("aria-selected")).toBe("true");
    const installButton = document.getElementById("app-update-install") as HTMLButtonElement;
    expect(buttonsNamed("Install and restart")).toEqual([installButton]);
    expect(document.activeElement).toBe(installButton);
    // From another tab the notice brings the same button back into view.
    await settingsTab("gemini");
    await click(document.querySelector<HTMLElement>(".app-update-notice button")!);
    expect(document.activeElement).toBe(document.getElementById("app-update-install"));
    expect(install).not.toHaveBeenCalled();
    await click(document.getElementById("app-update-install")!);
    expect(install).toHaveBeenCalledExactlyOnceWith("1.3.0");
  });

  it("shows no notice while no update is offered, and says an offer in Korean", async () => {
    const quiet = createFakeTransport();
    await mount(<App transport={quiet} />);
    await startupCheck();
    expect(document.querySelector(".app-update-notice button")).toBeNull();
    await unmount();
    const t = createFakeTransport();
    korean(t);
    t.override.checkAppUpdate = async () => ({ version: "1.3.0" });
    await mount(<App transport={t} />);
    await startupCheck();
    expect(document.querySelector(".app-update-notice button")?.textContent).toBe("OAH v1.3.0을 설치할 수 있습니다");
  });
});

describe("Opening the settings pages only reads", () => {
  it("General, Jev, Gemini connection and Project Settings send reads only and grant, write, install or download nothing", async () => {
    const t = createFakeTransport({ project: sampleProject });
    await mount(<App transport={t} />);
    await rail("settings");
    await settingsTab("jev");
    await settingsTab("gemini");
    await rail("project-tools");
    expect(t.settingsEdits).toEqual([]);
    expect(t.cliPathRequests.length).toBeGreaterThan(0);
    expect(t.cliPathRequests.every((request) => request.command === "cli_path_status")).toBe(true);
    expect(t.deviceJevRequests.length).toBeGreaterThan(0);
    expect(t.deviceJevRequests.map((request) => request.kind).every((kind) => kind === "key-state" || kind === "auto-status")).toBe(true);
    expect(t.jevRequests).toEqual([{ project_id: sampleProject.id, input: { kind: "status" } }]);
    expect(t.bridgeRequests).toEqual([{ command: "bridge_get", req: {} }]);
    expect(t.bridgeSetupRequests).toEqual([]);
    expect(t.bridgeWorkerAccessRequests).toEqual([{ project_id: sampleProject.id, action: "status" }]);
  });
});

describe("Project Settings: the project's Jev and its Gemini worker access", () => {
  it("names the project, shows Jev and the Gemini worker access with one owner per action, and repeats no preparation", async () => {
    const t = createFakeTransport({ project: sampleProject });
    await mount(<App transport={t} />);
    await rail("project-tools");
    expect(document.getElementById("project-tools-title")?.textContent).toBe(`Settings for ${folder(sampleProject.root)}`);
    // One visible heading, the page's own name as in the rail; the crumb names the project, and so does the part's heading for assistive technology.
    expect(document.getElementById("page-title")?.textContent).toBe("Project Settings");
    expect(document.getElementById("project-tools-title")?.classList.contains("visually-hidden")).toBe(true);
    expect(document.querySelector("section.page .crumb")?.textContent).toBe(`${folder(sampleProject.root)} · Project Settings`);
    // A healthy setting is said once, by its chip, and Details holds no step that names another control.
    expect(document.querySelector('[data-row="config"] .tool-status')).toBeNull();
    expect(document.querySelector('[data-more="jev"] .tool-next')).toBeNull();
    expect(document.querySelector(".project-prep")).toBeNull();
    expect(document.querySelector(".tool-summary")).toBeNull();
    const parts = Array.from(document.querySelectorAll<HTMLElement>(".project-tools .tool-card, .project-tools .bridge-worker-access")).filter(shown);
    expect(parts.map((node) => node.getAttribute("data-tool") ?? "gemini-access")).toEqual(["jev", "gemini-access"]);
    for (const name of ["Check Again", "Edit Jev Settings", "Review Jev Approvals", "Allow for this project"]) expect(buttonsNamed(name), name).toHaveLength(1);
    const details = Array.from(document.querySelectorAll<HTMLDetailsElement>(".project-tools details.tool-more")).filter(shown);
    expect(details.map((node) => node.getAttribute("data-more"))).toEqual(["jev", "worker-access"]);
    expect(details.every((node) => !node.open)).toBe(true);
    // The consent for allowing is announced with the button that allows.
    const allow = buttonsNamed("Allow for this project")[0]!;
    expect(document.getElementById(allow.getAttribute("aria-describedby")!)?.textContent).toContain("may send question text to Gemini");
  });

  it("says why a Jev setting cannot run and how to fix it in its row", async () => {
    const t = createFakeTransport({ project: sampleProject });
    const fix = 'Under [rerank] in .oah/config.toml, set provider = "typesafe", or set enabled = false. Then check again.';
    t.override.projectToolsStatus = async ({ project_id }) => ({
      project_id,
      tools: sampleProjectTools.tools.map((card) => (card.id === "jev"
        ? { ...card, state: "unknown-provider", status: "Jev is switched on with a provider OAH does not know, so it does not run.", reason: 'provider is set to "other".', next_step: fix }
        : card)),
    });
    await mount(<App transport={t} />);
    await rail("project-tools");
    const row = document.querySelector<HTMLElement>('[data-row="config"]')!;
    expect(row.querySelector(".status-chip")?.textContent).toBe("Needs attention");
    expect(row.querySelector(".tool-status")?.textContent).toBe("Jev is switched on with a provider OAH does not know, so it does not run.");
    expect(row.querySelector(".tool-reason")?.textContent).toBe('provider is set to "other".');
    expect(row.querySelector(".tool-next")?.textContent).toBe(`Next step: ${fix}`);
    expect(document.querySelector('[data-more="jev"] .tool-next')).toBeNull();
  });

  it("shows the project settings in Korean", async () => {
    const t = createFakeTransport({ project: sampleProject });
    korean(t);
    await mount(<App transport={t} />);
    await rail("project-tools");
    expect(document.getElementById("project-tools-title")?.textContent).toBe(`${folder(sampleProject.root)} 설정`);
    expect(document.getElementById("page-title")?.textContent).toBe("프로젝트 설정");
    expect(buttonsNamed("Jev 승인 검토")).toHaveLength(1);
    expect(document.querySelector('[data-row="config"] .settings-row-label')?.textContent).toBe("이 프로젝트 설정 켜짐");
    expect(document.querySelector('[data-row="approvals"] .settings-row-label')?.textContent).toBe("이 기기의 승인 4개 중 0개 승인");
    expect(document.querySelector(".project-tools .bridge-worker-access h3")?.textContent).toBe("에이전트의 Gemini 사용");
    expect(Array.from(document.querySelectorAll(".project-tools details.tool-more > summary")).filter(shown).map((node) => node.textContent)).toEqual(["상세보기", "상세보기"]);
  });
});

describe("Project Settings: this device's Jev approvals for the project", () => {
  const approvals = () => document.querySelector<HTMLElement>('.project-tools [data-row="approvals"]')!;
  const chip = () => approvals().querySelector(".status-chip")?.textContent ?? null;
  const detail = () => approvals().querySelector(".settings-row-detail")?.textContent ?? null;
  const keyLink = () => approvals().querySelector<HTMLElement>('[data-open-device="jev"]');
  const withStatus = (t: FakeTransport, change: Partial<JevReply>) => {
    t.override.projectJevAction = async (req) =>
      req.input.kind === "status"
        ? ({ ...sampleJevReply(req.project_id, "status"), ...change } as JevReply)
        : sampleJevReply(req.project_id, req.input.kind, req.input);
  };
  const keyPresent = (t: FakeTransport) => {
    t.override.deviceJevAction = async (input) => {
      const { project_id: _unused, ...reply } = sampleJevReply("", input.kind);
      return { ...reply, action: input.kind, ...(input.kind === "key-state" ? { key_state: { device: "present", environment: false } } : {}) } as JevDeviceReply;
    };
  };
  async function open(t: FakeTransport) {
    await mount(<App transport={t} />);
    await rail("project-tools");
  }

  it("names what is approved and what is missing, and links to this device's key", async () => {
    const t = createFakeTransport({ project: sampleProject });
    await open(t);
    expect(approvals().getAttribute("data-approvals")).toBe("0");
    expect(chip()).toBe("0 of 4 approved");
    expect(detail()).toBe("No feature is approved on this device yet. Review what this project sends, then approve it. No key is stored on this device.");
    await click(keyLink()!);
    expect(document.querySelector("h1")?.textContent).toBe("Settings");
    expect(document.getElementById("settings-tab-jev")?.getAttribute("aria-selected")).toBe("true");
    expect(document.getElementById("jev-key-title")).not.toBeNull();
    expect(t.jevRequests.map((request) => request.input.kind)).toEqual(["status"]);
  });

  it("tells approved and in-use features apart from the project's own setting", async () => {
    const t = createFakeTransport({ project: sampleProject });
    withStatus(t, { consent: "enabled", scopes: [{ scope: "impact", state: "granted" }], active_scopes: ["impact"] });
    keyPresent(t);
    await open(t);
    expect(chip()).toBe("1 of 4 approved");
    expect(approvals().querySelector(".status-chip")?.getAttribute("data-tone")).toBe("ok");
    expect(detail()).toBe("Approved: Impact Map ordering. In use now: Impact Map ordering.");
    expect(keyLink()).toBeNull();
    await unmount();
    // Approved on this device, but the project's settings turn Jev off: the approval waits.
    const off = createFakeTransport({ project: sampleProject });
    off.override.projectToolsStatus = async ({ project_id }) => ({
      project_id,
      tools: sampleProjectTools.tools.map((card) => (card.id === "jev" ? { ...card, state: "off", status: "Jev is off for this project." } : card)),
    });
    withStatus(off, { consent: "enabled", scopes: [{ scope: "skills", state: "granted" }] });
    keyPresent(off);
    await open(off);
    expect(document.querySelector('[data-row="config"] .status-chip')?.textContent).toBe("Off");
    expect(chip()).toBe("1 of 4 approved");
    expect(detail()).toBe("Approved: Skill ordering. Jev is off in this project's settings, so approved features wait until it is on.");
  });

  it("says this device's key state is unknown, never that no key is stored, when the key read fails, is malformed or is refused", async () => {
    const answers: Record<string, () => Promise<JevDeviceReply>> = {
      failed: async () => {
        throw { code: "FAKE_KEY_STORE", message: "The key store did not answer.", hint: null };
      },
      malformed: async () => ({ action: "key-state", ok: true, status: "ok", key_state: { device: "maybe" } }) as unknown as JevDeviceReply,
      refused: async () => ({ action: "key-state", ok: false, status: "error" }) as JevDeviceReply,
    };
    for (const [name, answer] of Object.entries(answers)) {
      const t = createFakeTransport({ project: sampleProject });
      t.override.deviceJevAction = async (input) => {
        if (input.kind === "key-state") return answer();
        const { project_id: _unused, ...reply } = sampleJevReply("", input.kind);
        return { ...reply, action: input.kind } as JevDeviceReply;
      };
      await open(t);
      expect(chip(), name).toBe("0 of 4 approved");
      expect(detail(), name).toBe("No feature is approved on this device yet. Review what this project sends, then approve it. This device's key state is unknown.");
      // The way to see and fix the key stays: Settings reads it again there.
      expect(keyLink(), name).not.toBeNull();
      await unmount();
    }
  });

  it("asks for a new review of a stale approval and blocks a custom destination", async () => {
    const stale = createFakeTransport({ project: sampleProject });
    withStatus(stale, { consent: "consent-stale", scopes: [{ scope: "model", state: "consent-stale" }] });
    await open(stale);
    expect(chip()).toBe("Needs attention");
    expect(detail()).toBe("Model choice changed since approval. Review and approve again to use them. No key is stored on this device.");
    await unmount();
    const custom = createFakeTransport({ project: sampleProject });
    withStatus(custom, { destination: { kind: "custom", url: "https://example.test/v1", model: "m" } });
    await open(custom);
    expect(approvals().getAttribute("data-approvals")).toBe("blocked");
    expect(chip()).toBe("Unavailable");
    expect(detail()).toBe("This project names its own destination. A key stored on this device is never sent there, so Jev stays blocked for it here.");
    expect(keyLink()).toBeNull();
    expect(custom.jevRequests.map((request) => request.input.kind)).toEqual(["status"]);
  });

  it("SETUX-C1: warns that the saved approval cannot be trusted before any approval count", async () => {
    // A trusted official destination, a stored key, and an approval record core cannot trust: no clean count, no review prompt.
    const untrusted = createFakeTransport({ project: sampleProject });
    withStatus(untrusted, { consent: "device-state", scopes: [] });
    keyPresent(untrusted);
    await open(untrusted);
    expect(approvals().getAttribute("data-approvals")).toBe("blocked");
    expect(chip()).toBe("Needs attention");
    expect(approvals().querySelector(".status-chip")?.getAttribute("data-tone")).toBe("warn");
    expect(detail()).toBe("The saved approval on this device cannot be trusted, so nothing is sent. Check the device's OAH state folder.");
    expect(detail()).not.toContain("approve");
    // The guarded controls stay where they were, and opening the page only read.
    expect(buttonsNamed("Review Jev Approvals")).toHaveLength(1);
    expect(untrusted.jevRequests.map((request) => request.input.kind)).toEqual(["status"]);
    await unmount();
    // A stale approval word with no stale feature listed is never a clean count either.
    const stale = createFakeTransport({ project: sampleProject });
    withStatus(stale, { consent: "consent-stale", scopes: [] });
    keyPresent(stale);
    await open(stale);
    expect(chip()).toBe("Needs attention");
    expect(detail()).toBe("What Jev would send changed since you approved it. Review and approve again.");
    await unmount();
    const ko = createFakeTransport({ project: sampleProject });
    korean(ko);
    withStatus(ko, { consent: "device-state", scopes: [] });
    keyPresent(ko);
    await open(ko);
    expect(chip()).toBe("확인 필요");
    expect(detail()).toBe("이 기기에 저장된 승인 정보를 신뢰할 수 없어 아무것도 보내지 않습니다. 이 기기의 OAH 상태 폴더를 확인하세요.");
  });

  it("SETUX-C2: names the unreadable settings file, and keeps the destination text for a refused destination only", async () => {
    const refused = { kind: "refused", url: "", model: "" } as unknown as JevReply["destination"];
    const cases: [string, Partial<JevReply>, string][] = [
      ["config-invalid", { ok: false, status: "config-invalid", destination: refused }, "This project's settings file could not be read, so Jev stays blocked for it here."],
      ["destination", { ok: false, status: "destination", destination: refused }, "This project's destination cannot be used, so Jev stays blocked for it here."],
      ["other", { ok: false, status: "error", destination: undefined }, "Jev stays blocked for this project here (error)."],
      // A word that names an inherited property is still a word without text here.
      ["inherited", { ok: false, status: "constructor", destination: undefined }, "Jev stays blocked for this project here (constructor)."],
    ];
    for (const [name, change, text] of cases) {
      const t = createFakeTransport({ project: sampleProject });
      withStatus(t, change);
      await open(t);
      expect(approvals().getAttribute("data-approvals"), name).toBe("blocked");
      expect(chip(), name).toBe("Unavailable");
      expect(detail(), name).toBe(text);
      expect(t.jevRequests.map((request) => request.input.kind), name).toEqual(["status"]);
      await unmount();
    }
    const ko = createFakeTransport({ project: sampleProject });
    korean(ko);
    withStatus(ko, { ok: false, status: "config-invalid", destination: refused });
    await open(ko);
    expect(chip()).toBe("쓸 수 없음");
    expect(detail()).toBe("이 프로젝트의 설정 파일을 읽지 못해, 여기서는 이 프로젝트의 Jev가 계속 차단됩니다.");
  });

  it("says a read error briefly with its own retry, which only reads", async () => {
    const t = createFakeTransport({ project: sampleProject });
    let fail = true;
    t.override.projectJevAction = async (req) => {
      if (fail && req.input.kind === "status") {
        fail = false;
        throw { code: "FAKE_DOWN", message: "The core did not answer.", hint: null };
      }
      return sampleJevReply(req.project_id, req.input.kind, req.input);
    };
    await open(t);
    expect(approvals().getAttribute("data-approvals")).toBe("error");
    expect(approvals().querySelector('[role="alert"]')?.textContent).toBe("The core did not answer.");
    expect(chip()).toBeNull();
    await click(Array.from(approvals().querySelectorAll("button")).find((node) => node.textContent === "Read Jev Settings Again")!);
    expect(t.jevRequests.map((request) => request.input.kind)).toEqual(["status", "status"]);
    expect(chip()).toBe("0 of 4 approved");
  });

  it("shows nothing actionable while it reads, and drops the earlier project's answer after a switch", async () => {
    const t = createFakeTransport({ project: sampleProject });
    const late = deferred<JevReply>();
    t.override.projectJevAction = (req) =>
      req.project_id === sampleProject.id && req.input.kind === "status"
        ? late.promise
        : Promise.resolve(req.input.kind === "status"
          ? ({ ...sampleJevReply(req.project_id, "status"), consent: "enabled", scopes: [{ scope: "skills", state: "granted" }] } as JevReply)
          : sampleJevReply(req.project_id, req.input.kind, req.input));
    await open(t);
    expect(approvals().getAttribute("data-approvals")).toBe("loading");
    expect(detail()).toBe("Reading Jev settings for this project…");
    expect(chip()).toBeNull();
    t.override.projectOpenDialog = async () => secondProject;
    await click(projectButton());
    expect(approvals().getAttribute("data-project")).toBe(secondProject.id);
    expect(chip()).toBe("1 of 4 approved");
    // The first project's answer arrives late with approvals of its own: nothing of it is shown.
    await emit(() => late.resolve({
      ...sampleJevReply(sampleProject.id, "status"), consent: "enabled", scopes: [{ scope: "impact", state: "granted" }, { scope: "model", state: "granted" }],
    } as JevReply));
    expect(approvals().getAttribute("data-project")).toBe(secondProject.id);
    expect(chip()).toBe("1 of 4 approved");
    expect(detail()).toContain("Approved: Skill ordering.");
    expect(detail()).not.toContain("Impact Map ordering");
  });

  it("leaves the state to the open Jev controls and reads it again when they close", async () => {
    const t = createFakeTransport({ project: sampleProject });
    await open(t);
    expect(chip()).toBe("0 of 4 approved");
    await click(button("Review Jev Approvals"));
    expect(chip()).toBeNull();
    expect(detail()).toBeNull();
    const before = t.jevRequests.length;
    await click(button("Close Jev Controls"));
    expect(t.jevRequests.slice(before).map((request) => request.input.kind)).toEqual(["status"]);
    expect(chip()).toBe("0 of 4 approved");
    expect(document.activeElement).toBe(button("Review Jev Approvals"));
  });
});

describe("Project Settings: Check Again and a page kept out of sight", () => {
  const access = () => document.querySelector<HTMLElement>(".project-tools .bridge-worker-access")!;
  const accessActions = () => Array.from(access().querySelectorAll("[data-worker-access-action]")).map((node) => node.getAttribute("data-worker-access-action"));
  const approvalsChip = () => document.querySelector('.project-tools [data-row="approvals"] .status-chip')?.textContent ?? null;
  const keyReads = (t: FakeTransport) => t.deviceJevRequests.filter((request) => request.kind === "key-state").length;
  const notAllowed = (root: string): BridgeWorkerAccessDto => ({ root, allowed: false, launcher: null });
  const wikiImport = () => document.querySelector<HTMLElement>(".wiki-import")!;

  it("reads both summaries again, so grants changed with the command line show their saved state and the one action that fits", async () => {
    const t = createFakeTransport({ project: sampleProject });
    let approvedElsewhere = false;
    t.override.projectJevAction = async (req) =>
      req.input.kind === "status"
        ? ({
          ...sampleJevReply(req.project_id, "status"),
          ...(approvedElsewhere ? { consent: "enabled", scopes: [{ scope: "impact", state: "granted" }, { scope: "skills", state: "granted" }] } : {}),
        } as JevReply)
        : sampleJevReply(req.project_id, req.input.kind, req.input);
    await mount(<App transport={t} />);
    await rail("project-tools");
    expect(access().getAttribute("data-worker-access")).toBe("not-allowed");
    expect(accessActions()).toEqual(["allow"]);
    expect(approvalsChip()).toBe("0 of 4 approved");
    // Both grants change outside this window, as the OAH command line can change them.
    t.bridgeWorkerAllowed.add(sampleProject.id);
    approvedElsewhere = true;
    await click(button("Check Again"));
    expect(access().getAttribute("data-worker-access")).toBe("allowed");
    expect(accessActions()).toEqual(["revoke"]);
    expect(approvalsChip()).toBe("2 of 4 approved");
    // Checking only read: nothing was allowed, revoked or approved on the way.
    expect(t.bridgeWorkerAccessRequests.map((request) => request.action)).toEqual(["status", "status"]);
    expect(t.jevRequests.map((request) => request.input.kind)).toEqual(["status", "status"]);
    expect(keyReads(t)).toBe(2);
  });

  it("leaves an allow on its way and open Jev controls as they are, and shows the allow's own answer", async () => {
    const t = createFakeTransport({ project: sampleProject });
    const held = deferred<BridgeWorkerAccessDto>();
    t.override.bridgeWorkerAccess = (req) => (req.action === "allow" ? held.promise : Promise.resolve(notAllowed(sampleProject.root)));
    await mount(<App transport={t} />);
    await rail("project-tools");
    await click(access().querySelector<HTMLButtonElement>('[data-worker-access-action="allow"]')!);
    expect(access().querySelector(".bridge-worker-state")?.textContent).toBe("Allowing agents in this project…");
    await click(button("Review Jev Approvals"));
    const jevBefore = t.jevRequests.length;
    const keysBefore = keyReads(t);
    await click(button("Check Again"));
    // No read went out that could take the place of the allow's answer.
    expect(t.bridgeWorkerAccessRequests.map((request) => request.action)).toEqual(["status", "allow"]);
    expect(access().querySelector(".bridge-worker-state")?.textContent).toBe("Allowing agents in this project…");
    // The open controls show the approvals themselves: the summary does not read behind them.
    expect(t.jevRequests.length).toBe(jevBefore);
    expect(keyReads(t)).toBe(keysBefore);
    await emit(() => held.resolve({ root: sampleProject.root, allowed: true, launcher: "oah" }));
    expect(access().getAttribute("data-worker-access")).toBe("allowed");
    expect(access().querySelector(".bridge-worker-differs")).toBeNull();
  });

  it("drops a checked-again answer that lands after the project changed", async () => {
    const t = createFakeTransport({ project: sampleProject });
    const late = deferred<BridgeWorkerAccessDto>();
    let firstProjectReads = 0;
    t.override.bridgeWorkerAccess = (req) => {
      if (req.project_id !== sampleProject.id) return Promise.resolve(notAllowed(secondProject.root));
      firstProjectReads += 1;
      return firstProjectReads === 2 ? late.promise : Promise.resolve(notAllowed(sampleProject.root));
    };
    await mount(<App transport={t} />);
    await rail("project-tools");
    await click(button("Check Again"));
    // The check's own read is on its way.
    expect(access().getAttribute("aria-busy")).toBe("true");
    t.override.projectOpenDialog = async () => secondProject;
    await click(projectButton());
    expect(document.querySelector('.project-tools [data-row="approvals"]')?.getAttribute("data-project")).toBe(secondProject.id);
    await emit(() => late.resolve({ root: sampleProject.root, allowed: true, launcher: "oah" }));
    // The first project's late answer is not shown under the second.
    expect(access().getAttribute("data-worker-access")).toBe("not-allowed");
    expect(accessActions()).toEqual(["allow"]);
  });

  it("starts no Project Settings read from a page kept, hidden, behind another page until Project Settings is shown", async () => {
    const t = createFakeTransport({ project: sampleProject });
    t.override.projectWikiOverview = async ({ project_id }) => ({ ...sampleWiki.overviewReady, project_id });
    t.override.projectWikiImport = async (req) => {
      if (req.input.action === "scan") {
        return { project_id: req.project_id, action: "scan", folder: null, paths: ["docs/guide.md"], truncated: false, batch_limit: 24, needs_selection: false };
      }
      if (req.input.action === "options") return { project_id: req.project_id, action: "options", agents: [{ id: "claude", name: "Claude Code" }], jev: "off" };
      return sampleImportReply(req.project_id, req.input);
    };
    await mount(<App transport={t} />);
    // A document integration started on the Wiki keeps the project area mounted while another page shows.
    await rail("wiki");
    await click(Array.from(wikiImport().querySelectorAll("button")).find((node) => node.textContent?.trim() === "Find Documents")!);
    await click(wikiImport().querySelector<HTMLButtonElement>("[data-import-integrate]")!);
    const agent = wikiImport().querySelector<HTMLInputElement>('.wiki-import-agents input[type="radio"]');
    if (agent && !agent.checked) await click(agent);
    await click(wikiImport().querySelector<HTMLButtonElement>("[data-import-start]")!);
    expect(t.wikiImportRunRequests).toHaveLength(1);
    await rail("home");
    expect(document.querySelector(".page-kept")?.hasAttribute("hidden")).toBe(true);
    // Project Settings has not been on screen, so neither of its permissions was read.
    expect(t.bridgeWorkerAccessRequests).toEqual([]);
    expect(t.jevRequests).toEqual([]);
    expect(t.deviceJevRequests).toEqual([]);
    await rail("project-tools");
    expect(t.bridgeWorkerAccessRequests).toEqual([{ project_id: sampleProject.id, action: "status" }]);
    expect(t.jevRequests.map((request) => request.input.kind)).toEqual(["status"]);
  });
});

describe("Device settings stand on their own", () => {
  it("Jev on this device works with no project and says where a project's approvals live", async () => {
    const t = createFakeTransport();
    await mount(<App transport={t} />);
    await rail("settings");
    await settingsTab("jev");
    expect(document.getElementById("jev-key-title")).not.toBeNull();
    expect(document.querySelector('[data-row="jev-project"]')).toBeNull();
    expect(document.querySelector(".jev-auto-settings")?.textContent).toContain("Open a project to see which features it has approved.");
    const toggle = document.getElementById("jev-auto-toggle")!;
    expect(document.getElementById(toggle.getAttribute("aria-describedby")!)?.textContent).toBe(
      "When on, the features each project approved on this device are used while that project is open, with this device's key. Turning it on approves no feature.",
    );
    expect(t.jevRequests).toEqual([]);
  });

  it("Gemini connection says what turning it on lets agents do beside its switch and Connect, and keeps the rest in Details", async () => {
    const t = createFakeTransport();
    await mount(<App transport={t} />);
    await rail("settings");
    await settingsTab("gemini");
    const card = document.querySelector<HTMLElement>(".bridge-settings")!;
    const consent = "When on, agent sessions on this device can send question text to Gemini without asking each time. OAH may download and verify the official adapter first.";
    const toggle = card.querySelector<HTMLInputElement>('input[role="switch"]')!;
    expect(document.getElementById(toggle.getAttribute("aria-describedby")!)?.textContent).toBe(consent);
    const connect = card.querySelector<HTMLButtonElement>("[data-bridge-connect]")!;
    expect(document.getElementById(connect.getAttribute("aria-describedby")!)?.textContent).toBe(consent);
    expect(card.querySelector(".bridge-state")?.getAttribute("data-bridge-state")).toBe("off");
    const more = card.querySelector<HTMLDetailsElement>('details[data-more="bridge"]')!;
    expect(more.open).toBe(false);
    expect(more.querySelector(".bridge-notes")).not.toBeNull();
    expect(card.querySelector(".bridge-worker-access")).toBeNull();
    expect(t.bridgeSetupRequests).toEqual([]);
  });
});
