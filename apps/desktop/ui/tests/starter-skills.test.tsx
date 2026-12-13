// 한국어: 시작 화면 시작 스킬 설치 테스트 (독립 테스트 전송 계층 — 첫 실행 호출 흐름과 한·영 화면).
import { afterEach, describe, expect, it, vi } from "vitest";
import { App } from "../src/App";
import { button, click, mount, unmount } from "./support/dom";
import { createFakeTransport, sampleProject } from "./support/fakeTransport";

afterEach(async () => {
  await unmount();
  delete (window.navigator as { languages?: readonly string[] }).languages;
  vi.restoreAllMocks();
});

const installButton = (engine: string) => document.querySelector<HTMLButtonElement>(`[data-starter-install="${engine}"]`);
const rowOf = (engine: string) => document.querySelector(`[data-starter-engine="${engine}"]`);

describe("starter skills on Start", () => {
  it("reads the status on first run, installs nothing by itself, then installs one engine on a press", async () => {
    const t = createFakeTransport();
    await mount(<App transport={t} />);
    expect(document.getElementById("starter-skills-title")?.textContent).toBe("Starter skills");
    expect(t.starterRequests).toEqual([{ command: "starter_skills_status", req: {} }]);
    expect(rowOf("claude")?.textContent).toMatch(/Claude Code/);
    expect(rowOf("codex")?.textContent).toMatch(/Codex/);
    for (const name of ["diagnosing-bugs", "tdd", "code-review", "writing-for-agents"]) {
      expect(rowOf("claude")?.querySelector(`[data-starter-skill="${name}"]`)?.getAttribute("data-status")).toBe("missing");
    }
    expect(document.body.textContent).not.toMatch(/orca/i);
    await click(installButton("claude")!);
    expect(t.starterRequests.slice(1)).toEqual([{ command: "install_starter_skills", req: { engine: "claude" } }]);
    expect(rowOf("claude")?.querySelectorAll('[data-status="present"]').length).toBe(4);
    expect(installButton("claude")).toBeNull();
    expect(rowOf("codex")?.querySelectorAll('[data-status="missing"]').length).toBe(4);
    expect(installButton("codex")).not.toBeNull();
  });

  it("keeps an occupied name and offers Retry after a failed install", async () => {
    const t = createFakeTransport();
    t.starterGroups[0]!.skills[1] = { name: "tdd", status: "occupied" };
    t.starterGroups[1]!.skills = t.starterGroups[1]!.skills.map((skill) => ({ ...skill, status: "present" as const }));
    await mount(<App transport={t} />);
    expect(rowOf("claude")?.querySelector('[data-starter-skill="tdd"]')?.getAttribute("data-status")).toBe("occupied");
    expect(rowOf("claude")?.textContent).toMatch(/left untouched/);
    expect(installButton("codex")).toBeNull();
    expect(installButton("claude")?.textContent).toBe("Install");
    t.override.installStarterSkills = async () => { throw { code: "OAH_FILE_IO", message: "Could not write the skills folder.", hint: null }; };
    await click(installButton("claude")!);
    expect(rowOf("claude")?.querySelector('[role="alert"]')?.textContent).toMatch(/OAH_FILE_IO/);
    expect(installButton("claude")?.textContent).toBe("Retry");
    t.override.installStarterSkills = undefined;
    await click(installButton("claude")!);
    expect(t.starterRequests.filter((r) => r.command === "install_starter_skills")).toHaveLength(2);
    expect(rowOf("claude")?.querySelector('[data-starter-skill="tdd"]')?.getAttribute("data-status")).toBe("occupied");
    expect(rowOf("claude")?.querySelector('[role="alert"]')).toBeNull();
    expect(installButton("claude")).toBeNull();
  });

  it("shows a status read error with Retry that reads again", async () => {
    const t = createFakeTransport();
    t.override.starterSkillsStatus = async () => { throw { code: "OAH_FILE_IO", message: "Could not read.", hint: null }; };
    await mount(<App transport={t} />);
    expect(document.querySelector('[data-starter="error"]')?.textContent).toMatch(/OAH_FILE_IO/);
    t.override.starterSkillsStatus = undefined;
    await click(document.querySelector<HTMLButtonElement>('[data-starter="error"] button')!);
    expect(installButton("claude")).not.toBeNull();
  });

  it("is not shown once a project is open", async () => {
    const t = createFakeTransport({ project: sampleProject });
    await mount(<App transport={t} />);
    expect(document.getElementById("starter-skills")).toBeNull();
    expect(t.starterRequests.some((r) => r.command === "install_starter_skills")).toBe(false);
  });

  it("shows Korean text with Install and Retry in the app's language", async () => {
    Object.defineProperty(window.navigator, "languages", { configurable: true, get: () => ["ko-KR"] });
    const t = createFakeTransport();
    await mount(<App transport={t} />);
    expect(document.getElementById("starter-skills-title")?.textContent).toBe("시작 스킬");
    expect(installButton("claude")?.textContent).toBe("설치");
    expect(rowOf("codex")?.textContent).toMatch(/설치 안 됨/);
  });
});
