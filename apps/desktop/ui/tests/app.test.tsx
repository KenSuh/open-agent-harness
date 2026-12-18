// 한국어: App 렌더링·키보드·로딩/오류·설정 동작 테스트 (독립 테스트 전송 계층 사용 — 네이티브 통합 동작 아님).
import { afterEach, describe, expect, it, vi } from "vitest";
import { App } from "../src/App";
import { button, byText, click, emit, mount, press, projectButton, unmount } from "./support/dom";
import { createFakeTransport, deferred, sampleAppInfo, sampleProject } from "./support/fakeTransport";
import type { NoticeDto, ProjectDto } from "../src/contract";

afterEach(async () => {
  await unmount();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe("layout A (standalone test transport)", () => {
  it("renders title bar, rail entries, honest empty pages and no later-slice controls", async () => {
    const t = createFakeTransport();
    await mount(<App transport={t} />);
    expect(document.querySelector("header.titlebar")).not.toBeNull();
    const rail = Array.from(document.querySelectorAll("nav.rail button")).map((n) => n.textContent);
    expect(rail).toEqual(["Home", "Next Step", "Auto Progress", "Wiki", "Impact Map", "Working", "Verification", "Supervisor", "Team Workflow", "Project Settings", "Find Skills & Plugins", "Skill Management", "Plugin Management", "Settings"]);
    // The window opens on Home, which leads with opening a project.
    expect(document.querySelector("h1")?.textContent).toBe("Home");
    expect(document.querySelector("[data-home-open]")?.textContent).toBe("Open Project…");
    await click(button("Skill Management"));
    expect(document.querySelector("h1")?.textContent).toBe("Skill Management");
    expect(document.querySelector("nav.rail .active")?.textContent).toBe("Skill Management");
    await click(button("Team Workflow"));
    expect(document.querySelector("h1")?.textContent).toBe("Team Workflow");
    expect(document.querySelector(".empty")?.textContent).toMatch(/Nothing to show/);
    expect(document.body.textContent).not.toMatch(/Safety Checks|simulat/i);
    expect(document.body.textContent).toMatch(/Version 0\.0\.0 · macos · CLI copy: copied/);
    expect(t.calls).toEqual(expect.arrayContaining(["app_info", "settings_get", "project_current", "tasks_list"]));
  });

  it("shows loading then an app_info error with code, hint and a working retry", async () => {
    const t = createFakeTransport();
    const pending = deferred<never>();
    t.override.appInfo = () => pending.promise;
    await mount(<App transport={t} />);
    expect(document.body.textContent).toMatch(/Loading app information/);
    await emit(() => pending.reject({ code: "OAH_FILE_IO", message: "Could not read ~/.oah.", hint: "Check permissions." }));
    const alert = document.querySelector('[role="alert"]');
    expect(alert?.textContent).toMatch(/OAH_FILE_IO/);
    expect(alert?.textContent).toMatch(/Check permissions\./);
    t.override.appInfo = undefined;
    await click(button("Retry"));
    expect(document.querySelector('[role="alert"]')).toBeNull();
    expect(document.body.textContent).toMatch(/Version 0\.0\.0/);
  });

  it("renders app_info with cli:null (CLI copy not run yet) without an error", async () => {
    const t = createFakeTransport();
    t.override.appInfo = async () => ({ ...sampleAppInfo, cli: null });
    await mount(<App transport={t} />);
    expect(document.body.textContent).toMatch(/Version 0\.0\.0 · macos · CLI copy: not run yet/);
    expect(document.querySelector('[role="alert"]')).toBeNull();
  });
});

describe("startup notices from app_info", () => {
  const copyWarning: NoticeDto = {
    id: "OAH_CLI_COPY_FAILED:cli-copy",
    level: "warning",
    code: "OAH_CLI_COPY_FAILED",
    message: "The CLI copy was not updated.",
    hint: "OAH keeps working with the previous copy.",
    actions: [],
  };
  const withWarning = () => {
    const t = createFakeTransport();
    t.override.appInfo = async () => ({
      ...sampleAppInfo,
      cli: { state: "kept-previous", path: "~/.oah/bin/oah", version: null },
      notices: [copyWarning],
    });
    return t;
  };
  const warningItems = () => Array.from(document.querySelectorAll("li")).filter((li) => /OAH_CLI_COPY_FAILED/.test(li.textContent ?? ""));

  it("shows a warning emitted before the webview subscribed and keeps it after project open and re-read", async () => {
    const t = withWarning();
    const projectNotice: NoticeDto = { ...copyWarning, id: "OAH_X:project", code: "OAH_PROJECT_NOTE", level: "info", hint: null };
    t.override.projectOpenDialog = async () => ({ ...sampleProject, notices: [projectNotice] });
    t.override.projectCurrent = async () => sampleProject;
    await mount(<App transport={t} />);
    expect(warningItems()).toHaveLength(1);
    expect(warningItems()[0]?.textContent).toMatch(/OAH keeps working with the previous copy\./);
    await click(projectButton());
    expect(warningItems()).toHaveLength(1);
    expect(byText("li", /OAH_PROJECT_NOTE/)).not.toBeNull();
    await emit(() => t.emitScan({ scope: "all", keys: [] }));
    expect(warningItems()).toHaveLength(1);
  });

  it("does not multiply the warning when the same notice also arrives as events", async () => {
    const t = withWarning();
    await mount(<App transport={t} />);
    await emit(() => t.emitNotice(copyWarning));
    await emit(() => t.emitNotice(copyWarning));
    expect(warningItems()).toHaveLength(1);
  });
});

describe("project open", () => {
  it("shows the restored project when native restore finishes before the scan listener is installed", async () => {
    const t = createFakeTransport();
    const installListener = deferred<void>();
    let restored: ProjectDto | null = null;
    t.override.projectCurrent = async () => restored;
    const listen = t.onScanChanged;
    t.onScanChanged = async (handler) => {
      await installListener.promise;
      return listen(handler);
    };
    await mount(<App transport={t} initialPage="explore" />);
    expect(document.querySelector(".project-name")?.textContent).toBe("No project open");
    await emit(() => {
      restored = sampleProject;
      t.emitScan({ scope: "all", keys: [] });
      installListener.resolve();
    });
    expect(document.querySelector(".project-name")?.textContent).toBe("app");
    expect(t.calls).not.toContain("project_open_dialog");
  });

  it("shows the opened project, keeps state when the picker is cancelled", async () => {
    const t = createFakeTransport();
    // Home shows the project in its own heading; the project card belongs to the other pages.
    await mount(<App transport={t} initialPage="explore" />);
    expect(document.querySelector(".project-name")?.textContent).toBe("No project open");
    t.override.projectOpenDialog = async () => null;
    await click(projectButton());
    expect(document.querySelector(".project-name")?.textContent).toBe("No project open");
    t.override.projectOpenDialog = async () => sampleProject;
    await click(projectButton());
    expect(document.querySelector(".project-name")?.textContent).toBe("app");
    // The first project leads into its first setup; the project card belongs to the other pages.
    expect(document.querySelector('[data-setup-step="agents"]')).not.toBeNull();
    await click(document.querySelector<HTMLElement>('.rail-item[data-page="explore"]')!);
    const card = document.querySelector(".project-card");
    expect(card?.querySelector("h2")?.textContent).toBe("app");
    expect(card?.querySelector(".chip")?.textContent).toBe("Git work tree");
    expect(card?.querySelector("code")?.textContent).toBe(sampleProject.root);
    expect(card?.querySelector("[data-config]")?.getAttribute("data-config")).toBe("legacy");
  });

  it("says which project is current, offers the open action where a page needs one, and turns it into a switch", async () => {
    const t = createFakeTransport();
    await mount(<App transport={t} />);
    expect(projectButton().textContent).toBe("Open Project…");
    expect(document.querySelector(".project-context")?.textContent).toBe("No project open");
    // A page that needs a project offers the same action where the person is looking, and reads nothing yet.
    await click(button("Project Settings"));
    const inPage = Array.from(document.querySelectorAll<HTMLButtonElement>(".empty-state button"));
    expect(inPage.map((node) => node.textContent)).toEqual(["Open Project…"]);
    expect(t.calls).not.toContain("project_tools_status");
    await click(inPage[0]!);
    expect(t.calls.filter((call) => call === "project_open_dialog")).toHaveLength(1);
    const context = document.querySelector(".project-context");
    expect(context?.textContent).toBe("Current projectappGit work tree");
    expect(context?.querySelector(".project-name")?.getAttribute("title")).toBe(sampleProject.root);
    expect(document.querySelector(".empty-state")).toBeNull();
    expect(projectButton().textContent).toBe("Switch Project…");
    expect(document.querySelector('[data-setup-step="agents"]')).not.toBeNull();
    await click(button("Project Settings"));

    // Switching goes through the same native picker and keeps the page; the context follows the project that was picked.
    t.override.projectOpenDialog = async () => ({ ...sampleProject, id: "second-project", root: "/example/second-tree", kind: "folder" });
    await click(projectButton());
    expect(t.calls.filter((call) => call === "project_open_dialog")).toHaveLength(2);
    expect(document.querySelector(".project-context")?.textContent).toBe("Current projectsecond-treePlain folder");
    expect(document.querySelector(".project-card code")?.textContent).toBe("/example/second-tree");
  });

  it("surfaces an invalid project config without hiding the project", async () => {
    const invalid: ProjectDto = {
      ...sampleProject,
      config: { state: "invalid", error: { code: "OAH_CONFIG_INVALID", message: "Bad value.", hint: null } },
    };
    await mount(<App transport={createFakeTransport({ project: invalid })} />);
    expect(document.querySelector(".project-name")?.textContent).toBe("app");
    expect(document.querySelector('[role="alert"]')?.textContent).toMatch(/OAH_CONFIG_INVALID/);
  });

  it("toasts a typed error when the dialog command fails", async () => {
    const t = createFakeTransport();
    t.override.projectOpenDialog = async () => {
      throw { code: "OAH_PROJECT_NOT_FOLDER", message: "Not a folder.", hint: null };
    };
    await mount(<App transport={t} />);
    await click(projectButton());
    expect(document.querySelector(".toast-stack")?.textContent).toMatch(/OAH_PROJECT_NOT_FOLDER: Not a folder\./);
  });
});

describe("refresh task and Cmd/Ctrl+R", () => {
  it("runs a refresh from Ctrl+R and Cmd+R, shows progress and real counts, blocks a second start", async () => {
    const t = createFakeTransport({ project: sampleProject });
    const id = deferred<string>();
    t.override.startRefresh = () => id.promise;
    await mount(<App transport={t} />);
    const notCancelled = await press({ key: "r", ctrlKey: true });
    expect(notCancelled).toBe(false); // default webview reload is prevented
    expect(t.calls.filter((c) => c === "start_refresh")).toHaveLength(1);
    await press({ key: "r", metaKey: true });
    expect(t.calls.filter((c) => c === "start_refresh")).toHaveLength(1); // joins the running one
    expect(document.querySelector(".task-bar")?.textContent).toMatch(/Refreshing…/);
    await emit(() => id.resolve("task-9"));
    await emit(() => t.emitRefresh({ event: "progress", data: { phase: "read-project", done: 1, total: 1 } }));
    expect(document.querySelector(".task-bar")?.textContent).toMatch(/read-project\) 1 \/ 1/);
    await emit(() => t.emitRefresh({ event: "done", data: { projects: 1, notices: 0 } }));
    expect(document.querySelector(".task-bar")).toBeNull();
    expect(document.querySelector('.toast-stack[role="status"][aria-live="polite"]')?.textContent).toMatch(
      /Refreshed: 1 project\(s\), 0 notice\(s\)\./,
    );
  });

  it("cancels a running refresh and shows the cancelled state", async () => {
    const t = createFakeTransport({ project: sampleProject });
    await mount(<App transport={t} />);
    await click(button(/Refresh/));
    await click(button("Cancel"));
    expect(t.calls).toContain("task_cancel:task-1");
    await emit(() => t.emitRefresh({ event: "cancelled" }));
    expect(document.querySelector(".toast-stack")?.textContent).toMatch(/Refresh cancelled\./);
    expect(button(/Refresh/).disabled).toBe(false);
  });

  it("shows a failed task and a refused start (OAH_TASK_BUSY) as errors", async () => {
    const t = createFakeTransport({ project: sampleProject });
    await mount(<App transport={t} />);
    await click(button(/Refresh/));
    await emit(() => t.emitRefresh({ event: "failed", data: { code: "OAH_FILE_IO", message: "Read failed.", hint: null } }));
    expect(document.querySelector(".toast-stack")?.textContent).toMatch(/OAH_FILE_IO: Read failed\./);
    t.override.startRefresh = async () => {
      throw { code: "OAH_TASK_BUSY", message: "A refresh is already running.", hint: null };
    };
    await click(button(/Refresh/));
    expect(document.querySelector(".toast-stack")?.textContent).toMatch(/OAH_TASK_BUSY/);
    expect(button(/Refresh/).disabled).toBe(false);
  });

  it("tells the person to open a project when Ctrl+R is pressed without one", async () => {
    const t = createFakeTransport();
    await mount(<App transport={t} />);
    await press({ key: "r", ctrlKey: true });
    expect(t.calls).not.toContain("start_refresh");
    expect(document.querySelector(".toast-stack")?.textContent).toMatch(/Open a project folder first/);
  });

  describe("a refresh restored after a webview reload", () => {
    const restored = () =>
      createFakeTransport({
        project: sampleProject,
        tasks: [{ id: "abc", kind: "refresh", state: "running", progress: { phase: "read-project", done: 0, total: 1 } }],
      });

    it("re-shows the running task, joins it once and releases the UI when it is done", async () => {
      const t = restored();
      await mount(<App transport={t} />);
      expect(document.querySelector(".task-bar")?.textContent).toMatch(/read-project\) 0 \/ 1/);
      expect(button(/Refresh/).disabled).toBe(true);
      expect(t.calls.filter((c) => c === "start_refresh")).toHaveLength(1);
      await emit(() => t.emitRefresh({ event: "done", data: { projects: 1, notices: 0 } }));
      expect(document.querySelector(".task-bar")).toBeNull();
      expect(button(/Refresh/).disabled).toBe(false);
    });

    it("cancels the restored task by its id and releases the UI on the cancelled event", async () => {
      const t = restored();
      await mount(<App transport={t} />);
      await click(button("Cancel"));
      expect(t.calls).toContain("task_cancel:abc");
      await emit(() => t.emitRefresh({ event: "cancelled" }));
      expect(document.querySelector(".task-bar")).toBeNull();
      expect(button(/Refresh/).disabled).toBe(false);
      expect(document.querySelector(".toast-stack")?.textContent).toMatch(/Refresh cancelled\./);
    });

    it("releases on a terminal event that arrives before the join response, which then cannot touch a newer refresh", async () => {
      const t = restored();
      const joined = deferred<string>();
      t.override.startRefresh = (onEvent) => {
        onEvent({ event: "done", data: { projects: 1, notices: 0 } });
        return joined.promise;
      };
      await mount(<App transport={t} />);
      expect(document.querySelector(".task-bar")).toBeNull();
      expect(button(/Refresh/).disabled).toBe(false);

      t.override.startRefresh = async () => "task-2";
      await click(button(/Refresh/));
      await emit(() => joined.resolve("abc"));
      await click(button("Cancel"));
      expect(t.calls).toContain("task_cancel:task-2");
      expect(t.calls).not.toContain("task_cancel:abc");
    });
  });
});

