// 한국어: 기존 문서 통합 테스트 — 위키 준비 전에는 열 수 없고, 열 때만 이름을 찾으며, 찾은 102개 전체를 한 요청으로 넘기고, 돌려받은 에이전트만 고를 수 있으며, 실제 진행 이벤트만 화면을 바꾸고, 중지·실패·다른 프로젝트 결과·프로젝트 전환은 성공으로 보이지 않는지 합성 프로젝트로 본다. 영향 지도의 실제 생성 시각과 확인된 그래프 수도 본다 (독립 테스트 전송 계층).
import { afterEach, describe, expect, it } from "vitest";
import { App } from "../src/App";
import type { ImpactMapRunDto, ProjectWikiDto, TaskEvent, WikiImportJev, WikiImportReply, WikiImportRunDto } from "../src/contract";
import { byText, click, emit, flush, mount, unmount } from "./support/dom";
import {
  createFakeTransport,
  deferred,
  sampleImportReply,
  sampleProject,
  sampleProjectTools,
  sampleWiki,
  type FakeTransport,
} from "./support/fakeTransport";

afterEach(async () => {
  await unmount();
});

const section = () => {
  const found = document.querySelector<HTMLElement>(".wiki-import");
  if (!found) throw new Error("no import section");
  return found;
};
const inImport = (text: string | RegExp): HTMLButtonElement => {
  const found = Array.from(section().querySelectorAll<HTMLButtonElement>("button")).find((node) =>
    typeof text === "string" ? node.textContent?.trim() === text : text.test(node.textContent ?? ""),
  );
  if (!found) throw new Error(`no import button ${String(text)}`);
  return found;
};
const imports = (t: FakeTransport) => t.wikiImportRequests.map((req) => req.input);
const boxes = () => Array.from(section().querySelectorAll<HTMLInputElement>('.wiki-import-list input[type="checkbox"]'));
const checked = () => boxes().filter((box) => box.checked).length;
const countLine = () => section().querySelector("[data-import-count]")?.textContent ?? "";
const heading = () => section().querySelector("h3")?.textContent ?? "";
const observedLine = () => section().querySelector("[data-import-observed]")?.textContent ?? null;
const alertText = () => section().querySelector('[role="alert"]')?.textContent ?? null;
const radios = () => Array.from(section().querySelectorAll<HTMLInputElement>('.wiki-import-agents input[type="radio"]'));
const startButton = () => section().querySelector<HTMLButtonElement>("[data-import-start]")!;
const runs = (t: FakeTransport) => t.wikiImportRunRequests;

async function type(element: HTMLInputElement | HTMLTextAreaElement, value: string) {
  const proto = element instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
  Object.getOwnPropertyDescriptor(proto, "value")!.set!.call(element, value);
  await emit(() => element.dispatchEvent(new Event("input", { bubbles: true })));
}

async function openPage(t: FakeTransport) {
  await mount(<App transport={t} />);
  // The existing-document integration lives on the Wiki page.
  await click(document.querySelector<HTMLElement>('.rail-item[data-page="wiki"]')!);
  return t;
}

/** A synthetic project whose card found the wiki folder and whose read-only wiki overview confirms it is ready. */
function withWiki() {
  const t = createFakeTransport({ project: sampleProject });
  t.override.projectWikiOverview = async ({ project_id }) => ({ ...sampleWiki.overviewReady, project_id });
  return t;
}

/** A synthetic project whose wiki card says no wiki folder was found. */
function withoutWiki() {
  const t = createFakeTransport({ project: sampleProject });
  t.override.projectToolsStatus = async ({ project_id }) => ({
    project_id,
    tools: sampleProjectTools.tools.map((card) => (card.id === "wiki" ? { ...card, state: "none" } : card)),
  });
  return t;
}

/** 102 eligible synthetic documents across two folders. */
const fixture102 = Array.from({ length: 102 }, (_, index) => `${index % 2 ? "docs" : "notes"}/doc-${String(index).padStart(3, "0")}.md`);

/** A ready wiki whose scan finds `paths` (complete) and whose options answer with these agents and Jev state. */
function withDocuments(paths: readonly string[], agents: { id: "claude" | "codex"; name: string }[] = [{ id: "claude", name: "Claude Code" }], jev: WikiImportJev = "off") {
  const t = withWiki();
  t.override.projectWikiImport = async (req) => {
    if (req.input.action === "scan") {
      const folder = req.input.folder ?? null;
      const found = folder ? paths.filter((path) => path.startsWith(`${folder}/`)) : [...paths];
      return { project_id: req.project_id, action: "scan", folder, paths: found, truncated: false, batch_limit: 24, needs_selection: found.length > 24 };
    }
    if (req.input.action === "options") return { project_id: req.project_id, action: "options", agents, jev };
    return sampleImportReply(req.project_id, req.input);
  };
  return t;
}

