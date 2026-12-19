// 한국어: 한국어 화면 점검 — 합성 사례로 다루는 흐름(셸·팀 워크플로·프로젝트 도구·에이전트·설정)을 한국어로 띄우고, 보이는 글자와 접근성 이름에 번역되지 않은 영어 문장이 남지 않았는지 훑는다.
import { afterEach, describe, expect, it } from "vitest";
import { App } from "../src/App";
import type { ApplyProjectSkillDto, BannerDto, ReviewResultDto } from "../src/contract";
import type { PluginApplyDto } from "../src/pluginContract";
import { button, click, emit, flush, mount, unmount } from "./support/dom";
import { deferred } from "./support/fakeTransport";
import { createSyntheticTransport, type SyntheticCase } from "./support/syntheticTransport";

afterEach(async () => {
  await unmount();
});

/** Names that are the same in every language: products, formats, keys. Longest first. */
const NAMES = [
  "Open Agent Harness", "Bridge on Gemini", "Google Workspace", "Google Cloud", "Code Assist", "Gemini CLI", "Copilot CLI", "Claude Code", "Antigravity", "Homebrew",
  "TypeSafe", "Node.js", "Graphify", "OpenCode", "Markdown", "Obsidian", "GitHub", "Copilot", "English", "Gemini", "Claude",
  "Windows", "Chrome", "Google", "Cursor", "Ollama", "gbrain", "Codex", "ASCII", "macOS", "Grok", "PATH", "Ctrl", "OAH", "Jev", "Git", "Bun",
  "Cmd", "IAM", "API", "CLI", "IDE", "MCP", "PID", "Python", "DB",
];

/** Commands that a translated sign-in hint from core tells the person to run. */
const COMMANDS = ["opencode", "/connect", "gemini", "agy"];

const SETTINGS_WORDS = ["[sections]", "[stages]", "[impact]", "rerank", "typesafe", "bge-m3:latest", "bge-m3", "qwen3-embedding:0.6b"];

/** Where a value is shown as it is: a path, a command, a code, or a sentence marked as English. */
const AS_IT_IS = '[translate="no"], code, kbd, [lang="en"], script, style';

function english(text: string): boolean {
  // A file's name is the same in every language.
  let rest = text.replace(/[\w.-]+\.(?:md|json|toml)\b/g, " ");
  for (const name of [...NAMES, ...SETTINGS_WORDS, ...COMMANDS]) rest = rest.split(name).join(" ");
  return /[A-Za-z]{2,}/.test(rest);
}

/** Every piece of visible text and every accessible name under `root` that still reads as English. */
function leftInEnglish(root: Element | null): string[] {
  if (!root) return ["(nothing was rendered)"];
  const found: string[] = [];
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    const text = node.textContent ?? "";
    if (node.parentElement?.closest(AS_IT_IS) || !english(text)) continue;
    found.push(text.trim());
  }
  for (const element of Array.from(root.querySelectorAll("[aria-label], [title], [placeholder]"))) {
    if (element.closest(AS_IT_IS)) continue;
    for (const name of ["aria-label", "title", "placeholder"]) {
      const value = element.getAttribute(name);
      if (value && english(value)) found.push(name + "=" + value);
    }
  }
  return found;
}

const one = (selector: string) => {
  const found = document.querySelector<HTMLElement>(selector);
  if (!found) throw new Error("not on screen: " + selector);
  return found;
};
const press = (selector: string) => click(one(selector));
const page = (name: string) => press('.rail-item[data-page="' + name + '"]');
const content = () => document.querySelector("main.content");
const title = () => document.querySelector("h1")?.textContent;

async function korean(scene: Omit<SyntheticCase, "language">) {
  const t = createSyntheticTransport({ ...scene, language: "ko" });
  await mount(<App transport={t} />);
  await flush();
  return t;
}

