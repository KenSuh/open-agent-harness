// 한국어: 제목 줄의 위키·영향 지도 바로가기 테스트 — 한 번 누르면 현재 프로젝트의 화면에 닿고, 열어 둔 편집과 다른 프로젝트의 늦은 답은 건드리지 않는다.
import { afterEach, describe, expect, it } from "vitest";
import { App } from "../src/App";
import type { ProjectWikiDto, WikiNoteDto } from "../src/contract";
import { button, click, emit, mount, projectButton, unmount } from "./support/dom";
import { createFakeTransport, deferred, sampleProject, sampleProjectTools, sampleWiki, type FakeTransport } from "./support/fakeTransport";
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

const wikiShortcut = () => document.getElementById("project-shortcut-wiki")!;
const mapShortcut = () => document.getElementById("project-shortcut-map")!;
const panel = () => document.querySelector<HTMLElement>(".wiki-panel");
const reader = () => document.querySelector<HTMLElement>(".wiki-explorer");
const impact = () => document.querySelector<HTMLElement>(".impact-explorer");
/** Every call that could write, build or start work. The app's own start-up reads are before `from`. */
const writes = (t: FakeTransport, from: number) => t.calls.slice(from).filter((call) => /start_|apply|save|impact/.test(call));

describe("project shortcuts", () => {
  it("are offered only with a project open, in the current language", async () => {
    await mount(<App transport={createFakeTransport({})} />);
    expect(document.getElementById("project-shortcut-wiki")).toBeNull();
    await unmount();
    await mount(<App transport={transport()} />);
    expect(wikiShortcut().textContent).toBe("Wiki");
    expect(mapShortcut().textContent).toBe("Impact Map");
  });

  it("opens the wiki's index from another page, again on each activation, and writes nothing", async () => {
    const t = transport();
    await mount(<App transport={t} />);
    const booted = t.calls.length;
    await click(wikiShortcut());
    expect(t.wikiNoteRequests).toEqual([{ project_id: id, input: { dir: "notes", note: "index.md" } }]);
    expect(reader()?.contains(document.activeElement)).toBe(true);
    await click(button("Back to Search"));
    expect(reader()).toBeNull();
    await click(wikiShortcut());
    expect(t.wikiNoteRequests).toHaveLength(2);
    expect(reader()).not.toBeNull();
    expect(writes(t, booted)).toEqual([]);
    // Closing returns focus to the button that opened the panel: the shortcut here, the card's button below.
    await click(button("Close"));
    expect(document.activeElement).toBe(wikiShortcut());
    await click(button("Wiki Setup & Search"));
    await click(button("Close"));
    expect(document.activeElement).toBe(button("Wiki Setup & Search"));
    await click(button("Wiki Setup & Search"));
    expect(reader()).toBeNull();
    expect(t.wikiNoteRequests).toHaveLength(2);
  });

  it("shows the panel's setup or search when there is no usable index", async () => {
    const t = transport("map-found", sampleWiki.overviewNone);
    await mount(<App transport={t} />);
    await click(wikiShortcut());
    expect(panel()).not.toBeNull();
    expect(document.activeElement).toBe(panel());
    expect(reader()).toBeNull();
    expect(t.wikiNoteRequests).toEqual([]);
  });

  it("focuses the Impact Map explorer without querying or building", async () => {
    const t = transport();
    await mount(<App transport={t} />);
    const booted = t.calls.length;
    await click(mapShortcut());
    expect(document.activeElement).toBe(impact());
    expect(impact()?.querySelector("[data-reason]")).toBeNull();
    wikiShortcut().focus();
    await click(mapShortcut());
    expect(document.activeElement).toBe(impact());
    expect(writes(t, booted)).toEqual([]);
  });

  it("offers Build in the explorer when no map is stored", async () => {
    const t = transport("ready");
    await mount(<App transport={t} />);
    const booted = t.calls.length;
    await click(mapShortcut());
    expect(document.activeElement).toBe(impact());
    expect(impact()?.querySelector('[data-reason="missing"] button')?.textContent).toBe("Build Impact Map");
    expect(writes(t, booted)).toEqual([]);
  });

  it("keeps open settings and takes the person to them instead of opening the wiki", async () => {
    const t = transport();
    await mount(<App transport={t} />);
    const booted = t.calls.length;
    await click(button("Project Tools"));
    await click(document.getElementById("project-tool-edit-jev")!);
    const editor = document.querySelector<HTMLElement>(".tool-card[data-editing] .tool-settings")!;
    wikiShortcut().focus();
    await click(wikiShortcut());
    expect(editor.isConnected).toBe(true);
    expect(document.activeElement).toBe(editor);
    expect(panel()).toBeNull();
    expect(writes(t, booted)).toEqual([]);
  });

  it("drops the earlier project's late wiki answers after a switch", async () => {
    const t = transport();
    const late = deferred<ProjectWikiDto>();
    t.override.projectWikiOverview = () => late.promise;
    await mount(<App transport={t} />);
    await click(wikiShortcut());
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
    await click(wikiShortcut());
    await click(mapShortcut());
    await emit(() => note.resolve(sampleWikiNote(id, "index.md")));
    expect(reader()?.querySelector(".explorer-focal")).not.toBeNull();
    expect(document.activeElement).toBe(impact());
  });

  it("keeps a reviewed wiki plan when the shortcut is pressed again", async () => {
    const t = transport("map-found", sampleWiki.overviewNone);
    await mount(<App transport={t} />);
    await click(wikiShortcut());
    await click(button("Preview Setup"));
    const reads = t.calls.filter((call) => call === "project_wiki_overview").length;
    await click(wikiShortcut());
    expect(panel()?.dataset.phase).toBe("review");
    expect(t.calls.filter((call) => call === "project_wiki_overview")).toHaveLength(reads);
  });
});