function doneEvent(data: Partial<WikiImportRunDto> = {}): TaskEvent<WikiImportRunDto> {
  return {
    event: "done",
    data: {
      project_id: sampleProject.id,
      documents: 102,
      notes: ["docs/wiki/imported/docs.md", "docs/wiki/imported/notes.md"],
      saved: ["docs/wiki/imported/docs.md", "docs/wiki/imported/notes.md"],
      reused: [],
      index_path: "docs/wiki/index.md",
      jev: "used",
      changed: true,
      ...data,
    },
  };
}

/** Opens the import, keeps the found list as selected, opens Integrate and picks the first agent. */
async function toChoice(t: FakeTransport) {
  await openPage(t);
  await click(inImport("Find Documents"));
  await click(section().querySelector<HTMLButtonElement>("[data-import-integrate]")!);
  if (radios()[0] && !radios()[0]!.checked) await click(radios()[0]!);
  return t;
}

const many = Array.from({ length: 200 }, (_, index) => `docs/note-${String(index).padStart(3, "0")}.md`);

describe("Existing-document import (standalone test transport)", () => {
  it("cannot be opened before the wiki is ready and reads nothing on its own", async () => {
    const t = await openPage(withoutWiki());
    expect(section().getAttribute("data-wiki-import")).toBe("unavailable");
    expect(section().textContent).toContain("Available once the wiki is ready.");
    expect(section().querySelector("button")).toBeNull();
    expect(imports(t)).toEqual([]);
  });

  it("is offered for a found folder only once the wiki overview confirms it, and otherwise leaves one Prepare This Project", async () => {
    // The card found a folder, but the overview does not confirm a ready wiki: nothing is offered here.
    const t = await openPage(createFakeTransport({ project: sampleProject }));
    await flush();
    expect(t.calls.filter((call) => call === "project_wiki_overview")).toHaveLength(1);
    expect(section().getAttribute("data-wiki-import")).toBe("unavailable");
    expect(section().querySelector("button")).toBeNull();
    // The Wiki page repeats no preparation; its one Prepare This Project is on the preparation's page.
    const prepares = () => Array.from(document.querySelectorAll("button")).filter((node) => node.textContent?.trim() === "Prepare This Project");
    expect(prepares()).toHaveLength(0);
    await click(document.querySelector<HTMLElement>(".prep-status")!);
    expect(prepares()).toHaveLength(1);
    await unmount();
    // A confirmed ready wiki keeps the import within reach, with no further reads.
    const ready = await openPage(withWiki());
    await flush();
    expect(section().getAttribute("data-wiki-import")).toBe("closed");
    expect(inImport("Find Documents")).toBeTruthy();
    await flush();
    expect(ready.calls.filter((call) => call === "project_wiki_overview")).toHaveLength(1);
  });

  it("follows this session's preparation over the card: a pending or attention wiki step does not offer the import", async () => {
    const t = createFakeTransport({ project: sampleProject });
    const held = deferred<ProjectWikiDto>();
    t.override.projectWikiOverview = () => held.promise;
    // The saved project is restored on start: its wiki step is still reading, and the card already found a folder.
    await openPage(t);
    const preparation = () => document.querySelector(".prep-status")?.getAttribute("data-prep");
    expect(preparation()).toBe("checking");
    expect(document.querySelector('[data-tool="wiki"]')).not.toBeNull();
    expect(section().getAttribute("data-wiki-import")).toBe("unavailable");
    await emit(() => held.resolve({ ...sampleWiki.overviewChoose, project_id: sampleProject.id }));
    expect(preparation()).toBe("attention");
    expect(section().getAttribute("data-wiki-import")).toBe("unavailable");
    expect(section().querySelector("button")).toBeNull();
  });

  it("selects all 102 found documents, sends them in one approved request, and lets only real progress events drive the screen", async () => {
    const t = withDocuments(fixture102, [{ id: "claude", name: "Claude Code" }, { id: "codex", name: "Codex" }], "ready");
    // The agent roster knows more agents than core says can run; only core's options may be offered.
    t.override.agentsList = async () => [];
    await openPage(t);
    expect(imports(t)).toEqual([]);
    await click(inImport("Find Documents"));
    expect(imports(t)).toEqual([{ action: "scan", folder: null }]);
    // No batch cap: the complete list starts fully selected and every row stays selectable.
    expect(boxes()).toHaveLength(102);
    expect(checked()).toBe(102);
    expect(boxes().some((box) => box.disabled)).toBe(false);
    expect(countLine()).toBe("Selected: 102 of 102");
    expect(section().textContent).not.toMatch(/of up to|batch is full/);
    await click(section().querySelector<HTMLButtonElement>("[data-import-clear]")!);
    expect(checked()).toBe(0);
    expect(section().querySelector("[data-import-integrate]")?.getAttribute("aria-disabled")).toBe("true");
    await click(inImport("Select All (102)"));
    expect(checked()).toBe(102);
    await click(inImport("Integrate Selected (102)"));
    expect(imports(t).at(-1)).toEqual({ action: "options" });
    expect(document.activeElement?.textContent).toBe("Choose an agent to integrate with");
    // Only the options core returned, and Jev's state, lead the choice; nothing starts before Start Integration.
    expect(radios().map((radio) => radio.parentElement?.textContent?.trim())).toEqual(["Claude Code", "Codex"]);
    expect(section().querySelector("[data-import-jev]")?.textContent).toBe("Jev takes part: it receives only short excerpts and the proposed topic to classify.");
    expect(startButton().getAttribute("aria-disabled")).toBe("true");
    await click(startButton());
    expect(runs(t)).toEqual([]);
    await click(radios()[1]!);
    const confirm = section().querySelector("[data-import-confirm]")?.textContent ?? "";
    // The agent gets the documents' text in bounded batches; only Jev gets short excerpts and the proposed topic.
    expect(confirm).toBe(
      "Start Integration sends the text of 102 documents to Codex in bounded batches for analysis, then saves wiki notes. The original documents are not changed. Jev receives only short excerpts and the proposed topic.",
    );
    expect(confirm).not.toContain("short excerpts of");
    expect(startButton().getAttribute("aria-describedby")).toBe(section().querySelector("[data-import-confirm]")?.id);
    await click(startButton());
    // The Jev state the person saw is bound to the approval.
    expect(runs(t)).toEqual([{ project_id: sampleProject.id, input: { folder: null, paths: fixture102, agent: "codex", approved: true, jev: "ready" } }]);
    expect(runs(t)[0]!.input.paths).toHaveLength(102);
    // Started, but no phase is claimed until the backend reports one.
    expect(heading()).toBe("Starting the integration…");
    expect(observedLine()).toBe("Waiting for the first update…");
    expect(document.activeElement?.textContent).toBe("Starting the integration…");
    expect(inImport("Close Import").getAttribute("aria-disabled")).toBe("true");
    expect(section().textContent).not.toContain("Documents integrated");
    await emit(() => t.emitWikiImportRun({ event: "progress", data: { phase: "wiki-read", done: 40, total: 102 } }));
    expect(heading()).toBe("Reading the documents");
    expect(observedLine()).toBe("40 of 102");
    expect(section().querySelector<HTMLProgressElement>(".wiki-import-progress progress")?.value).toBe(40);
    await emit(() => t.emitWikiImportRun({ event: "progress", data: { phase: "wiki-agent", done: 3, total: null } }));
    expect(heading()).toBe("The agent is analyzing");
    expect(observedLine()).toBe("3 so far");
    expect(section().querySelector(".wiki-import-progress progress")?.hasAttribute("value")).toBe(false);
    await emit(() => t.emitWikiImportRun({ event: "progress", data: { phase: "wiki-jev", done: 102, total: 102 } }));
    expect(heading()).toBe("Jev is classifying");
    await emit(() => t.emitWikiImportRun({ event: "progress", data: { phase: "wiki-write", done: 1, total: 2 } }));
    expect(heading()).toBe("Saving wiki notes");
    expect(observedLine()).toBe("1 of 2");
    const statusReads = t.calls.filter((call) => call === "project_tools_status").length;
    await emit(() => t.emitWikiImportRun(doneEvent()));
    expect(heading()).toBe("Documents integrated: 102");
    expect(document.activeElement?.textContent).toBe("Documents integrated: 102");
    expect(section().querySelector("[data-import-outcome]")?.textContent).toBe("Wiki notes: 2 — saved 2, reused 0");
    expect(Array.from(section().querySelectorAll("[data-import-notes] code")).map((node) => node.textContent)).toEqual([
      "docs/wiki/imported/docs.md",
      "docs/wiki/imported/notes.md",
    ]);
    expect(section().querySelector("[data-import-jev-result]")?.textContent).toBe("Jev classified the excerpts.");
    expect(t.calls.filter((call) => call === "project_tools_status").length).toBe(statusReads + 1);
    // No copy-and-paste step, and no old preview or apply request.
    expect(section().querySelector("textarea")).toBeNull();
    expect(imports(t).some((input) => input.action === "plan" || input.action === "apply" || input.action === "agent-request")).toBe(false);
    await click(inImport("Integrate More Documents"));
    expect(imports(t).at(-1)).toEqual({ action: "scan", folder: null });
  });

  it("reports a real mixed result: notes saved and reused, and the found documents left unselected, with paths collapsed", async () => {
    const t = withDocuments(["README.md", "docs/guide.md", "docs/old.md"]);
    await openPage(t);
    await click(inImport("Find Documents"));
    // Leave one found document out of the run.
    await click(boxes()[2]!);
    expect(countLine()).toBe("Selected: 2 of 3");
    await click(inImport("Integrate Selected (2)"));
    await click(startButton());
    expect(runs(t)[0]!.input.paths).toEqual(["README.md", "docs/guide.md"]);
    const saved = "docs/wiki/source-documents-doc-aaaaaaaaaaaaaaaaaaaaaaaa.md";
    const reused = "docs/wiki/source-documents-doc-bbbbbbbbbbbbbbbbbbbbbbbb.md";
    // The envelope core sends for a run that wrote one note and found the other already identical.
    const envelope: TaskEvent<WikiImportRunDto> = {
      event: "done",
      data: { project_id: sampleProject.id, documents: 2, notes: [saved, reused], saved: [saved], reused: [reused], index_path: "docs/wiki/index.md", jev: "off", changed: true },
    };
    await emit(() => t.emitWikiImportRun(envelope));
    expect(heading()).toBe("Documents integrated: 2");
    expect(section().querySelector("[data-import-outcome]")?.textContent).toBe("Wiki notes: 2 — saved 1, reused 1");
    expect(section().querySelector("[data-import-excluded-count]")?.textContent).toBe("Found but not selected: 1");
    expect(section().textContent).not.toContain("Nothing new was written");
    const notes = section().querySelector<HTMLDetailsElement>("details[data-import-notes]")!;
    const excluded = section().querySelector<HTMLDetailsElement>("details[data-import-excluded]")!;
    // Paths are details on request.
    expect(notes.open).toBe(false);
    expect(excluded.open).toBe(false);
    const list = (kind: string) => Array.from(section().querySelectorAll(`[data-import-list="${kind}"] code`)).map((node) => node.textContent);
    expect(list("saved")).toEqual([saved]);
    expect(list("reused")).toEqual([reused]);
    expect(list("not-selected")).toEqual(["docs/old.md"]);
    // A successful rerun that wrote nothing says so, with every note reused.
    await click(inImport("Integrate More Documents"));
    await click(inImport("Integrate Selected (3)"));
    await click(startButton());
    await emit(() =>
      t.emitWikiImportRun({ event: "done", data: { ...envelope.data, documents: 3, saved: [], reused: [saved, reused], changed: false } }),
    );
    expect(heading()).toBe("Documents checked: 3");
    expect(section().querySelector("[data-import-outcome]")?.textContent).toBe("Wiki notes: 2 — saved 0, reused 2");
    expect(section().textContent).toContain("The wiki already had these notes. Nothing new was written.");
    expect(section().querySelector("[data-import-excluded]")).toBeNull();
    expect(list("saved")).toEqual([]);
  });

  it("keeps folder scoping and lets a partial list be selected as shown without calling it the whole project", async () => {
    const t = withWiki();
    t.override.projectWikiImport = async (req) =>
      req.input.action === "scan"
        ? {
            project_id: req.project_id,
            action: "scan",
            folder: req.input.folder ?? null,
            paths: req.input.folder ? many.slice(0, 5) : many,
            truncated: !req.input.folder,
            batch_limit: 24,
            needs_selection: true,
          }
        : sampleImportReply(req.project_id, req.input);
    await openPage(t);
    await click(inImport("Find Documents"));
    expect(section().querySelector("[data-import-partial]")?.textContent).toContain("only part of this folder");
    expect(heading()).toBe("Documents shown: 200 (whole project, partial list)");
    expect(checked()).toBe(0);
    expect(countLine()).toBe("Selected: 0 of 200 shown");
    expect(inImport("Integrate Selected (0)").getAttribute("aria-disabled")).toBe("true");
    await click(inImport("Integrate Selected (0)"));
    expect(imports(t)).toHaveLength(1);
    // No cap of 24: every shown document can be chosen, one by one or all at once.
    for (const box of boxes().slice(0, 30)) await click(box);
    expect(checked()).toBe(30);
    await click(inImport("Select All Shown (200)"));
    expect(checked()).toBe(200);
    await click(inImport("Integrate Selected (200)"));
    expect(section().querySelector("[data-import-scope]")?.textContent).toContain("whole project (partial list)");
    await click(inImport("Back to Selection"));
    expect(checked()).toBe(200);
    await type(section().querySelector<HTMLInputElement>(".wiki-import-scope input")!, "docs");
    await click(inImport("Find Again"));
    expect(imports(t).at(-1)).toEqual({ action: "scan", folder: "docs" });
    expect(boxes()).toHaveLength(5);
    expect(checked()).toBe(5);
    expect(section().querySelector("[data-import-partial]")).toBeNull();
    await click(inImport("Integrate Selected (5)"));
    await click(radios()[0]!);
    await click(startButton());
    expect(runs(t)[0]!.input).toEqual({ folder: "docs", paths: many.slice(0, 5), agent: "claude", approved: true, jev: "off" });
  });

  it("offers no start without a runnable agent and checks again on request", async () => {
    const t = withDocuments(["README.md"], []);
    await toChoice(t);
    // Claude Code or Codex can run it, so the message names the concrete install and sign-in steps for both.
    expect(section().querySelector("[data-import-no-agent] p")?.textContent).toBe(
      "No agent can run this integration yet. It runs with a signed-in Claude Code or Codex. Install one of them and sign in (run claude auth login for Claude Code or codex login for Codex in a terminal), then check again. The agent sidebar shows whether each is installed and signed in.",
    );
    expect(Array.from(section().querySelectorAll("[data-import-no-agent] code")).map((node) => node.textContent)).toEqual(["claude auth login", "codex login"]);
    expect(radios()).toHaveLength(0);
    expect(startButton().getAttribute("aria-disabled")).toBe("true");
    await click(startButton());
    expect(runs(t)).toEqual([]);
    const asked = imports(t).filter((input) => input.action === "options").length;
    await click(inImport("Check Again"));
    expect(imports(t).filter((input) => input.action === "options").length).toBe(asked + 1);
  });

  it("says Jev is off or unavailable before the start, sends nothing for it, and tells whether an unavailable Jev run still completed", async () => {
    const off = withDocuments(["README.md"], [{ id: "claude", name: "Claude Code" }], "off");
    await toChoice(off);
    expect(section().querySelector("[data-import-jev]")?.textContent).toBe("Jev is off for this project. Nothing is sent to Jev.");
    expect(section().querySelector("[data-import-confirm]")?.textContent).not.toContain("Jev");
    // The approval carries the off state, so a later change in registration cannot send excerpts.
    await click(startButton());
    expect(runs(off)[0]!.input.jev).toBe("off");
    await unmount();
    const t = withDocuments(["README.md"], [{ id: "claude", name: "Claude Code" }], "unavailable");
    await toChoice(t);
    expect(section().querySelector("[data-import-jev]")?.textContent).toBe("Jev is unavailable right now, so this run goes without it.");
    expect(section().querySelector("[data-import-confirm]")?.textContent).not.toContain("Jev");
    await click(startButton());
    expect(runs(t)[0]!.input.jev).toBe("unavailable");
    expect(section().textContent).toContain("Jev: not taking part");
    await emit(() => t.emitWikiImportRun(doneEvent({ documents: 1, notes: ["docs/wiki/imported/project.md"], saved: ["docs/wiki/imported/project.md"], jev: "unavailable" })));
    expect(heading()).toBe("Documents integrated: 1");
    expect(section().querySelector("[data-import-jev-result]")?.textContent).toBe(
      "Jev could not be used or returned an error, so no Jev result is included. The integration itself completed.",
    );
  });

  it("stops cooperatively, never reports success, and keeps the scope and agent chosen", async () => {
    const t = withDocuments(fixture102);
    await toChoice(t);
    await click(startButton());
    await emit(() => t.emitWikiImportRun({ event: "progress", data: { phase: "wiki-agent", done: 10, total: 102 } }));
    await click(section().querySelector<HTMLButtonElement>("[data-import-stop]")!);
    expect(t.calls).toContain("task_cancel:wiki-import-1");
    // Asking to stop is not the end: the run's own event decides.
    expect(heading()).toBe("The agent is analyzing");
    expect(inImport("Stopping…").getAttribute("aria-disabled")).toBe("true");
    await emit(() => t.emitWikiImportRun({ event: "cancelled" }));
    expect(alertText()).toContain("The integration was stopped. Your selection is kept.");
    expect(section().textContent).not.toContain("Documents integrated");
    expect(radios()[0]!.checked).toBe(true);
    expect(startButton().getAttribute("aria-disabled")).toBe("false");
    // A late event of the stopped run changes nothing.
    await emit(() => t.emitWikiImportRun(doneEvent()));
    expect(section().textContent).not.toContain("Documents integrated");
    await click(inImport("Back to Selection"));
    expect(checked()).toBe(102);
  });

  it("keeps a run going while other pages are shown and shows its result on return, without asking it to stop", async () => {
    const t = withDocuments(fixture102);
    // Leaving before any run keeps nothing behind: the page is gone and reads nothing more.
    await openPage(t);
    await click(byText("button", "Team Workflow") as HTMLElement);
    expect(document.querySelector(".wiki-import")).toBeNull();
    await unmount();

    await toChoice(t);
    await click(startButton());
    await emit(() => t.emitWikiImportRun({ event: "progress", data: { phase: "wiki-agent", done: 37, total: 102 } }));
    // A real click moves focus to the button pressed; the helper only dispatches the click.
    const go = async (node: HTMLElement) => {
      node.focus();
      await click(node);
    };
    await go(byText("button", "Team Workflow") as HTMLElement);
    expect(document.getElementById("page-title")?.textContent).toBe("Team Workflow");
    expect(section().closest("[hidden]")).not.toBeNull();
    // The agent sidebar opens the Agents view; the run stays hidden there too.
    const agentsButton = Array.from(document.querySelectorAll<HTMLButtonElement>("section.roster button")).find((node) => node.textContent?.startsWith("Agents"))!;
    await go(agentsButton);
    expect(document.querySelectorAll("#page-title")).toHaveLength(1);
    expect(section().closest("[hidden]")).not.toBeNull();
    // The run's own events still arrive out of sight, and none of them moves focus.
    await emit(() => t.emitWikiImportRun({ event: "progress", data: { phase: "wiki-write", done: 0, total: null } }));
    await emit(() => t.emitWikiImportRun(doneEvent()));
    expect(document.activeElement).toBe(agentsButton);
    await go(document.querySelector<HTMLElement>('.rail-item[data-page="wiki"]')!);
    expect(section().closest("[hidden]")).toBeNull();
    expect(document.querySelectorAll(".wiki-import")).toHaveLength(1);
    expect(heading()).toBe("Documents integrated: 102");
    expect(section().querySelector("[data-import-notes]")?.textContent).toContain("docs/wiki/imported/docs.md");
    expect(t.calls.filter((call) => call.startsWith("task_cancel"))).toEqual([]);
    expect(runs(t)).toHaveLength(1);
  });

  it("asks a run to stop once its task id arrives when Stop came first", async () => {
    const t = withDocuments(["README.md"]);
    const id = deferred<string>();
    t.override.startProjectWikiImport = () => id.promise;
    await toChoice(t);
    await click(startButton());
    await click(section().querySelector<HTMLButtonElement>("[data-import-stop]")!);
    expect(t.calls.filter((call) => call.startsWith("task_cancel"))).toEqual([]);
    await emit(() => id.resolve("held-run"));
    expect(t.calls).toContain("task_cancel:held-run");
  });

  it("shows a failed or unstarted run as not finished, with the selection kept", async () => {
    const t = withDocuments(fixture102);
    await toChoice(t);
    await click(startButton());
    await emit(() => t.emitWikiImportRun({ event: "progress", data: { phase: "wiki-read", done: 5, total: 102 } }));
    await emit(() => t.emitWikiImportRun({ event: "failed", data: { code: "OAH_WIKI_IMPORT_AGENT", message: "the agent answer was not valid", hint: null } }));
    expect(alertText()).toContain("The integration did not finish. Your selection is kept.");
    expect(alertText()).toContain("OAH_WIKI_IMPORT_AGENT");
    expect(section().textContent).not.toContain("Documents integrated");
    expect(document.activeElement?.textContent).toBe("Choose an agent to integrate with");
    t.override.startProjectWikiImport = async () => {
      throw { code: "OAH_TASK_BUSY", message: "another run is in progress", hint: null };
    };
    await click(startButton());
    expect(alertText()).toContain("The integration did not start. Your selection is kept.");
    expect(alertText()).toContain("OAH_TASK_BUSY");
    await click(inImport("Back to Selection"));
    expect(checked()).toBe(102);
  });

  it("never shows a result for another project, before or after the project changes", async () => {
    const t = withDocuments(["README.md"]);
    await toChoice(t);
    await click(startButton());
    const statusReads = t.calls.filter((call) => call === "project_tools_status").length;
    await emit(() => t.emitWikiImportRun(doneEvent({ project_id: "another-project" })));
    expect(alertText()).toContain("The result was for another project, so it is not shown.");
    expect(section().textContent).not.toContain("Documents integrated");
    expect(t.calls.filter((call) => call === "project_tools_status").length).toBe(statusReads);

    // A run still going when the project changes is asked to stop, and its late result is never shown.
    await click(startButton());
    expect(runs(t)).toHaveLength(2);
    t.override.projectOpenDialog = async () => ({ ...sampleProject, id: "other-project" });
    await click(document.getElementById("project-open")!);
    await flush();
    expect(t.calls).toContain("task_cancel:wiki-import-2");
    await emit(() => t.emitWikiImportRun(doneEvent({ project_id: sampleProject.id }), 1));
    await emit(() => t.emitWikiImportRun(doneEvent({ project_id: "other-project" }), 1));
    expect(document.body.textContent).not.toContain("Documents integrated");
  });

  it("drops an options answer for another project and one that arrives after going back", async () => {
    const t = withDocuments(["README.md"]);
    const held = deferred<WikiImportReply>();
    const base = t.override.projectWikiImport!;
    t.override.projectWikiImport = async (req) => (req.input.action === "options" ? held.promise : base(req));
    await openPage(t);
    await click(inImport("Find Documents"));
    await click(inImport("Integrate Selected (1)"));
    expect(section().textContent).toContain("Checking which agents can run here…");
    await click(inImport("Back to Selection"));
    await emit(() => held.resolve({ project_id: sampleProject.id, action: "options", agents: [{ id: "claude", name: "Claude Code" }], jev: "ready" }));
    expect(radios()).toHaveLength(0);
    expect(section().getAttribute("data-wiki-import")).toBe("scanned");
    t.override.projectWikiImport = async (req) =>
      req.input.action === "options" ? { project_id: "another-project", action: "options", agents: [{ id: "claude", name: "Claude Code" }], jev: "ready" } : base(req);
    await click(inImport("Integrate Selected (1)"));
    expect(alertText()).toContain("The answer was for another project or plan");
    expect(radios()).toHaveLength(0);
    expect(startButton().getAttribute("aria-disabled")).toBe("true");
  });

  it("keeps a refused folder outside the project local and actionable", async () => {
    const t = withWiki();
    t.override.projectWikiImport = async (req) => {
      if (req.input.action === "scan" && req.input.folder === "../outside") {
        throw {
          code: "OAH_WIKI_IMPORT_INVALID",
          message: "choose a document folder inside the project, outside hidden, dependency and generated folders",
          hint: null,
        };
      }
      return sampleImportReply(req.project_id, req.input);
    };
    await openPage(t);
    await click(inImport("Find Documents"));
    await type(section().querySelector<HTMLInputElement>(".wiki-import-scope input")!, "../outside");
    await click(inImport("Find Again"));
    const alert = section().querySelector('[role="alert"]');
    expect(alert?.textContent).toContain("OAH_WIKI_IMPORT_INVALID");
    expect(alert?.textContent).toContain("choose a document folder inside the project");
    // The earlier list and its selection stay; nothing was started.
    expect(boxes()).toHaveLength(3);
    expect(runs(t)).toEqual([]);
  });

  it("ignores a scan answer for another project and a late scan after closing", async () => {
    const t = withWiki();
    const held = deferred<WikiImportReply>();
    t.override.projectWikiImport = async (req) => {
      if (req.input.action === "scan") return { ...sampleImportReply(req.project_id, req.input), project_id: "another-project" };
      return sampleImportReply(req.project_id, req.input);
    };
    await openPage(t);
    await click(inImport("Find Documents"));
    expect(alertText()).toContain("The answer was for another project or plan");
    expect(boxes()).toHaveLength(0);
    t.override.projectWikiImport = async () => held.promise;
    await click(inImport("Find Again"));
    await click(inImport("Close Import"));
    await emit(() => held.resolve(sampleImportReply(sampleProject.id, { action: "scan", folder: null })));
    expect(section().querySelector(".wiki-import-body")).toBeNull();
  });
});


