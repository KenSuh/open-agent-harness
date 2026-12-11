// 한국어: 제목 줄의 그래프 창 버튼과 위키·영향 지도 쪽의 짧은 동작 테스트 — 버튼은 프로젝트가 열렸을 때만 보이고 이름은 툴팁이 맡으며, graph_open 요청에 언어·테마를 싣고 실패를 옆에 알린다. 쪽 동작은 열어 둔 편집과 다른 프로젝트의 늦은 답을 건드리지 않는다.
import { afterEach, describe, expect, it } from "vitest";
import { App } from "../src/App";
import type { ProjectWikiDto, WikiNoteDto } from "../src/contract";
import { button, click, emit, mount, projectButton, unmount } from "./support/dom";
import { createFakeTransport, deferred, sampleProject, sampleProjectTools, sampleWiki, type FakeTransport } from "./support/fakeTransport";
import { createSyntheticTransport } from "./support/syntheticTransport";
import { sampleWikiNote } from "./support/explorerSamples";

afterEach(async () => {
  await unmount();
});

const id = sampleProject.id;
const secondProject = { ...sampleProject, id: "second-project", root: "/example/second" };

function transport(mapState = "map-found", overview: ProjectWikiDto = sampleWiki.overviewReady): FakeTransport {
  const t = createFakeTransport({ project: sampleProject });
  t.override.projectToolsStatus = async ({ project_id }) => ({
    project_id,
    tools: sampleProjectTools.tools.map((card) => (card.id === "impact-map" ? { ...card, state: mapState } : card)),
  });
  t.override.projectWikiOverview = async ({ project_id }) => ({ ...overview, project_id });
  return t;
}

const launcher = (kind: "wiki" | "database") => document.getElementById(`graph-launch-${kind}`) as HTMLButtonElement;
/** A launcher's accessible name: the text of the tooltip that names it. */
const nameOf = (node: HTMLElement) => document.getElementById(node.getAttribute("aria-labelledby") ?? "")?.textContent ?? "";
const failure = () => document.querySelector<HTMLElement>("[data-launch-failed]");
const rail = (page: string) => click(document.querySelector<HTMLElement>(`.rail-item[data-page="${page}"]`)!);
const action = (actionId: string) => document.getElementById(actionId) as HTMLButtonElement;
const panel = () => document.querySelector<HTMLElement>(".wiki-panel");
const reader = () => document.querySelector<HTMLElement>(".wiki-explorer");
const impact = () => document.querySelector<HTMLElement>(".impact-explorer");
/** Every call that could write, build or start work. The app's own start-up reads are before `from`. */
const writes = (t: FakeTransport, from: number) => t.calls.slice(from).filter((call) => /start_|apply|save|impact/.test(call));

describe("graph window launchers", () => {
  it("are offered only with a project open, as icons named by their tooltip in the current language", async () => {
    await mount(<App transport={createFakeTransport({})} />);
    expect(document.getElementById("graph-launch-wiki")).toBeNull();
    await unmount();
    await mount(<App transport={transport()} />);
    for (const kind of ["wiki", "database"] as const) {
      expect(launcher(kind).textContent).toBe("");
      expect(launcher(kind).querySelector("svg")).not.toBeNull();
      expect(document.getElementById(launcher(kind).getAttribute("aria-labelledby")!)?.getAttribute("role")).toBe("tooltip");
    }
    expect(nameOf(launcher("wiki"))).toBe("Wiki graph");
    expect(nameOf(launcher("database"))).toBe("Database map");
    expect(document.querySelector('[role="group"][aria-label="Graph windows"]')).not.toBeNull();
    await unmount();
    await mount(<App transport={createSyntheticTransport({ opened: true, language: "ko" })} />);
    expect(nameOf(launcher("wiki"))).toBe("위키 그래프");
    expect(nameOf(launcher("database"))).toBe("DB 연결 지도");
  });

  it("asks native to open each window with the app's language and theme, and writes nothing", async () => {
    const t = transport();
    await mount(<App transport={t} />);
    const booted = t.calls.length;
    await click(launcher("wiki"));
    await click(launcher("database"));
    expect(t.graphOpenRequests).toEqual([
      { kind: "wiki", locale: "en", theme: "system" },
      { kind: "database", locale: "en", theme: "system" },
    ]);
    expect(writes(t, booted)).toEqual([]);
    expect(failure()).toBeNull();
    // The main window stays where it was.
    expect(document.querySelector("h1")?.textContent).toBe("Home");
  });

  it("says a failed launch beside the buttons until dismissed or launched again", async () => {
    const t = transport();
    t.override.graphOpen = async () => {
      throw { code: "OAH_GRAPH_WINDOW_FAILED", message: "The graph window could not be created.", hint: "Try again, or restart OAH." };
    };
    await mount(<App transport={t} />);
    await click(launcher("wiki"));
    expect(failure()?.getAttribute("role")).toBe("alert");
    expect(failure()?.getAttribute("data-launch-failed")).toBe("wiki");
    expect(failure()?.textContent).toContain("The Wiki graph window could not open.");
    expect(failure()?.textContent).toContain("Try again, or restart OAH.");
    expect(failure()?.textContent).toContain("OAH_GRAPH_WINDOW_FAILED");
    await click(button("×"));
    expect(failure()).toBeNull();
    await click(launcher("database"));
    expect(failure()?.getAttribute("data-launch-failed")).toBe("database");
    t.override.graphOpen = undefined;
    await click(launcher("database"));
    expect(failure()).toBeNull();
  });

  it("hides the tooltip on Escape without moving focus", async () => {
    await mount(<App transport={transport()} />);
    launcher("database").focus();
    await emit(() => launcher("database").dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true })));
    expect(launcher("database").closest(".launcher")?.hasAttribute("data-tip-dismissed")).toBe(true);
    expect(document.activeElement).toBe(launcher("database"));
  });
});

