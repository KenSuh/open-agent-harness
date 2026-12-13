// 한국어: 설정(테마·빠른 시작) 동작 테스트 — settings_set 으로만 저장되는지 확인한다 (독립 테스트 전송 계층 사용).
import { afterEach, describe, expect, it, vi } from "vitest";
import { App } from "../src/App";
import { act } from "react";
import { button, click, emit, flush, mount, settingsTab, unmount } from "./support/dom";
import { createFakeTransport, deferred, sampleSettings } from "./support/fakeTransport";
import type { CliPathStatusDto } from "../src/contract";

afterEach(async () => {
  await unmount();
  vi.restoreAllMocks();
  vi.useRealTimers();
  delete (window.navigator as { languages?: readonly string[] }).languages;
});

describe("settings: theme and quick start (persisted only through settings_set)", () => {
  it("saves the theme through settings_set and applies the returned value", async () => {
    const setItem = vi.spyOn(Storage.prototype, "setItem");
    const t = createFakeTransport();
    await mount(<App transport={t} />);
    // The theme is chosen in Settings only: the title bar has no copy of it.
    expect(document.querySelector(".titlebar select")).toBeNull();
    await openSettings();
    const select = document.getElementById("ui-theme") as HTMLSelectElement;
    expect(select.closest('[data-row="theme"]')?.closest(".preferences-settings")).not.toBeNull();
    await emit(() => {
      const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")!.set!;
      setter.call(select, "dark");
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await flush();
    expect(t.settingsEdits).toEqual([[{ key: "ui.theme", value: "dark" }]]);
    expect(document.documentElement.dataset.theme).toBe("dark");
    expect(setItem).not.toHaveBeenCalled(); // no web storage persistence
  });

  it("keeps the old theme and reports the error when saving fails", async () => {
    const t = createFakeTransport();
    t.override.settingsSet = async () => {
      throw { code: "OAH_FILE_BUSY", message: "settings.toml is busy.", hint: "Try again." };
    };
    await mount(<App transport={t} />);
    await openSettings();
    const select = document.getElementById("ui-theme") as HTMLSelectElement;
    await emit(() => {
      Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")!.set!.call(select, "light");
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(document.documentElement.dataset.theme).toBe("auto");
    expect(document.querySelector(".toast-stack")?.textContent).toMatch(/OAH_FILE_BUSY/);
  });

  it("dismisses the quick-start strip through settings_set and hides it when already dismissed", async () => {
    const t = createFakeTransport();
    // Start leads with its own open action, so the strip shows on the other pages.
    await mount(<App transport={t} />);
    expect(document.querySelector(".quick-start")).toBeNull();
    await click(document.querySelector<HTMLElement>('.rail-item[data-page="explore"]')!);
    expect(document.querySelector(".quick-start")).not.toBeNull();
    await click(button("Dismiss"));
    expect(t.settingsEdits).toEqual([[{ key: "ui.quick_start_dismissed", value: true }]]);
    expect(document.querySelector(".quick-start")).toBeNull();
    await unmount();

    const t2 = createFakeTransport();
    t2.override.settingsGet = async () => sampleSettings;
    await mount(<App transport={t2} />);
    expect(document.querySelector(".quick-start")).toBeNull();
    expect(document.documentElement.dataset.theme).toBe("dark");
  });

  it("shows a settings load error with retry", async () => {
    const t = createFakeTransport();
    t.override.settingsGet = async () => {
      throw { code: "OAH_CONFIG_INVALID", message: "settings.toml is invalid.", hint: null };
    };
    await mount(<App transport={t} />);
    expect(document.querySelector('[role="alert"]')?.textContent).toMatch(/OAH_CONFIG_INVALID/);
    await openSettings();
    expect((document.getElementById("ui-theme") as HTMLSelectElement).disabled).toBe(true);
    expect((document.getElementById("ui-language") as HTMLSelectElement).disabled).toBe(true);
  });
});

const openSettings = () => click(document.querySelector<HTMLElement>('.rail-item[data-page="settings"]')!);
const cliSection = () => document.querySelector<HTMLElement>(".cli-path-settings");
const installCli = () => document.querySelector<HTMLButtonElement>("[data-cli-path-install]");
const cliStatus = () => cliSection()?.querySelector('[role="status"]')?.textContent ?? "";
const commands = (t: ReturnType<typeof createFakeTransport>) => t.cliPathRequests.map((r) => r.command);

describe("settings: the 'oah' CLI on PATH (General tab)", () => {
  it("reads only the status when General opens and offers the install button for the installable state", async () => {
    const t = createFakeTransport();
    await mount(<App transport={t} />);
    expect(t.cliPathRequests).toEqual([]); // nothing until Settings opens
    await openSettings();
    expect(t.cliPathRequests.length).toBeGreaterThan(0);
    expect(t.cliPathRequests.every((r) => r.command === "cli_path_status" && Object.keys(r.req).length === 0)).toBe(true);
    expect(cliSection()?.dataset.cliPath).toBe("not-installed");
    expect(cliSection()?.closest('[data-settings-panel="general"]')).not.toBeNull();
    const install = installCli()!;
    expect(install.textContent).toBe("Install 'oah' CLI to PATH");
    expect(install.tagName).toBe("BUTTON");
    expect(install.type).toBe("button");
    expect(install.disabled).toBe(false);
    install.focus();
    expect(document.activeElement).toBe(install); // reachable by keyboard
    expect(install.getAttribute("aria-describedby")).toBe("cli-path-state");
    // The rest of General is still there and usable.
    expect(document.getElementById("ui-theme")).not.toBeNull();
    expect(document.getElementById("ui-language")).not.toBeNull();
    expect(button("Check for app updates")).not.toBeNull();
    // Switching tabs and back reads nothing new and writes nothing.
    const reads = t.cliPathRequests.length;
    await settingsTab("jev");
    await settingsTab("general");
    expect(t.cliPathRequests).toHaveLength(reads);
    expect(commands(t)).not.toContain("cli_path_install");
  });

  it("disables the button while one install runs, sends one install for a double click, then shows the location as text", async () => {
    const t = createFakeTransport();
    const pending = deferred<CliPathStatusDto>();
    t.override.cliPathInstall = () => pending.promise;
    await mount(<App transport={t} />);
    await openSettings();
    const reads = t.cliPathRequests.length;
    const install = installCli()!;
    await act(async () => {
      install.click();
      install.click();
    });
    await flush();
    expect(commands(t).slice(reads)).toEqual(["cli_path_install"]);
    expect(installCli()?.disabled).toBe(true);
    expect(installCli()?.textContent).toBe("Installing…");
    expect(cliStatus()).toBe("Installing the 'oah' command…");
    await click(installCli()!); // a disabled button sends nothing
    expect(commands(t).slice(reads)).toEqual(["cli_path_install"]);
    const path = "/opt/oah-fixtures/a <b>b</b>/.local/bin/oah";
    await act(async () => pending.resolve({ state: "installed", path }));
    await flush();
    expect(cliSection()?.dataset.cliPath).toBe("installed");
    expect(installCli()).toBeNull();
    const location = cliSection()!.querySelector(".cli-path-location code")!;
    expect(location.textContent).toBe(path);
    expect(location.children).toHaveLength(0); // plain text, never markup
    expect(cliSection()?.textContent).toMatch(/already open needs to be opened again/);
    expect(cliStatus()).toBe("Installed. Open a new terminal to use 'oah'.");
    // The feedback line is a flex row: the sentence must be one item, or the command's name breaks out of it.
    expect(cliSection()!.querySelector('[role="status"]')!.childNodes).toHaveLength(1);
    expect(commands(t).slice(reads)).toEqual(["cli_path_install"]);
  });

  it("tells installed, needs-shell-setup, conflict and unavailable apart, with no install button", async () => {
    const cases: [CliPathStatusDto, RegExp, string | null][] = [
      [{ state: "installed", path: "/opt/oah-fixtures/test/.local/bin/oah" }, /is on PATH/, "Installed at"],
      [{ state: "needs-shell-setup", path: "~/.local/bin/oah" }, /shell's startup file, then open a new terminal/, "Verified CLI location"],
      [{ state: "conflict", path: "/usr/local/bin/oah" }, /Another 'oah' command is already set up/, "Existing command"],
      [{ state: "conflict", path: null }, /Another 'oah' command is already set up/, null],
      [{ state: "unavailable", path: null }, /not available on this computer/, null],
    ];
    for (const [answer, text, label] of cases) {
      const t = createFakeTransport();
      t.cliPath = answer;
      await mount(<App transport={t} />);
      await openSettings();
      expect(cliSection()?.dataset.cliPath).toBe(answer.state);
      expect(document.getElementById("cli-path-state")?.textContent).toMatch(text);
      expect(installCli()).toBeNull();
      const location = cliSection()!.querySelector(".cli-path-location");
      if (label) expect(location?.textContent).toBe(`${label} ${answer.path}`);
      else expect(location).toBeNull();
      expect(commands(t)).not.toContain("cli_path_install");
      await unmount();
    }
  });

  it.each(["en", "ko"] as const)("on the first read, shows needs-shell-setup as one manual step at the verified CLI location and claims no install (%s)", async (language) => {
    const t = createFakeTransport();
    t.override.settingsGet = async () => ({ ...sampleSettings, ui: { theme: "dark", quick_start_dismissed: true, language } });
    t.cliPath = { state: "needs-shell-setup", path: "~/.local/bin/oah" };
    await mount(<App transport={t} />);
    await openSettings();
    // Only the status was read: no install ran, and none is offered.
    expect(commands(t).length).toBeGreaterThan(0);
    expect(commands(t).every((command) => command === "cli_path_status")).toBe(true);
    expect(installCli()).toBeNull();
    expect(cliSection()?.dataset.cliPath).toBe("needs-shell-setup");
    expect(cliSection()!.querySelectorAll("button")).toHaveLength(0);
    const text = {
      en: ["A terminal cannot find the 'oah' command yet. Add the folder of the verified CLI location to PATH in your shell's startup file, then open a new terminal.", "Verified CLI location"],
      ko: ["터미널이 아직 'oah' 명령을 찾지 못합니다. 확인된 CLI 위치의 폴더를 셸 시작 파일의 PATH에 추가한 뒤 새 터미널을 여세요.", "확인된 CLI 위치"],
    }[language];
    expect(document.getElementById("cli-path-state")?.textContent).toBe(text[0]);
    expect(cliSection()!.querySelector(".cli-path-location")?.textContent).toBe(`${text[1]} ~/.local/bin/oah`);
    expect(cliSection()!.querySelector(".cli-path-location code")?.getAttribute("translate")).toBe("no");
    // Nothing says the command was installed or that the shell is set up, and no action reports a result.
    expect(cliSection()?.textContent).not.toMatch(/Installed|is on PATH|설치했|설치 위치/);
    expect(cliStatus()).toBe("");
  });

  it("checks a conflict again only on request, by reading the status", async () => {
    const t = createFakeTransport();
    t.cliPath = { state: "conflict", path: "/opt/homebrew/bin/oah" };
    await mount(<App transport={t} />);
    await openSettings();
    const reads = t.cliPathRequests.length;
    t.cliPath = { state: "not-installed", path: null };
    await click(button("Check again"));
    expect(commands(t).slice(reads)).toEqual(["cli_path_status"]);
    expect(cliSection()?.dataset.cliPath).toBe("not-installed");
    expect(installCli()).not.toBeNull();
  });

  it("shows a refused install with its code and hint and lets the person press again", async () => {
    const t = createFakeTransport();
    t.override.cliPathInstall = async () => {
      throw { code: "OAH_CLI_PATH_VERIFY_FAILED", message: "The bundled CLI could not be verified.", hint: "Reinstall OAH." };
    };
    await mount(<App transport={t} />);
    await openSettings();
    await click(installCli()!);
    const alert = cliSection()!.querySelector('[data-cli-path-error="install"]')!;
    expect(alert.getAttribute("role")).toBe("alert");
    expect(alert.textContent).toBe("OAH_CLI_PATH_VERIFY_FAILED: The bundled CLI could not be verified. Reinstall OAH.");
    expect(cliSection()?.dataset.cliPath).toBe("not-installed");
    expect(installCli()?.disabled).toBe(false);
    expect(installCli()?.textContent).toBe("Install 'oah' CLI to PATH");
    expect(cliStatus()).toBe("");
    t.override.cliPathInstall = undefined;
    await click(installCli()!);
    expect(commands(t).filter((c) => c === "cli_path_install")).toHaveLength(2);
    expect(cliSection()!.querySelector('[data-cli-path-error="install"]')).toBeNull();
    expect(cliSection()?.dataset.cliPath).toBe("installed");
    expect(cliSection()?.querySelector(".cli-path-location code")?.textContent).toBe("/opt/oah-fixtures/test/.local/bin/oah");
  });

  it("shows a refused status read with Retry that reads again, and no install button", async () => {
    const t = createFakeTransport();
    t.override.cliPathStatus = async () => {
      throw { code: "OAH_FILE_IO", message: "Could not read the shell profile.", hint: null };
    };
    await mount(<App transport={t} />);
    await openSettings();
    const alert = cliSection()!.querySelector('[data-cli-path-error="status"]')!;
    expect(alert.textContent).toMatch(/OAH_FILE_IO: Could not read the shell profile\./);
    expect(installCli()).toBeNull();
    t.override.cliPathStatus = undefined;
    const reads = t.cliPathRequests.length;
    await click(button("Retry"));
    expect(commands(t).slice(reads)).toEqual(["cli_path_status"]);
    expect(cliSection()?.dataset.cliPath).toBe("not-installed");
    expect(commands(t)).not.toContain("cli_path_install");
  });

  it("shows the control and its results in Korean", async () => {
    Object.defineProperty(window.navigator, "languages", { configurable: true, get: () => ["ko-KR"] });
    const t = createFakeTransport();
    await mount(<App transport={t} />);
    await openSettings();
    expect(document.getElementById("cli-path-title")?.textContent).toBe("터미널 명령");
    expect(installCli()?.textContent).toBe("'oah' CLI를 PATH에 설치");
    expect(document.getElementById("cli-path-state")?.textContent).toMatch(/PATH에만 추가합니다/);
    await click(installCli()!);
    expect(cliStatus()).toBe("설치했습니다. 새 터미널을 열어 'oah'를 쓰세요.");
    expect(cliSection()?.querySelector(".cli-path-location")?.textContent).toBe("설치 위치 /opt/oah-fixtures/test/.local/bin/oah");
  });
});