describe("Impact Map facts (standalone test transport)", () => {
  function heldMaps(t: FakeTransport) {
    const sinks: ((event: TaskEvent<ImpactMapRunDto>) => void)[] = [];
    t.override.startImpactMap = async (_req, onEvent) => {
      sinks.push(onEvent);
      return `impact-${sinks.length}`;
    };
    return sinks;
  }
  const builtLine = () => document.querySelector('[data-step="impact-map"] [data-map-built]')?.textContent ?? null;

  it("shows the stored build time and a zero file count from the run, and verified graph counts only when available", async () => {
    const t = createFakeTransport({ project: sampleProject });
    t.override.projectWikiOverview = async ({ project_id }) => ({ ...sampleWiki.overviewReady, project_id });
    t.override.projectToolsStatus = async ({ project_id }) => ({
      project_id,
      tools: sampleProjectTools.tools.map((card) => (card.id === "impact-map" ? { ...card, state: "map-found" } : card)),
    });
    const sinks = heldMaps(t);
    await openPage(t);
    await flush();
    // The restore of the saved project only checks the stored map; a Refresh from the card answers here.
    expect(sinks).toHaveLength(1);
    await emit(() =>
      sinks[0]!({ event: "done", data: { project_id: sampleProject.id, action: "status", changed: false, graph: null, refusal: null } }),
    );
    await click(byText("button", "Refresh Impact Map") as HTMLElement);
    expect(sinks).toHaveLength(2);
    const stamp = "2026-11-30T08:15:00Z";
    await emit(() =>
      sinks[1]!({
        event: "done",
        data: {
          project_id: sampleProject.id,
          action: "refresh",
          changed: false,
          graph: "available",
          refusal: null,
          map: { updated_at: stamp, files: 0 },
          graph_summary: { nodes: 1234, edges: 5678 },
        },
      }),
    );
    const time = new Intl.DateTimeFormat("en", { dateStyle: "medium", timeStyle: "short" }).format(new Date(stamp));
    // The card says the map was current and when it was actually built, not when it was checked.
    expect(document.querySelector('[data-tool="impact-map"] .tool-status')?.textContent).toBe(
      `The Impact Map was already current. Nothing was rebuilt. Last built ${time} · 0 files.`,
    );
    expect(document.querySelector("[data-graph-summary]")?.textContent).toBe("Verified graph: 1,234 nodes and 5,678 edges.");
    // The preparation's page shows the same stored build time.
    await click(document.querySelector<HTMLElement>(".prep-status")!);
    expect(builtLine()).toBe(`Last built ${time} · 0 files.`);

    // An answer without facts (an older core) clears them: no time is made up from the check.
    await click(document.querySelector<HTMLElement>('.rail-item[data-page="impact"]')!);
    await click(byText("button", "Check Graphify") as HTMLElement);
    await emit(() =>
      sinks[2]!({ event: "done", data: { project_id: sampleProject.id, action: "status", changed: false, graph: "stale", refusal: null } }),
    );
    expect(document.querySelector("[data-graph-summary]")).toBeNull();
    await click(document.querySelector<HTMLElement>(".prep-status")!);
    expect(builtLine()).toBeNull();
  });
});


