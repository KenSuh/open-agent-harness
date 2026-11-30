// 한국어: 한국어 화면 점검 — 합성 사례로 다루는 흐름(셸·팀 워크플로·프로젝트 도구·에이전트·설정)을 한국어로 띄우고, 보이는 글자와 접근성 이름에 번역되지 않은 영어 문장이 남지 않았는지 훑는다.
import { afterEach, describe, expect, it } from "vitest";
import { App } from "../src/App";
import { click, emit, flush, mount, unmount } from "./support/dom";
import { createSyntheticTransport, type SyntheticCase } from "./support/syntheticTransport";

afterEach(async () => {
  await unmount();
});

/** Names that are the same in every language: products, formats, keys. Longest first. */
const NAMES = [
  "Open Agent Harness", "Google Cloud", "Code Assist", "Gemini CLI", "Copilot CLI", "Claude Code", "Antigravity",
  "TypeSafe", "Graphify", "OpenCode", "Markdown", "Obsidian", "GitHub", "Copilot", "English", "Gemini", "Claude",
  "Google", "Cursor", "Ollama", "gbrain", "Codex", "ASCII", "macOS", "PATH", "Ctrl", "OAH", "Jev", "Git", "Bun",
  "Cmd", "IAM", "API", "CLI", "IDE",
];

/** Commands that a translated sign-in hint from core tells the person to run. */
const COMMANDS = ["opencode", "/connect", "gemini", "agy"];

/** Words of the settings file that a translated sentence from core quotes: a table, a key, a provider's id. */
const SETTINGS_WORDS = ["[sections]", "[stages]", "[impact]", "rerank", "typesafe"];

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

  it("Team Workflow, with the Gemini sign-in help", async () => {
    await korean({ opened: true });
    await page("team-workflow");
    expect(title()).toBe("팀 워크플로");
    expect(document.querySelectorAll("[data-section]").length).toBeGreaterThan(0);
    expect(one('[data-help="gemini-sign-in"]').textContent).toContain("Code Assist 라이선스");
    expect(leftInEnglish(content())).toEqual([]);
  });

  it("Project Tools: the cards, the wiki panel and its search, the local index, each settings editor, the map and Jev", async () => {
    await korean({ opened: true });
    await page("project-tools");
    expect(title()).toBe("프로젝트 도구");
    expect(Array.from(document.querySelectorAll(".tool-card h3")).map((node) => node.textContent))
      .toEqual(["프로젝트 위키", "영향 지도", "Jev"]);
    expect(leftInEnglish(content()), "cards").toEqual([]);

    // The wiki panel: its title, its search and its close action.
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

    await press(".impact-map-actions .tool-optional button");
    expect(one(".tool-optional-result").textContent).not.toBe("");
    expect(leftInEnglish(content()), "Graphify check").toEqual([]);
    await press(".impact-map-actions .tool-save");
    expect(one(".tool-status[data-checked]").textContent).not.toBe("");
    expect(leftInEnglish(content()), "map refreshed").toEqual([]);

    await press("#project-tool-jev-manage");
    expect(document.querySelector("#project-tool-jev-controls")).not.toBeNull();
    expect(leftInEnglish(content()), "Jev on this device").toEqual([]);
    // What would be sent is core's own wording: shown word for word and marked as English, under Korean labels.
    await press("#project-tool-jev-controls .tool-field button");
    expect(one(".jev-preview h4").textContent).toBe("이 기기에서 영향 지도 순서 바꾸기 승인");
    expect(one(".jev-preview [data-scope] li").textContent).toBe("보내는 것: One request per run with at most 20 rows.");
    expect(one('.jev-preview [data-scope] li [lang="en"]').textContent).toBe("One request per run with at most 20 rows.");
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

  it("Agents: every card, each agent's own page and OpenCode's details on request", async () => {
    await korean({ opened: true });
    await press('.roster-item[data-agent="claude"]');
    expect(leftInEnglish(content()), "claude").toEqual([]);
    await press("[data-all-agents]");
    expect(document.querySelectorAll("article.agent-card").length).toBe(7);
    expect(leftInEnglish(content()), "all agents").toEqual([]);
    for (const agent of ["gemini", "opencode", "antigravity", "codex"]) {
      await press('.roster-item[data-agent="' + agent + '"]');
      expect(leftInEnglish(content()), agent).toEqual([]);
    }
    await press('.roster-item[data-agent="opencode"]');
    await press(".agent-check button");
    await flush();
    expect(one('[data-capability="sign_in"] .capability-evidence').textContent).toBe("저장된 연결 4개(실제 로그인 확인 아님)");
    expect(leftInEnglish(content()), "opencode checked").toEqual([]);
  });

  it("Settings: the language choice and the Jev API key", async () => {
    await korean({ opened: true });
    await page("settings");
    expect(title()).toBe("설정");
    expect(one("#language-title").textContent).toBe("언어");
    expect(one("#jev-key-title").textContent).toBe("Jev API 키");
    expect(leftInEnglish(content())).toEqual([]);
  });
});