describe("short actions on the Wiki and Impact Map pages", () => {
  it("opens the wiki's index, again on each activation, writes nothing and returns focus on close", async () => {
    const t = transport();
    await mount(<App transport={t} />);
    const booted = t.calls.length;
    await rail("wiki");
    expect(document.querySelector('[data-summary="wiki"] [data-chip]')?.textContent).toBe("Ready to use");
    await click(action("project-wiki-index-open"));
    expect(t.wikiNoteRequests).toEqual([{ project_id: id, input: { dir: "notes", note: "index.md" } }]);
    expect(reader()?.contains(document.activeElement)).toBe(true);
    await click(button("Back to Search"));
    expect(reader()).toBeNull();
    await click(action("project-wiki-index-open"));
    expect(t.wikiNoteRequests).toHaveLength(2);
    expect(reader()).not.toBeNull();
    expect(writes(t, booted)).toEqual([]);
    await click(button("Close"));
    expect(document.activeElement).toBe(action("project-wiki-index-open"));
    // Search notes opens the search, and closing returns focus there.
    await click(action("project-wiki-open"));
    await click(button("Close"));
    expect(document.activeElement).toBe(action("project-wiki-open"));
    expect(t.wikiNoteRequests).toHaveLength(2);
  });

  it("offers a setup preview when there is no wiki yet, and says it is missing", async () => {
    const t = transport("map-found", sampleWiki.overviewNone);
    t.override.projectToolsStatus = async ({ project_id }) => ({
      project_id,
      tools: sampleProjectTools.tools.map((card) => (card.id === "wiki" ? { ...card, state: "none" } : card)),
    });
    await mount(<App transport={t} />);
    await rail("wiki");
    expect(document.querySelector('[data-summary="wiki"] [data-chip]')?.textContent).toBe("Missing");
    expect(action("project-wiki-index-open")).toBeNull();
    expect(action("project-wiki-open").textContent).toBe("Preview wiki setup");
    await click(action("project-wiki-open"));
    expect(panel()).not.toBeNull();
    expect(document.activeElement).toBe(panel());
    expect(t.wikiNoteRequests).toEqual([]);
  });

  it("focuses the Impact Map explorer without querying or building", async () => {
    const t = transport();
    await mount(<App transport={t} />);
    const booted = t.calls.length;
    await rail("impact");
    await click(action("project-map-connections"));
    expect(document.activeElement).toBe(impact());
    expect(impact()?.querySelector("[data-reason]")).toBeNull();
    expect(writes(t, booted)).toEqual([]);
  });

  it("builds the map only when Build map is pressed while no map is stored", async () => {
    const t = transport("ready");
    await mount(<App transport={t} />);
    await rail("impact");
    expect(document.querySelector('[data-summary="impact-map"] [data-chip]')?.textContent).toBe("Missing");
    expect(t.calls).not.toContain("start_impact_map");
    await click(action("project-map-build"));
    expect(t.calls.filter((call) => call === "start_impact_map")).toHaveLength(1);
  });

  it("keeps open settings and takes the person to them instead of opening the wiki", async () => {
    const t = transport();
    await mount(<App transport={t} />);
    const booted = t.calls.length;
    await rail("project-tools");
    await click(document.getElementById("project-tool-edit-jev")!);
    const editor = document.querySelector<HTMLElement>(".tool-card[data-editing] .tool-settings")!;
    await rail("wiki");
    await click(action("project-wiki-open"));
    expect(editor.isConnected).toBe(true);
    expect(document.activeElement).toBe(editor);
    expect(panel()).toBeNull();
    expect(writes(t, booted)).toEqual([]);
  });

  it("drops the earlier project's late wiki answers after a switch", async () => {
    const t = transport();
    const late = deferred<ProjectWikiDto>();
    await mount(<App transport={t} />);
    await rail("wiki");
    t.override.projectWikiOverview = () => late.promise;
    await click(action("project-wiki-index-open"));
    t.override.projectOpenDialog = async () => secondProject;
    await click(projectButton());
    late.resolve({ ...sampleWiki.overviewReady, project_id: id });
    await click(document.body);
    expect(panel()).toBeNull();
    expect(t.wikiNoteRequests).toEqual([]);
  });

  it("does not take focus back from the explorer when the wiki answers late", async () => {
    const t = transport();
    const note = deferred<WikiNoteDto>();
    t.override.projectWikiNote = () => note.promise;
    await mount(<App transport={t} />);
    await rail("wiki");
    await click(action("project-wiki-index-open"));
    await rail("impact");
    await click(action("project-map-connections"));
    await emit(() => note.resolve(sampleWikiNote(id, "index.md")));
    expect(reader()?.querySelector(".explorer-focal")).not.toBeNull();
    expect(document.activeElement).toBe(impact());
  });

  it("keeps a reviewed wiki plan when the open button is pressed again", async () => {
    const t = transport("map-found", sampleWiki.overviewNone);
    await mount(<App transport={t} />);
    await rail("wiki");
    await click(action("project-wiki-open"));
    await click(button("Preview Setup"));
    const reads = t.calls.filter((call) => call === "project_wiki_overview").length;
    await click(action("project-wiki-open"));
    expect(panel()?.dataset.phase).toBe("review");
    expect(t.calls.filter((call) => call === "project_wiki_overview")).toHaveLength(reads);
  });
});