describe("Import with a signed-in Claude Code or Codex", () => {
  const both = [{ id: "claude" as const, name: "Claude Code" }, { id: "codex" as const, name: "Codex" }];

  it("offers both agents, preselects neither, and sends the chosen engine with a per-run approval", async () => {
    const t = withDocuments(["README.md"], both);
    await openPage(t);
    await click(inImport("Find Documents"));
    await click(section().querySelector<HTMLButtonElement>("[data-import-integrate]")!);
    expect(radios().map((radio) => radio.value)).toEqual(["claude", "codex"]);
    expect(radios().some((radio) => radio.checked)).toBe(false);
    expect(startButton().getAttribute("aria-disabled")).toBe("true");
    await click(startButton());
    expect(runs(t)).toEqual([]);
    await click(radios()[1]!);
    expect(section().querySelector("[data-import-confirm]")?.textContent).toContain("to Codex in bounded batches");
    await click(startButton());
    expect(runs(t)).toHaveLength(1);
    expect(runs(t)[0]!.input).toMatchObject({ agent: "codex", approved: true });
    await emit(() => t.emitWikiImportRun({ event: "failed", data: { code: "OAH_WIKI_IMPORT_AGENT", message: "x", hint: null } }));
    await click(radios()[0]!);
    expect(section().querySelector("[data-import-confirm]")?.textContent).toContain("to Claude Code in bounded batches");
    await click(startButton());
    expect(runs(t)).toHaveLength(2);
    expect(runs(t)[1]!.input).toMatchObject({ agent: "claude", approved: true });
  });

  it("offers only Codex when Claude Code cannot run, and never picks it without a press", async () => {
    const t = withDocuments(["README.md"], [{ id: "codex", name: "Codex" }]);
    await toChoice(t);
    expect(radios().map((radio) => radio.value)).toEqual(["codex"]);
    expect(radios()[0]!.checked).toBe(true);
    await click(startButton());
    expect(runs(t)[0]!.input).toMatchObject({ agent: "codex" });
  });

  it("shows core's four static agent errors as core wrote them, with the engine kept for another try", async () => {
    const errors = [
      "The selected agent is signed out for background use; sign in again or choose another agent",
      "The selected agent exited before completing the analysis; try again or choose another agent",
      "The selected agent returned too much output; choose fewer documents or another agent",
      "The selected agent could not start or finish; check its installation or choose another agent",
    ];
    for (const message of errors) {
      const t = withDocuments(["README.md"], both);
      await toChoice(t);
      await click(startButton());
      await emit(() => t.emitWikiImportRun({ event: "failed", data: { code: "OAH_WIKI_IMPORT_AGENT", message, hint: null } }));
      expect(alertText()).toContain(message);
      expect(alertText()).toContain("Your selection is kept.");
      expect(radios().map((radio) => radio.value)).toEqual(["claude", "codex"]);
      await unmount();
    }
  });
});