describe("events and live region", () => {
  it("renders notice events as notices and toasts in a polite live region", async () => {
    const t = createFakeTransport({ project: sampleProject });
    await mount(<App transport={t} />);
    const live = document.querySelector(".toast-stack");
    expect(live?.getAttribute("role")).toBe("status");
    expect(live?.getAttribute("aria-live")).toBe("polite");
    await emit(() =>
      t.emitNotice({ id: "n1", level: "warning", code: "OAH_CLI_COPY_FAILED", message: "CLI copy failed.", hint: null, actions: [] }),
    );
    expect(byText("li", /OAH_CLI_COPY_FAILED/)).not.toBeNull();
    expect(live?.textContent).toMatch(/CLI copy failed\./);
  });

  it("answers scan-changed by re-reading the current project", async () => {
    const t = createFakeTransport();
    await mount(<App transport={t} />);
    const before = t.calls.filter((c) => c === "project_current").length;
    await emit(() => t.emitScan({ scope: "all", keys: [] }));
    expect(t.calls.filter((c) => c === "project_current").length).toBe(before + 1);
  });
});

describe("managed hook CLI state and retry", () => {
  const info = (state: "copied" | "unchanged" | "kept-previous" | "missing" | "unknown", notices: NoticeDto[] = []) => ({
    ...sampleAppInfo,
    cli: { state, path: "C:/Users/a/.oah/bin/oah.exe", version: null },
    notices,
  });
  const detail = () => document.querySelector("[data-cli-setup]");
  const retry = () => document.querySelector<HTMLButtonElement>("[data-cli-setup-retry]");
  const warning: NoticeDto = {
    id: "OAH_CLI_COPY_FAILED:cli-copy", level: "warning", code: "OAH_CLI_COPY_FAILED",
    message: "The CLI copy was not updated.", hint: null, actions: [],
  };

  it("tells previous, missing and unknown apart and shows the managed path", async () => {
    for (const [state, text] of [
      ["kept-previous", /previous copy of the managed hook CLI is present, but the latest setup failed/],
      ["missing", /managed hook CLI is missing/],
      ["unknown", /could not verify the managed hook CLI/],
    ] as const) {
      const t = createFakeTransport();
      t.override.appInfo = async () => info(state);
      await mount(<App transport={t} />);
      expect(detail()?.getAttribute("data-cli-setup")).toBe(state);
      expect(detail()?.textContent).toMatch(text);
      expect(detail()?.textContent).toContain("C:/Users/a/.oah/bin/oah.exe");
      expect(retry()).not.toBeNull();
      await unmount();
    }
  });

  it("keeps the compact footer free of the retry once verified, and Settings keeps one enabled retry", async () => {
    for (const state of ["copied", "unchanged"] as const) {
      const t = createFakeTransport();
      t.override.appInfo = async () => info(state);
      await mount(<App transport={t} />);
      expect(retry()).toBeNull();
      await click(button("Settings"));
      expect(document.querySelectorAll("[data-cli-setup-retry]")).toHaveLength(1);
      expect(retry()?.disabled).toBe(false);
      await unmount();
    }
  });

  it("checks again from Settings after a verified copy was changed outside Desktop", async () => {
    const t = createFakeTransport();
    let current = info("copied");
    t.override.appInfo = async () => current;
    t.override.retryCliSetup = async () => info("missing", [warning]);
    await mount(<App transport={t} />);
    await click(button("Settings"));
    await click(retry()!);
    expect(t.calls.filter((c) => c === "retry_cli_setup")).toHaveLength(1);
    expect(detail()?.getAttribute("data-cli-setup")).toBe("missing");
    expect(retry()?.disabled).toBe(false);
    t.override.retryCliSetup = async () => info("unchanged");
    await click(retry()!);
    expect(t.calls.filter((c) => c === "retry_cli_setup")).toHaveLength(2);
    expect(detail()?.getAttribute("data-cli-setup")).toBe("unchanged");
    expect(retry()).not.toBeNull();
  });

  it("retries once, disables while pending, then shows ready and clears the startup warning without a restart", async () => {
    const t = createFakeTransport();
    t.override.appInfo = async () => info("missing", [warning]);
    const pending = deferred<ReturnType<typeof info>>();
    t.override.retryCliSetup = () => pending.promise;
    await mount(<App transport={t} />);
    expect(document.body.textContent).toMatch(/OAH_CLI_COPY_FAILED/);
    await click(retry()!);
    await click(retry()!);
    expect(retry()?.disabled).toBe(true);
    expect(t.calls.filter((c) => c === "retry_cli_setup")).toHaveLength(1);
    await emit(() => pending.resolve(info("copied")));
    expect(document.body.textContent).toMatch(/CLI copy: copied/);
    expect(detail()?.textContent).toMatch(/copied and checked/);
    expect(retry()).toBeNull();
    expect(document.body.textContent).not.toMatch(/OAH_CLI_COPY_FAILED/);
    expect(t.calls.filter((c) => c === "retry_cli_setup")).toHaveLength(1);
  });

  it("keeps the missing state after a refusal, shows core's error and allows another try", async () => {
    const t = createFakeTransport();
    t.override.appInfo = async () => info("missing", [warning]);
    t.override.retryCliSetup = async () => { throw { code: "OAH_FILE_IO", message: "Could not write the CLI.", hint: "Check permissions." }; };
    await mount(<App transport={t} />);
    await click(retry()!);
    const alert = document.querySelector("[data-cli-setup-error]");
    expect(alert?.textContent).toMatch(/OAH_FILE_IO/);
    expect(alert?.textContent).toMatch(/Check permissions\./);
    expect(detail()?.getAttribute("data-cli-setup")).toBe("missing");
    expect(document.body.textContent).toMatch(/OAH_CLI_COPY_FAILED/);
    expect(retry()?.disabled).toBe(false);
    t.override.retryCliSetup = async () => info("unknown", [warning]);
    await click(retry()!);
    expect(document.querySelector("[data-cli-setup-error]")).toBeNull();
    expect(detail()?.getAttribute("data-cli-setup")).toBe("unknown");
  });
});