async function type(selector: string, value: string) {
  const input = one(selector) as HTMLInputElement;
  await emit(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

describe("Korean screens leave no English sentence in the flows they cover", () => {
  it("explains the legacy settings upgrade in Korean before asking to apply the first-use rules", async () => {
    const t = await korean({ opened: false });
    await press("[data-home-open]");
    await press("[data-setup-skip]");
    const warning = one("[data-setup-upgrade]");
    expect(warning.textContent).toContain("OAH 0.4 명령은 이 프로젝트의 설정을 읽을 수 없습니다");
    expect(warning.textContent).toContain(".oah/config.toml.v0.4.bak");
    expect(t.calls).not.toContain("rules_sync");
  });

  it("is checked by a sweep that tells an English sentence from a name and from a value shown as it is", async () => {
    const host = await mount(
      <div>
        <p id="sentence">Open a project first.</p>
        <p id="korean">Claude Code에 로그인되어 있습니다.</p>
        <p id="value">
          파일: <code>docs/wiki/index.md</code> <span translate="no">OAH_FILE_BUSY</span>
        </p>
        <p id="marked">
          다음 단계: <span lang="en">Run the command again.</span>
        </p>
        <button id="named" type="button" aria-label="Dismiss message">
          ×
        </button>
      </div>,
    );
    expect(leftInEnglish(host.querySelector("#sentence"))).toEqual(["Open a project first."]);
    expect(leftInEnglish(host.querySelector("#korean"))).toEqual([]);
    expect(leftInEnglish(host.querySelector("#value"))).toEqual([]);
    expect(leftInEnglish(host.querySelector("#marked"))).toEqual([]);
    expect(leftInEnglish(host)).toEqual(["Open a project first.", "aria-label=Dismiss message"]);
  });

  it("the title bar, the navigation and the agent list, with and without a project", async () => {
    await korean({ opened: false });
    expect(document.documentElement.lang).toBe("ko");
    expect(one(".titlebar .project-name").textContent).toBe("열린 프로젝트 없음");
    expect(one("#project-open").textContent).toBe("프로젝트 열기…");
    expect(leftInEnglish(document.querySelector(".titlebar"))).toEqual([]);
    expect(leftInEnglish(document.querySelector(".rail-column"))).toEqual([]);
    for (const name of ["team-workflow", "project-tools"]) {
      await page(name);
      expect(one(".empty-state button").textContent).toBe("프로젝트 열기…");
      expect(leftInEnglish(content()), name).toEqual([]);
    }
    await unmount();

    await korean({ opened: true });
    // The project's own name and path stay as they are; the words around them are Korean.
    expect(one(".titlebar .project-name").textContent).toBe("동네서점-web");
    expect(one(".titlebar .chip").textContent).toBe("Git 작업 폴더");
    expect(one("#project-open").textContent).toBe("프로젝트 전환…");
    expect(leftInEnglish(document.querySelector(".titlebar"))).toEqual([]);
    expect(leftInEnglish(document.querySelector(".rail-column"))).toEqual([]);
    await page("project-tools");
    expect(leftInEnglish(document.querySelector(".project-card"))).toEqual([]);
  });

  it("home, next step, project activity, supervisor and automatic Jev", async () => {
    await korean({ opened: false });
    expect(title()).toBe("시작");
    expect(document.querySelector('.rail-item[data-page="auto"]')).toBeNull();
    expect(document.querySelector(".rail-column")?.textContent).not.toContain("자동 진행");
    expect(leftInEnglish(content()), "home without a project").toEqual([]);
    await unmount();
    await korean({ opened: true });
    expect(leftInEnglish(content()), "home").toEqual([]);
    await page("next");
    expect(title()).toBe("다음 할 일");
    expect(document.querySelector('[data-step="mcp"]')).not.toBeNull();
    expect(document.querySelector("[data-next-supervisor-handoff]")).not.toBeNull();
    expect(leftInEnglish(content()), "next step").toEqual([]);
    await page("working");
    expect(title()).toBe("작업 중");
    expect(leftInEnglish(content()), "working").toEqual([]);
    await press("[data-relations-list]");
    expect(leftInEnglish(content()), "relations list").toEqual([]);
    await page("verification");
    expect(leftInEnglish(content()), "verification by gate").toEqual([]);
    await press('[data-group-by="session"]');
    expect(leftInEnglish(content()), "verification by session").toEqual([]);
    await page("supervisor");
    expect(title()).toBe("슈퍼바이저");
    expect(document.querySelector("[data-supervisor-mcp]")).not.toBeNull();
    expect(document.querySelector("[data-supervisor-activity]")).not.toBeNull();
    expect(leftInEnglish(content()), "supervisor").toEqual([]);
    await page("settings");
    await press("#settings-tab-jev");
    expect(leftInEnglish(document.querySelector(".jev-auto-settings")), "automatic Jev").toEqual([]);
    await unmount();
    const errAndManual = createSyntheticTransport({ opened: true, language: "ko" });
    errAndManual.override.appInfo = async () => {
      throw { code: "OAH_APP_INFO_FAILED", message: "Could not read app info.", hint: null };
    };
    errAndManual.override.supervisorStatus = async () => ({
      state: "stopped",
      disabled_code: null,
      disabled_reason: null,
      auto_start: false,
      idle_shutdown_secs: 1800,
      daemon: null,
      workers: [],
      recent_alerts: [],
    });
    await mount(<App transport={errAndManual} initialPage="next" />);
    await flush();
    expect(leftInEnglish(content()), "next step app_info error").toEqual([]);
    await page("supervisor");
    await flush();
    expect(leftInEnglish(content()), "supervisor auto_start off").toEqual([]);
    await unmount();
    for (const activity of ["empty", "unavailable"] as const) {
      await korean({ opened: true, activity });
      await page("working");
      expect(leftInEnglish(content()), activity).toEqual([]);
      await page("verification");
      expect(leftInEnglish(content()), activity).toEqual([]);
      await unmount();
    }
  });

  it("discovery: skill and plugin routes, a plugin search and its confirmation, and today's GitHub ranking", async () => {
    await korean({ opened: true });
    expect(title()).toBe("시작");
    await page("explore");
    expect(title()).toBe("스킬/플러그인 찾기");
    expect(one(".ranking h2").textContent).toBe("오늘의 GitHub 인기 저장소");
    expect(one('[data-repo="example-org/agent-kit"] .ranking-rank').textContent).toBe("1위");
    expect(leftInEnglish(content()), "skills").toEqual([]);
    await press('[data-kind="plugin"]');
    expect(leftInEnglish(content()), "plugins idle").toEqual([]);
    await press('.plugin-discovery [data-agent="codex"]');
    await type('.plugin-discovery input[type="search"]', "doc");
    await emit(() => document.querySelector<HTMLFormElement>(".plugin-discovery form")!.requestSubmit());
    expect(one('[data-capability="search"]').textContent).toBe("지원됨: 결과는 Codex 자체의 카탈로그에서 옵니다.");
    await press('.plugin-discovery [data-action="install"]');
    expect(one(".plugin-confirm").textContent).toContain("Codex에 doc-writer 플러그인을 설치할까요?");
    expect(one(".plugin-confirm").textContent).toContain("코드와 훅을 실행할 수 있습니다");
    expect(leftInEnglish(content()), "plugin results").toEqual([]);
    await press('.plugin-discovery [data-agent="gemini"]');
    await emit(() => document.querySelector<HTMLFormElement>(".plugin-discovery form")!.requestSubmit());
    expect(leftInEnglish(content()), "unsupported search").toEqual([]);
    await unmount();

    for (const ranking of ["stale", "unavailable", "loading"] as const) {
      await korean({ opened: true, ranking });
      await page("explore");
      expect(leftInEnglish(document.querySelector(".ranking")), ranking).toEqual([]);
      await unmount();
    }
  });

  it("skill and plugin management, with every plugin list state and an applied change", async () => {
    await korean({ opened: true });
    await page("installed");
    expect(title()).toBe("스킬 관리");
    expect(leftInEnglish(content()), "skills").toEqual([]);
    await page("plugins");
    expect(title()).toBe("플러그인 관리");
    for (const agent of ["claude", "codex", "gemini", "copilot", "opencode", "antigravity", "cursor", "grok"]) {
      await press('.plugins [data-agent="' + agent + '"]');
      expect(leftInEnglish(content()), agent).toEqual([]);
    }
    await press('.plugins [data-agent="codex"]');
    await press('[data-plugin="ponytail@ponytail"] [data-action="disable"]');
    expect(leftInEnglish(content()), "confirm").toEqual([]);
    await press(".plugin-confirm .tool-save");
    expect(one('[data-plugin="ponytail@ponytail"] [data-enabled]').textContent).toBe("○ 꺼짐");
    expect(one("[data-outcome]").textContent).toContain("Codex가 변경을 적용했습니다.");
    expect(leftInEnglish(content()), "applied").toEqual([]);
  });

  it("Claude Code's plugin update outcomes after a marketplace refresh, in Korean", async () => {
    const t = await korean({ opened: true });
    await page("plugins");
    // Each sentence core sends after a confirmed update, with the status it goes with, and its Korean text.
    const outcomes: [PluginApplyDto, string][] = [
      [{ status: "error", message: "Claude Code could not refresh this plugin's marketplace. No plugin update was attempted." },
        "Claude Code가 이 플러그인의 마켓플레이스를 새로 고치지 못했습니다. 플러그인 업데이트는 시도하지 않았습니다."],
      [{ status: "unchanged", message: "Claude Code reports this plugin is already up to date in the refreshed marketplace." },
        "Claude Code가 새로 고친 마켓플레이스 기준으로 이 플러그인이 이미 최신이라고 알렸습니다."],
      [{ status: "applied", message: "Restart Claude Code to use the updated plugin in open sessions." },
        "열려 있는 세션에서 업데이트된 플러그인을 쓰려면 Claude Code를 다시 시작하세요."],
      [{ status: "error", message: "Claude Code reported an update, but OAH could not verify a new installed version or revision." },
        "Claude Code가 업데이트했다고 알렸지만 OAH가 새로 설치된 버전이나 리비전을 확인하지 못했습니다."],
    ];
    for (const [answer, korean] of outcomes) {
      t.override.pluginApply = async () => answer;
      await press('.plugins [data-agent="claude"]');
      await press('[data-plugin="review-helper@example-market"] [data-action="update"]');
      await press(".plugin-confirm .tool-save");
      const outcome = one("[data-outcome]");
      expect(outcome.dataset.outcome).toBe(answer.status);
      expect(outcome.querySelector(".muted")?.textContent).toBe(korean);
      expect(outcome.querySelector('[lang="en"]'), korean).toBeNull();
      expect(leftInEnglish(content()), korean).toEqual([]);
    }
    expect(t.pluginApplyRequests.map((req) => [req.agent, req.id, req.action])).toEqual(
      outcomes.map(() => ["claude", "review-helper@example-market", "update"]),
    );
  });

  it("a managed user skill's update, from the check through the confirmation to the outcome", async () => {
    const t = await korean({ opened: false });
    const receipt = { review_id: "rec-old", snapshot_id: "snap-old", repo: "example/skills", path: "skills/tidy" };
    t.override.skillsInstalled = async () => [{ scope: "user", engine: "claude", name: "tidy", location: "~/.claude/skills/tidy", managed: receipt }];
    const reviewed: ReviewResultDto = {
      record: {
        version: 1,
        id: "rec-new",
        source: { provider: "github", locator: "https://github.com/example/skills", commit: "0123456789abcdef", tree: null, path: "skills/tidy" },
        frontmatter: { name: "tidy", description: "Tidies things." },
        license: { verdict: "recognized", expression: "MIT", eligibility: "eligible" },
        status: "reviewed",
        reason: null,
        checked_at: "2026-11-22T00:00:00Z",
      },
      gate: { gate: "oah-install-gate/v1", result: "warn", reasons: [{ kind: "screening", detail: "Runs a shell snippet.", lines: [4] }], compatible: ["claude"] },
      unchanged: false,
    };
    await page("installed");
    const panel = () => one(".managed-update");
    const status = () => one('.managed-update [role="status"]');
    const check = () => press(".managed-update > button");
    // The status region's name carries the skill's own name, which stays as it is.
    const swept = () => leftInEnglish(panel()).filter((found) => found !== "aria-label=tidy 업데이트 상태");
    const answer = (data: ReviewResultDto) => emit(() => t.emitReview({ event: "done", data }));
    expect(panel().querySelector("button")?.textContent).toBe("업데이트 확인");
    expect(status().getAttribute("aria-label")).toBe("tidy 업데이트 상태");

    await check();
    expect(panel().querySelector("button")?.textContent).toBe("확인 중…");
    expect(status().textContent).toBe("tidy의 업데이트를 확인하는 중…");
    expect(swept()).toEqual([]);

    // Each answer that offers nothing to apply says why in Korean.
    await answer({ ...reviewed, record: { ...reviewed.record, id: "rec-old" } });
    expect(status().textContent).toBe("최신입니다. 현재 검토 결과가 설치된 검토 결과와 같습니다.");
    expect(swept(), "current").toEqual([]);
    const refused: [ReviewResultDto, string, string][] = [
      [{ ...reviewed, gate: { ...reviewed.gate, result: "block" } }, "업데이트 차단됨", "업데이트가 차단되었습니다. 설치된 사본은 바뀌지 않았습니다."],
      [{ ...reviewed, record: { ...reviewed.record, frontmatter: { name: "other", description: "Other." } } }, "업데이트를 적용할 수 없음",
        "업데이트를 적용할 수 없습니다. 검토 결과가 설치된 사본과 맞지 않습니다. 설치된 사본은 바뀌지 않았습니다."],
      [{ ...reviewed, gate: { ...reviewed.gate, compatible: ["codex"] } }, "호환되지 않는 업데이트",
        "Claude Code와 호환되지 않는 업데이트입니다. 설치된 사본은 바뀌지 않았습니다."],
    ];
    for (const [data, name, said] of refused) {
      await check();
      await answer(data);
      expect(panel().querySelector(".review-result")?.getAttribute("aria-label")).toBe(name);
      expect(status().textContent).toBe(said);
      expect(swept(), name).toEqual([]);
    }

    // The confirmation: the new review, its warnings and the acknowledgement, with nothing written yet.
    await check();
    await answer(reviewed);
    const confirm = () => one('.managed-update [aria-label="새 리비전 검토 완료"]');
    expect(confirm().querySelector("p")?.textContent).toBe("새 리비전을 검토했습니다. 경고와 함께 검토 통과.");
    expect(status().textContent).toBe("새 리비전을 검토했습니다. 경고와 함께 검토 통과.");
    expect(confirm().querySelector("label")?.textContent?.trim()).toBe("이 경고를 읽었습니다.");
    expect(confirm().textContent).toContain("skills/tidy");
    const apply = () => confirm().querySelector<HTMLButtonElement>(":scope > button")!;
    expect(apply().textContent).toBe("업데이트 적용");
    expect(apply().disabled).toBe(true);
    expect(swept(), "confirmation").toEqual([]);
    expect(t.userApplyRequests).toHaveLength(0);

    const pending = deferred<ApplyProjectSkillDto>();
    t.override.applyUserSkill = () => pending.promise;
    await press('.managed-update input[type="checkbox"]');
    await click(apply());
    expect(apply().textContent).toBe("적용하는 중…");
    expect(status().textContent).toBe("tidy에 업데이트를 적용하는 중…");
    expect(swept(), "applying").toEqual([]);
    expect(t.userApplyRequests).toEqual([{ engine: "claude", review_id: "rec-new", expected_review_id: "rec-old", acknowledge_warnings: true }]);
    await emit(() => pending.resolve({ status: "unchanged", review_id: "rec-new" }));
    await flush();
    expect(status().textContent).toBe("이미 최신이라 바뀐 것이 없습니다.");
    expect(swept(), "unchanged").toEqual([]);

    t.override.applyUserSkill = async () => ({ status: "updated", review_id: "rec-new" });
    await check();
    await answer(reviewed);
    // The same review again: its acknowledgement still stands.
    expect(one('.managed-update input[type="checkbox"]')).toHaveProperty("checked", true);
    await click(apply());
    await flush();
    expect(status().textContent).toBe("업데이트했습니다.");
    expect(swept(), "updated").toEqual([]);

    // A failed check keeps core's code and marks a sentence the dictionary does not have as English.
    await check();
    await emit(() => t.emitReview({ event: "failed", data: { code: "OAH_NETWORK", message: "Offline.", hint: null } }));
    expect(panel().querySelector('[role="alert"] [translate="no"]')?.textContent).toBe("OAH_NETWORK");
    expect(panel().querySelector('[role="alert"] [lang="en"]')?.textContent).toBe("Offline.");
    expect(swept(), "failed").toEqual([]);
  });

  it("Team Workflow, with the Gemini sign-in help", async () => {
    await korean({ opened: true });
    await page("team-workflow");
    expect(title()).toBe("팀워크플로우");
    expect(document.querySelectorAll("[data-section]").length).toBeGreaterThan(0);
    expect(one('[data-help="gemini-sign-in"]').textContent).toContain("Code Assist 라이선스");
    expect(leftInEnglish(content())).toEqual([]);
    // The banner and the rules lines say core's facts in Korean, from the fields core sends with its sentence.
    expect(one(".workflow-banner p").textContent).toBe("단계를 맡은 에이전트가 로그인되어 있지 않습니다.");
    expect(one(".workflow-banner li code").textContent).toBe("codex login");
    expect(Array.from(document.querySelectorAll(".rules-tile li")).map((node) => node.textContent)).toEqual([
      "OAH_RULES_DRIFT: AGENTS.md 파일이 없습니다.",
      "OAH_RULES_DRIFT: CLAUDE.md 파일이 없습니다.",
    ]);
    expect(document.querySelectorAll('.team-workflow [lang="en"]')).toHaveLength(0);
  });

  it("the role presets and their preview, in Korean", async () => {
    await korean({ opened: true });
    await page("team-workflow");
    expect(one(".role-presets h3").textContent).toBe("빠른 배정");
    expect(leftInEnglish(one(".role-presets"))).toEqual([]);
    expect(Array.from(document.querySelectorAll("[data-preset-card] h4")).map((h) => h.textContent)).toEqual(["기본 역할 배정", "조사와 구현"]);
    expect(Array.from(document.querySelectorAll("h3")).map((h) => h.textContent)).toContain("현재 단계 배정");
    expect(one('[data-section="plan"] h3').textContent).toBe("기능 설계·패킷");
    await click(one('[data-preset="research-build"]'));
    expect(one("[data-preview] label").textContent).toContain("적용할 기능 설계 에이전트");
    expect(one("[data-preview] h4").textContent).toBe("조사와 구현 적용 시 바뀌는 내용");
    expect(one("[data-preset-apply]").textContent).toBe("조사와 구현 적용");
    expect(leftInEnglish(one(".role-presets"))).toEqual([]);
  });

  it("the two levels and the guided design handoff, in Korean", async () => {
    await korean({ opened: true });
    await page("team-workflow");
    expect(Array.from(document.querySelectorAll("[data-level] > h2")).map((h) => h.textContent)).toEqual([
      "1. 프로젝트 문답형 설계",
      "2. 기능별 작업 흐름",
    ]);
    const design = one('[data-level="project-design"]');
    expect(one("[data-design-explore]").textContent).toBe("외부 스킬 검토");
    expect(one('[data-design-copy="start"]').textContent).toBe("시작 요청 복사");
    expect(one('[data-design-copy="resume"]').textContent).toBe("이어 가기 요청 복사");
    expect(one('[data-design-request="start"]').textContent).toContain("저에게는 한 번에 한 질문씩 보여 주고");
    for (const which of ["start", "resume"]) {
      const request = one('[data-design-request="' + which + '"]').textContent ?? "";
      expect(request).toContain("이 설계는 매번 Grilling 문답으로 진행해 주세요.");
      expect(request).toContain("Grilling 방법은 이렇습니다. 결정을 설계 트리로 정리하세요.");
      expect(request).toContain("문답을 건너뛰거나 문답 없이 진행하지 마세요.");
    }
    expect(one('[data-design-request="resume"]').textContent).toContain("아직 열린 결정만 물어 주세요.");
    expect(one('[data-level="project-design"] > p').textContent).toContain("에이전트는 언제나 grilling 문답으로 진행하고");
    expect(one("[data-design-extras]").textContent).toBe("grilling 외의 외부 스킬과 참고 자료는 선택 사항입니다. 쓰기 전에 ‘외부 스킬 검토’로 먼저 검토하세요.");
    expect(one('[data-design-request="resume"]').textContent).toContain("`oah design coverage <project> <design> --next`");
    expect(leftInEnglish(design)).toEqual([]);
  });

  it("the workflow banner of each kind core sends", async () => {
    const gemini = { id: "gemini" as const, name: "Gemini CLI", login_hint: { text: "Run gemini; it asks you to sign in on first run", is_command: false } };
    // Each banner as core words it, its Korean text, and what is still shown in core's own English.
    const banners: [BannerDto, string, string | null][] = [
      [{ kind: "ready", message: "Ready" }, "모든 단계에 준비된 에이전트가 배정되어 있습니다.", null],
      [
        { kind: "sign-in-unknown", message: "OAH cannot check sign-in for Gemini CLI.", agents: [gemini] },
        "OAH가 로그인 여부를 확인할 수 없는 에이전트: Gemini CLI.",
        null,
      ],
      [
        {
          kind: "not-installed",
          message: "Not installed on this machine: Plan & Clarify (Gemini CLI). Use Claude Code instead?",
          sections: [{ id: "plan", label: "Plan & Clarify", agent: "gemini" }],
          suggestion: "claude",
        },
        "이 컴퓨터에 설치되지 않은 에이전트가 맡은 단계: Plan & Clarify (Gemini CLI). 대신 Claude Code 에이전트를 쓸까요?",
        null,
      ],
      // A sentence the dictionary does not have: what the kind means, then core's own sentence marked as English.
      [
        {
          kind: "not-independent",
          message: "Code Review is done by the same agent as Write Code (Claude Code).",
          pairs: [{ section: "review", other: "build", agent: "claude" }],
        },
        "서로 다른 에이전트를 써야 하는 단계가 같은 에이전트를 쓰고 있습니다.",
        "Code Review is done by the same agent as Write Code (Claude Code).",
      ],
    ];
    for (const [banner, korean, english] of banners) {
      const t = createSyntheticTransport({ opened: true, language: "ko" });
      const show = t.override.sectionsShow!;
      t.override.sectionsShow = async (req) => ({ ...(await show(req)), banner });
      t.override.workflowStatus = async () => banner;
      await mount(<App transport={t} />);
      await flush();
      await page("team-workflow");
      expect(one(".workflow-banner").getAttribute("data-kind")).toBe(banner.kind);
      expect(one(".workflow-banner p").textContent, banner.kind).toBe(korean);
      expect(document.querySelector('.workflow-banner [lang="en"]')?.textContent ?? null, banner.kind).toBe(english);
      expect(leftInEnglish(document.querySelector(".workflow-banner")), banner.kind).toEqual([]);
      await unmount();
    }
  });

  it("Project Tools: the cards, the wiki panel and its search, the local index, each settings editor, the map and Jev", async () => {
    await korean({ opened: true });
    await page("project-tools");
    expect(title()).toBe("프로젝트 설정");
    expect(Array.from(document.querySelectorAll(".tool-card h3")).map((node) => node.textContent))
      .toEqual(["프로젝트 위키", "영향 지도", "Jev"]);
    expect(leftInEnglish(content()), "cards").toEqual([]);
    // Core's card sentences are Korean too, including the ones written around a folder or a list of names: none
    // of them falls back to English here.
    expect(one('[data-tool="wiki"] .tool-status').textContent).toBe("프로젝트 설정이 가리키는 위키 폴더는 docs/wiki입니다.");
    expect(one('[data-tool="wiki"] .tool-notes').textContent).toContain("이 폴더에 없는 항목: wiki-guide.md, templates.");
    expect(document.querySelectorAll('.tool-card [lang="en"]')).toHaveLength(0);

    // The wiki panel: its title, its search and its close action.
    await page("wiki");
    await press("#project-wiki-open");
    expect(one(".wiki-panel h4").textContent).toBe("프로젝트 위키 준비 및 검색");
    await type("#project-wiki-query", "출시");
    await emit(() => (one("#project-wiki-query") as HTMLInputElement).form?.requestSubmit());
    await flush();
    expect(one(".wiki-search-status").textContent).toBe("파일 42개에서 “출시”와 일치하는 내용을 2건 찾았습니다.");
    expect(one(".wiki-search-form button").textContent).toBe("검색");
    expect(leftInEnglish(content()), "wiki panel").toEqual([]);
    const actions = Array.from(document.querySelectorAll<HTMLElement>(".wiki-panel > .tool-settings-actions button"));
    expect(actions.map((node) => node.textContent)).toEqual(["다시 살펴보기", "닫기"]);
    await click(actions[1]!);
    expect(document.querySelector(".wiki-panel")).toBeNull();

    await press(".wiki-index-toggle");
    expect(leftInEnglish(content()), "local index").toEqual([]);
    await press(".wiki-index-toggle");

    for (const tool of ["wiki", "impact-map", "jev"]) {
      await press("#project-tool-edit-" + tool);
      expect(document.querySelector(".tool-settings .tool-fields"), tool).not.toBeNull();
      expect(leftInEnglish(content()), tool + " settings").toEqual([]);
      await press("[data-open-work-close]");
      expect(document.querySelector(".tool-settings .tool-fields"), tool).toBeNull();
    }

    // A change, previewed: the review of what saving would change.
    await press("#project-tool-edit-wiki");
    await type("#tool-setting-wiki-dir", "docs/notes");
    await press(".tool-settings .tool-settings-actions button");
    expect(one(".tool-settings").getAttribute("data-phase")).toBe("review");
    expect(one(".tool-plan caption").textContent).toBe("저장하면 바뀌는 내용");
    expect(leftInEnglish(content()), "settings review").toEqual([]);
    await press("[data-open-work-close]");

    await press('[data-tool="impact-map"] .tool-optional button');
    expect(one(".tool-optional-result").textContent).not.toBe("");
    expect(leftInEnglish(content()), "Graphify check").toEqual([]);
    await press(".impact-map-actions .tool-save");
    expect(one(".tool-status[data-checked]").textContent).not.toBe("");
    expect(leftInEnglish(content()), "map refreshed").toEqual([]);

    await press("#project-tool-jev-manage");
    expect(document.querySelector("#project-tool-jev-controls")).not.toBeNull();
    expect(leftInEnglish(content()), "Jev on this device").toEqual([]);
    // What would be sent is core's own wording: shown word for word and marked as English, under Korean labels.
    expect(one('#project-tool-jev-controls [data-scope="difficulty"] label').textContent).toBe("난이도 조언");
    await press("#jev-scope-impact");
    await press("#jev-scope-difficulty");
    await press("#jev-review");
    expect(one(".jev-preview h4").textContent).toBe("이 기기에서 이 Jev 기능 승인");
    expect(one('.jev-preview [data-scope="impact"] strong').textContent).toBe("영향 지도 행 순서");
    expect(one('.jev-preview [data-scope="difficulty"] strong').textContent).toBe("난이도 조언");
    expect(one(".jev-preview [data-scope] li").textContent).toBe("보내는 것: One request per run with at most 20 rows.");
    expect(one('.jev-preview [data-scope] li [lang="en"]').textContent).toBe("One request per run with at most 20 rows.");
    expect(one(".jev-preview").textContent).toContain("요금이 들 수 있습니다");
    expect(leftInEnglish(content()), "Jev approval preview").toEqual([]);
  });

  it("a map run that belongs to another project", async () => {
    await korean({ opened: true, map: "noMap", holdMap: true });
    await page("project-tools");
    await press(".impact-map-actions .tool-save");
    expect(leftInEnglish(content()), "running").toEqual([]);
    await press("#project-open");
    expect(one("[data-other-project-tasks]").textContent).toContain("동네서점-web");
    expect(leftInEnglish(content()), "other project").toEqual([]);
  });

  it("Project Tools: the document integration's selection, agent choice, progress and result, in Korean", async () => {
    const t = await korean({ opened: true, wikiImport: "hold" });
    await page("project-tools");
    await flush();
    await press("[data-wiki-import-toggle]");
    expect(one(".wiki-import [data-import-count]").textContent).toBe("고른 문서: 102개 / 전체 102개");
    expect(one("[data-import-integrate]").textContent).toBe("고른 문서 통합 (102)");
    expect(leftInEnglish(one(".wiki-import")), "selection").toEqual([]);
    await press("[data-import-integrate]");
    expect(one(".wiki-import-choice h3").textContent).toBe("통합할 에이전트 고르기");
    expect(one("[data-import-jev]").textContent).toBe("Jev가 참여합니다. 분류할 수 있게 짧은 발췌와 제안된 주제만 받습니다.");
    await press('.wiki-import-agents input[value="codex"]');
    expect(one("[data-import-confirm]").textContent).toBe(
      "통합을 시작하면 문서 102개의 본문을 정해진 크기의 묶음으로 나눠 Codex에 보내 분석한 뒤 위키 노트를 저장합니다. 원문 문서는 바꾸지 않습니다. Jev에는 짧은 발췌와 제안된 주제만 보냅니다.",
    );
    expect(leftInEnglish(one(".wiki-import")), "choice").toEqual([]);
    await press("[data-import-start]");
    await flush();
    expect(one(".wiki-import-progress h3").textContent).toBe("에이전트가 분석하는 중");
    expect(one("[data-import-observed]").textContent).toBe("102개 중 37개");
    expect(leftInEnglish(one(".wiki-import")), "progress").toEqual([]);
    expect(t.wikiImportRunRequests[0]!.input.paths).toHaveLength(102);
    await unmount();
    await korean({ opened: true });
    await page("project-tools");
    await flush();
    await press("[data-wiki-import-toggle]");
    await press("[data-import-integrate]");
    await press('.wiki-import-agents input[value="claude"]');
    await press("[data-import-start]");
    await flush();
    expect(one(".wiki-import-result h3").textContent).toBe("통합한 문서: 102개");
    expect(one("[data-import-jev-result]").textContent).toBe("Jev가 발췌를 분류했습니다.");
    expect(leftInEnglish(one(".wiki-import")), "result").toEqual([]);
    await unmount();
    // An agent answer core cannot use: core's own code and English sentence, shown in Korean after the code.
    const failing = await korean({ opened: true });
    failing.override.startProjectWikiImport = async (_req, onEvent) => {
      queueMicrotask(() =>
        onEvent({
          event: "failed",
          data: { code: "OAH_WIKI_IMPORT_INVALID", message: "the agent did not return valid analysis for every document", hint: null },
        }),
      );
      return "wiki-import-invalid";
    };
    await page("project-tools");
    await flush();
    await press("[data-wiki-import-toggle]");
    await press("[data-import-integrate]");
    await press('.wiki-import-agents input[value="claude"]');
    await press("[data-import-start]");
    await flush();
    expect(one('.wiki-import [role="alert"]').textContent).toBe(
      "통합을 끝내지 못했습니다. 고른 문서는 그대로입니다. OAH_WIKI_IMPORT_INVALID: 에이전트가 모든 문서에 대해 올바른 분석 결과를 돌려주지 않았습니다.",
    );
    expect(leftInEnglish(one(".wiki-import")), "invalid answer").toEqual([]);
    await unmount();
    // Core's four static agent errors, in Korean, with its own code in front.
    const staticErrors: [string, string][] = [
      ["The selected agent is signed out for background use; sign in again or choose another agent", "선택한 에이전트가 백그라운드 사용에서 로그아웃되어 있습니다. 다시 로그인하거나 다른 에이전트를 고르세요."],
      ["The selected agent exited before completing the analysis; try again or choose another agent", "선택한 에이전트가 분석을 마치기 전에 종료되었습니다. 다시 시도하거나 다른 에이전트를 고르세요."],
      ["The selected agent returned too much output; choose fewer documents or another agent", "선택한 에이전트가 너무 많은 출력을 반환했습니다. 문서를 더 적게 고르거나 다른 에이전트를 고르세요."],
      ["The selected agent could not start or finish; check its installation or choose another agent", "선택한 에이전트를 시작하거나 마치지 못했습니다. 설치 상태를 확인하거나 다른 에이전트를 고르세요."],
    ];
    for (const [english, expected] of staticErrors) {
      const agentFailure = await korean({ opened: true });
      agentFailure.override.startProjectWikiImport = async (_req, onEvent) => {
        queueMicrotask(() => onEvent({ event: "failed", data: { code: "OAH_WIKI_IMPORT_AGENT", message: english, hint: null } }));
        return "wiki-import-agent";
      };
      await page("project-tools");
      await flush();
      await press("[data-wiki-import-toggle]");
      await press("[data-import-integrate]");
      await press('.wiki-import-agents input[value="claude"]');
      await press("[data-import-start]");
      await flush();
      expect(one('.wiki-import [role="alert"]').textContent).toBe("통합을 끝내지 못했습니다. 고른 문서는 그대로입니다. OAH_WIKI_IMPORT_AGENT: " + expected);
      expect(leftInEnglish(one(".wiki-import")), english).toEqual([]);
      await unmount();
    }
    // No runnable agent: the concrete Claude Code and Codex steps, in Korean, with the commands left as they are.
    const none = await korean({ opened: true });
    const answer = none.override.projectWikiImport!;
    none.override.projectWikiImport = async (req) =>
      req.input.action === "options" ? { project_id: req.project_id, action: "options", agents: [], jev: "off" } : answer(req);
    await page("project-tools");
    await flush();
    await press("[data-wiki-import-toggle]");
    await press("[data-import-integrate]");
    expect(one("[data-import-no-agent] p").textContent).toBe(
      "아직 이 통합을 실행할 수 있는 에이전트가 없습니다. 이 통합은 로그인된 Claude Code 또는 Codex로 실행합니다. 둘 중 하나를 설치하고 터미널에서 로그인하세요(Claude Code는 claude auth login, Codex는 codex login 실행). 그런 다음 다시 확인하세요. 설치와 로그인 상태는 에이전트 사이드바에서 볼 수 있습니다.",
    );
    expect(leftInEnglish(one(".wiki-import")), "no agent").toEqual([]);
  });

  it("Agents: every card, each agent's own page and OpenCode's details on request", async () => {
    const t = await korean({ opened: true });
    await press('.roster-item[data-agent="claude"]');
    expect(leftInEnglish(content()), "claude").toEqual([]);
    await press("[data-all-agents]");
    expect(document.querySelectorAll("article.agent-card").length).toBe(8);
    expect(leftInEnglish(content()), "all agents").toEqual([]);
    for (const agent of ["gemini", "opencode", "antigravity", "codex", "grok"]) {
      await press('.roster-item[data-agent="' + agent + '"]');
      expect(leftInEnglish(content()), agent).toEqual([]);
    }
    // Grok card shows its untranslated product name and `grok login` command with Korean labels.
    expect(one('article.agent-card[data-agent="grok"] h2').textContent).toBe("Grok");
    expect(one('article.agent-card[data-agent="grok"] code').textContent).toBe("grok login");
    expect(leftInEnglish(content()), "grok detail").toEqual([]);

    // Gemini CLI 3-way sign-in states render distinct Korean labels with no leaked English sentences.
    await press('.roster-item[data-agent="gemini"]');
    expect(one('article.agent-card[data-agent="gemini"] .status-words').textContent).toBe("확인 불가");
    expect(leftInEnglish(content()), "gemini unverifiable").toEqual([]);

    t.agents = t.agents.map((agent) => agent.id === "gemini"
      ? { ...agent, status: "not-signed-in", sign_in: "signed-out" }
      : agent);
    await emit(() => t.emitAgentsChanged({ agents: ["gemini"] }));
    await flush();
    expect(one('article.agent-card[data-agent="gemini"] .status-words').textContent).toBe("로그아웃됨");
    expect(leftInEnglish(content()), "gemini signed out").toEqual([]);

    t.agents = t.agents.map((agent) => agent.id === "gemini"
      ? { ...agent, status: "ok", sign_in: "signed-in" }
      : agent);
    await emit(() => t.emitAgentsChanged({ agents: ["gemini"] }));
    await flush();
    expect(one('article.agent-card[data-agent="gemini"] .status-words').textContent).toBe("Google Workspace / 비즈니스 로그인됨");
    expect(leftInEnglish(content()), "gemini workspace signed in").toEqual([]);
    await press('.roster-item[data-agent="opencode"]');
    expect(one('.roster-item[data-agent="opencode"] .status-words').textContent).toBe("제공자 연결 확인 필요");
    expect(one('.agent-check button').textContent).toBe("제공자 연결 확인");
    // A single-row sign-in check updates the roster and card badges without needing a full details read.
    await press('[data-capability="sign_in"] .capability-check-button');
    await flush();
    expect(one('.roster-item[data-agent="opencode"] .status-words').textContent).toBe("제공자 연결 있음");
    expect(one('article.agent-card[data-agent="opencode"] .status-words').textContent).toBe("제공자 연결 있음");
    expect(leftInEnglish(content()), "opencode sign_in row").toEqual([]);
    await press(".agent-check button");
    await flush();
    expect(one('.roster-item[data-agent="opencode"] .status-words').textContent).toBe("제공자 연결 4개");
    expect(one('article.agent-card[data-agent="opencode"] .status-words').textContent).toBe("제공자 연결 4개");
    expect(one('[data-capability="sign_in"] .capability-result').textContent)
      .toBe("여기서는 확인할 수 없음. 제공자 연결 4개를 찾았습니다. 제공자 자격 증명이나 환경 변수 연결은 실시간 로그인이 아닙니다.");
    expect(one('.agent-check button').textContent).toBe("제공자 연결 다시 확인");
    expect(leftInEnglish(content()), "opencode checked").toEqual([]);

    // Zero connections and failed/malformed reads each stay distinct in Korean too.
    t.agents = t.agents.map((agent) => agent.id === "opencode"
      ? { ...agent, opencode: { checked: true, saved_connections: 0, default_model: null } }
      : agent);
    await emit(() => t.emitAgentsChanged({ agents: ["opencode"] }));
    await flush();
    expect(one('.roster-item[data-agent="opencode"] .status-words').textContent).toBe("제공자 연결 없음");
    expect(one('article.agent-card[data-agent="opencode"] .status-words').textContent).toBe("제공자 연결 없음");
    expect(leftInEnglish(content()), "opencode zero").toEqual([]);

    t.agents = t.agents.map((agent) => agent.id === "opencode"
      ? {
        ...agent,
        opencode: { checked: true, saved_connections: null, default_model: null },
        capability_results: { sign_in: { state: "failed", reason: "sign-in-failed", revision: 3 } },
      }
      : agent);
    await emit(() => t.emitAgentsChanged({ agents: ["opencode"] }));
    await flush();
    expect(one('.roster-item[data-agent="opencode"] .status-words').textContent).toBe("제공자 연결 확인 실패");
    expect(one('article.agent-card[data-agent="opencode"] .status-words').textContent).toBe("제공자 연결 확인 실패");
    expect(leftInEnglish(content()), "opencode failed").toEqual([]);
  });

  it("Agents: capability checks, an update, the model list and an install", async () => {
    await korean({ opened: true });
    await press('.roster-item[data-agent="claude"]');
    await flush();
    expect(one('[data-fact="update"]').textContent).toBe("업데이트할 수 있습니다: 2.1.340(설치된 버전: 2.1.332).");
    expect(one('[data-action="update"]').textContent).toBe("2.1.340(으)로 업데이트");
    await press('[data-action="check-all"]');
    await flush();
    expect(one('[data-capability="sign_in"] .capability-result').textContent).toBe("확인 통과. 에이전트 자체 상태 확인이 로그인되어 있다고 알렸습니다.");
    expect(one('[data-capability="hook_prompt"] .capability-result').textContent)
      .toBe("여기서는 확인할 수 없음. 에이전트를 바꾸거나 실행하지 않고는 확인할 수 없습니다.");
    expect(leftInEnglish(content()), "claude checked").toEqual([]);
    // A passed local check reads as confirmed on this computer, with its kind of evidence, in Korean too.
    expect(one('[data-capability="model_read"] td').textContent).toBe("이 컴퓨터에서 확인됨");
    expect(one('[data-capability="model_read"] .capability-result').textContent)
      .toBe("확인 통과. 확인한 설정을 읽었고 올바릅니다. 로컬 읽기로 확인.");
    expect(one(".capability-details summary").textContent).toMatch(/개는 이 컴퓨터에서 추가로 확인됨$/);
    await press('[data-action="update"]');
    await flush();
    expect(one('.model-choice [data-fact="current-model"]').textContent).toBe("현재 모델: provider/model-small");
    expect(leftInEnglish(content()), "claude updated").toEqual([]);

    await press('.roster-item[data-agent="gemini"]');
    await flush();
    await press('[data-capability="sign_in"] .capability-check-button');
    await flush();
    expect(one('[data-capability="sign_in"] .capability-result').textContent)
      .toBe("여기서는 확인할 수 없음. 에이전트 설정에 로그인 방식이 지정되어 있습니다. 그것만으로 실제 로그인되었다고 볼 수는 없습니다.");
    expect(leftInEnglish(content()), "gemini").toEqual([]);

    await press('.roster-item[data-agent="cursor"]');
    expect(one('article.agent-card[data-agent="cursor"] a.install-url').textContent).toBe("공식 다운로드 페이지 (cursor.com)");
    await press('[data-action="install"]');
    await flush();
    expect(one('[data-fact="operation"]').textContent).toBe("설치 프로그램이 끝났습니다. Cursor 1.0.0 설치를 확인했습니다.");
    expect(leftInEnglish(content()), "cursor installed").toEqual([]);
  });

  it("Agents: a stale Homebrew offer requires an explicit recheck in Korean", async () => {
    const t = await korean({ opened: true });
    let checks = 0;
    t.override.agentMaintenance = async (request) => {
      if (request.action === "check-update") {
        checks += 1;
        return {
          state: "available", current_version: "2.1.332",
          available_version: checks === 1 ? "2.1.340" : "2.1.341",
          update_offer: { id: checks === 1 ? "old-offer" : "fresh-offer", mode: "homebrew-current" },
        };
      }
      return { state: "unavailable", reason: "update-offer-stale" };
    };
    await press('.roster-item[data-agent="claude"]');
    expect(one('[data-action="update"]').textContent).toBe("Homebrew로 업데이트");
    expect(one('[data-fact="update"]').textContent).toContain("Homebrew는 업데이트를 실행하는 시점에 제공하는 버전을 설치합니다.");
    expect(leftInEnglish(content())).toEqual([]);

    await press('[data-action="update"]');
    expect(t.maintenanceRequests.at(-1)).toEqual({ agent: "claude", action: "update", update_offer: "old-offer" });
    expect(document.querySelector('[data-action="update"]')).toBeNull();
    expect(one('[data-fact="update"]').textContent).toContain("‘다시 확인’을 눌러 업데이트를 확인하세요.");
    expect(checks).toBe(1);

    await click(button("다시 확인"));
    expect(one('[data-action="update"]').textContent).toBe("Homebrew로 업데이트");
    expect(one('[data-fact="update"]').textContent).toContain("2.1.341");
    expect(t.maintenanceRequests.map((request) => request.action)).toEqual(["check-update", "update", "check-update"]);
  });

  it("Settings: the language choice and the Jev API key", async () => {
    const t = await korean({ opened: true });
    await page("settings");
    expect(title()).toBe("설정");
    expect(one("#language-title").textContent).toBe("언어");
    expect(Array.from(document.querySelectorAll('[role="tab"]')).map((node) => node.textContent)).toEqual(["일반", "Jev", "Gemini 연결"]);
    await press("#settings-tab-jev");
    expect(one("#jev-key-title").textContent).toBe("Jev API 키");
    await press("#settings-tab-gemini");
    expect(one(".bridge-settings h2").textContent).toBe("Bridge on Gemini 연동");
    expect(leftInEnglish(content())).toEqual([]);
    // Verify macOS Full Disk Access guidance (ad-hoc and fallback) leaves no English sentence in Korean mode.
    t.bridgeSetupPhase = "needs_macos_permission";
    t.bridgeSetupMacosAdhocSigned = true;
    await press("[data-bridge-connect]");
    expect(one('[data-macos-permission-mode="full-disk-access"]')).not.toBeNull();
    expect(leftInEnglish(content()), "bridge macOS ad-hoc full disk access").toEqual([]);
    t.bridgeSetupMacosAdhocSigned = false;
    await press("[data-setup-action]");
    expect(one('[data-macos-permission-mode="full-disk-access"]')).not.toBeNull();
    expect(leftInEnglish(content()), "bridge macOS fallback full disk access").toEqual([]);
    t.bridgeSetupPhase = "chrome_debugging_unavailable";
    await press("[data-setup-action]");
    expect(document.querySelector('[data-setup-help="macos-permission"]')).toBeNull();
    expect(leftInEnglish(content()), "bridge chrome debugging unavailable").toEqual([]);
  });

  it("Explore: a link, a repository's folders, the review, a user install and core's refusals", async () => {
    const t = await korean({ opened: false });
    const commit = "89abcdef0123456789abcdef0123456789abcdef";
    const submitForm = () => emit(() => document.querySelector<HTMLFormElement>("form.review-form")!.requestSubmit());
    await page("explore");
    expect(leftInEnglish(content()), "empty").toEqual([]);

    await type('input[type="text"]', "example/skills");
    await submitForm();
    expect(one('[role="alert"]').textContent).toContain("형식으로 입력하거나");
    expect(leftInEnglish(content()), "shape").toEqual([]);

    await type('input[type="text"]', "https://github.com/example/skills/tree/v2");
    expect(one("[data-source-reading]").textContent).toContain("기본 브랜치의 현재 커밋일 때만 진행합니다.");
    expect(leftInEnglish(content()), "reading").toEqual([]);
    await submitForm();
    expect(leftInEnglish(content()), "looking").toEqual([]);
    const mismatch =
      '"v2" is at commit 1111111, but the default branch is at 89abcde. OAH reviews only the default branch\'s current commit, so paste the default branch\'s link';
    await emit(() =>
      t.emitDiscovery({
        event: "failed",
        data: { code: "OAH_SKILL_SOURCE_UNSUPPORTED", message: mismatch, hint: "Give a public GitHub repository as OWNER/REPO and the skill folder inside it." },
      }),
    );
    expect(one('.error-box[role="alert"]').textContent).toContain("기본 브랜치의 현재 커밋만 검토하므로");
    expect(leftInEnglish(content()), "branch refused").toEqual([]);

    await type('input[type="text"]', "https://github.com/example/skills");
    await submitForm();
    await emit(() =>
      t.emitDiscovery({
        event: "done",
        data: {
          repo: "example/skills",
          commit,
          candidates: ["skills/tidy", "skills/neat"],
          unavailable: [{ path: "", reason: "SKILL.md is at the repository root. OAH reviews a skill in its own folder." }],
          incomplete: true,
          limited: false,
        },
      }),
    );
    expect(one('[aria-label="찾은 스킬 폴더"] h2').textContent).toBe("example/skills 저장소의 스킬 폴더");
    expect(leftInEnglish(content()), "folders").toEqual([]);
    await click(document.querySelectorAll<HTMLButtonElement>("[data-candidate] button")[0]!);
    expect(leftInEnglish(content()), "reviewing").toEqual([]);
    const reviewed = {
      record: {
        version: 1,
        id: "rec-ko",
        source: { provider: "github", locator: "https://github.com/example/skills", commit, tree: null, path: "skills/tidy", snapshot: "snap-ko" },
        frontmatter: { name: "tidy", description: "Tidies things." },
        license: { verdict: "recognized", expression: "MIT", eligibility: "eligible" },
        status: "reviewed",
        reason: null,
        checked_at: "2026-11-22T00:00:00Z",
      },
      gate: { gate: "oah-install-gate/v1", result: "warn", reasons: [{ kind: "screening", detail: "Runs a shell snippet.", lines: [4] }], compatible: ["claude", "codex"] },
      unchanged: false,
    } as ReviewResultDto;
    await emit(() => t.emitReview({ event: "done", data: reviewed }));
    expect(one('[aria-label="스킬 설치"] h3').textContent).toBe("설치");
    expect(leftInEnglish(content()), "review and install panel").toEqual([]);

    await click(one('[aria-label="스킬 설치"] input[type="checkbox"]'));
    await click(one('[aria-label="스킬 설치"] button:not([type="submit"])'));
    expect(t.userApplyRequests).toHaveLength(1);
    expect(one('[aria-label="스킬 설치"] [role="status"]').textContent).toBe("tidy 스킬을 설치했습니다. 이제 ‘스킬 관리’에 표시됩니다.");
    expect(leftInEnglish(content()), "installed").toEqual([]);
    expect(leftInEnglish(document.querySelector(".toast")), "toast").toEqual([]);

    t.override.applyUserSkill = async () => {
      throw {
        code: "OAH_SKILL_DESTINATION_OCCUPIED",
        message: "A skill folder with this name already exists in the user skills folder. OAH did not change it.",
        hint: "OAH never replaces a skill it did not install. Check the existing skill in Installed.",
      };
    };
    await click(one('[data-engine="codex"] input'));
    expect(one("[data-shared-folder]").textContent).toContain("다른 에이전트도 이 스킬을 불러올 수 있습니다.");
    await click(one('[aria-label="스킬 설치"] input[type="checkbox"]'));
    await click(one('[aria-label="스킬 설치"] button:not([type="submit"])'));
    expect(one('[aria-label="스킬 설치"] .error-box').textContent).toContain("사용자 스킬 폴더에 같은 이름의 스킬 폴더가 이미 있습니다.");
    expect(leftInEnglish(content()), "refused").toEqual([]);
  });
});
