// 한국어: 기존 문서 통합 테스트 — 위키 준비 전에는 열 수 없고, 열 때만 이름을 찾으며, 많은·잘린 목록은 아무것도 미리 고르지 않고, 미리 보기·적용이 고른 묶음과 초안 그대로 가는지, 바뀐 원문·밖을 가리키는 폴더·다른 프로젝트 응답·에이전트 초안을 합성 프로젝트로 본다. 영향 지도의 실제 생성 시각과 확인된 그래프 수도 본다 (독립 테스트 전송 계층).
import { afterEach, describe, expect, it } from "vitest";
import { App } from "../src/App";
import type { AgentStatusDto, ImpactMapRunDto, ProjectWikiDto, TaskEvent, WikiImportInput, WikiImportReply, WorkflowProjectReq } from "../src/contract";
import { byText, click, emit, flush, mount, unmount } from "./support/dom";
import {
  createFakeTransport,
  deferred,
  sampleImportReply,
  sampleImportRow,
  sampleProject,
  sampleProjectTools,
  sampleWiki,
  type FakeTransport,
} from "./support/fakeTransport";
import { syntheticAgents } from "./support/synthetic";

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

async function type(element: HTMLInputElement | HTMLTextAreaElement, value: string) {
  const proto = element instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
  Object.getOwnPropertyDescriptor(proto, "value")!.set!.call(element, value);
  await emit(() => element.dispatchEvent(new Event("input", { bubbles: true })));
}

async function openPage(t: FakeTransport) {
  await mount(<App transport={t} />);
  await click(byText("button", "Project Tools") as HTMLElement);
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
    expect(Array.from(document.querySelectorAll("button")).filter((node) => node.textContent?.trim() === "Prepare This Project")).toHaveLength(1);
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
    await openPage(t);
    await click(byText("button", "Prepare This Project") as HTMLElement);
    // The wiki step is still reading, and the card already found a folder.
    expect(document.querySelector('[data-step="wiki"]')?.getAttribute("data-status")).toBe("running");
    expect(document.querySelector('[data-tool="wiki"]')).not.toBeNull();
    expect(section().getAttribute("data-wiki-import")).toBe("unavailable");
    await emit(() => held.resolve({ ...sampleWiki.overviewChoose, project_id: sampleProject.id }));
    expect(document.querySelector('[data-step="wiki"]')?.getAttribute("data-status")).toBe("attention");
    expect(section().getAttribute("data-wiki-import")).toBe("unavailable");
    expect(section().querySelector("button")).toBeNull();
  });

  it("scans names on an explicit open, preselects a small complete list, previews grouped topics and applies exactly that preview", async () => {
    const t = await openPage(withWiki());
    expect(section().textContent).toContain("Import existing documents");
    // Opening the page reads nothing; the explicit click lists file names only.
    expect(imports(t)).toEqual([]);
    await click(inImport("Find Documents"));
    expect(imports(t)).toEqual([{ action: "scan", folder: null }]);
    expect(checked()).toBe(3);
    expect(countLine()).toBe("Selected: 3 of up to 24");
    await click(inImport("Preview Selected (3)"));
    expect(imports(t)[1]).toEqual({ action: "plan", folder: null, paths: ["README.md", "docs/design.md", "notes/meeting.txt"], draft: null });
    const topics = Array.from(section().querySelectorAll(".wiki-import-group h4")).map((node) => node.textContent);
    expect(topics).toEqual(["Project", "docs", "notes"]);
    expect(Array.from(section().querySelectorAll(".wiki-import-group code")).map((node) => node.textContent)).toEqual([
      "README.md",
      "docs/design.md",
      "notes/meeting.txt",
    ]);
    expect(section().textContent).toContain("New note: docs/wiki/source-documents-1.md");
    expect(document.activeElement?.textContent).toBe("Preview before applying");
    const statusReads = t.calls.filter((call) => call === "project_tools_status").length;
    await click(inImport("Apply to the Wiki"));
    const preview = sampleImportReply(sampleProject.id, imports(t)[1]!);
    expect(imports(t)[2]).toEqual({
      action: "apply",
      folder: null,
      paths: ["README.md", "docs/design.md", "notes/meeting.txt"],
      draft: null,
      plan_id: preview.action === "plan" ? preview.plan_id : "",
      approved: true,
    });
    expect(section().textContent).toContain("Added to the wiki");
    expect(section().textContent).toContain("The note is listed in the wiki index.");
    expect(section().textContent).toContain("Original documents: 3");
    expect(document.activeElement?.textContent).toBe("Added to the wiki");
    // The written note is followed by one more read of the cards, and nothing optional runs.
    expect(t.calls.filter((call) => call === "project_tools_status").length).toBe(statusReads + 1);
    expect(t.wikiIndexRequests).toEqual([]);
    expect(t.jevRequests).toEqual([]);
    expect(t.calls).not.toContain("start_impact_map");
    await click(inImport("Import Another Batch"));
    expect(imports(t)[3]).toEqual({ action: "scan", folder: null });
  });

  it("announces a partial large scan, preselects nothing, keeps the batch cap and narrows by folder", async () => {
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
    expect(checked()).toBe(0);
    expect(countLine()).toBe("Selected: 0 of up to 24");
    // Preview needs a selection: the button stays focusable but does nothing.
    expect(inImport("Preview Selected (0)").getAttribute("aria-disabled")).toBe("true");
    await click(inImport("Preview Selected (0)"));
    expect(imports(t)).toHaveLength(1);
    for (const box of boxes().slice(0, 24)) await click(box);
    expect(checked()).toBe(24);
    expect(countLine()).toContain("The batch is full.");
    expect(boxes()[24]!.disabled).toBe(true);
    await click(boxes()[24]!);
    expect(checked()).toBe(24);
    // Narrowing to a folder lists only it; a short list that still needs a choice preselects nothing.
    await type(section().querySelector<HTMLInputElement>(".wiki-import-scope input")!, "docs");
    await click(inImport("Find Again"));
    expect(imports(t)[1]).toEqual({ action: "scan", folder: "docs" });
    expect(boxes()).toHaveLength(5);
    expect(checked()).toBe(0);
    expect(section().querySelector("[data-import-partial]")).toBeNull();
  });

  it("shows an existing note as already imported and writes nothing on a repeated import", async () => {
    const t = withWiki();
    t.override.projectWikiImport = async (req) => {
      const reply = sampleImportReply(req.project_id, req.input);
      if (reply.action === "plan") return { ...reply, already_imported: true };
      if (reply.action === "apply") return { ...reply, changed: false };
      return reply;
    };
    await openPage(t);
    await click(inImport("Find Documents"));
    await click(inImport("Preview Selected (3)"));
    expect(section().textContent).toContain("This batch is already in the wiki. Applying again writes nothing.");
    const statusReads = t.calls.filter((call) => call === "project_tools_status").length;
    await click(inImport("Confirm Without Changes"));
    expect(section().textContent).toContain("Already in the wiki");
    expect(section().textContent).toContain("Nothing was written.");
    expect(t.calls.filter((call) => call === "project_tools_status").length).toBe(statusReads);
  });

  it("offers a new preview of the same selection when a source changed after the preview", async () => {
    const t = withWiki();
    t.override.projectWikiImport = async (req) => {
      if (req.input.action === "apply") throw { code: "OAH_PLAN_STALE", message: "docs/design.md changed after the preview", hint: null };
      return sampleImportReply(req.project_id, req.input);
    };
    await openPage(t);
    await click(inImport("Find Documents"));
    await click(boxes()[0]!);
    await click(inImport("Preview Selected (2)"));
    const apply = inImport("Apply to the Wiki");
    apply.focus();
    await click(apply);
    const alert = section().querySelector('[role="alert"]');
    expect(alert?.textContent).toContain("The documents or the wiki changed after the preview.");
    expect(alert?.textContent).toContain("OAH_PLAN_STALE");
    expect(document.activeElement).toBe(apply);
    await click(inImport("Preview Again"));
    expect(imports(t).at(-1)).toEqual({ action: "plan", folder: null, paths: ["docs/design.md", "notes/meeting.txt"], draft: null });
    expect(section().querySelector('[role="alert"]')).toBeNull();
  });

  it("previews the same documents locally again after an agent-built preview went stale, and starts the hand-off over", async () => {
    const t = withWiki();
    t.override.agentsList = async () => [{ ...syntheticAgents.claude, installed: true }];
    const draft = JSON.stringify({ source_id: "s1", rows: [] });
    t.override.projectWikiImport = async (req) => {
      if (req.input.action === "apply") throw { code: "OAH_PLAN_STALE", message: "docs/design.md changed after the preview", hint: null };
      return sampleImportReply(req.project_id, req.input);
    };
    await openPage(t);
    await click(inImport("Find Documents"));
    await click(inImport("Preview Selected (3)"));
    await click(inImport("Organize with an agent (optional)"));
    await click(section().querySelector<HTMLInputElement>('.wiki-import-handoff input[type="radio"]')!);
    await click(section().querySelector<HTMLInputElement>(".wiki-import-consent input")!);
    await click(inImport("Prepare Request"));
    const answer = Array.from(section().querySelectorAll<HTMLTextAreaElement>("textarea")).find((node) => !node.readOnly)!;
    await type(answer, draft);
    await click(inImport("Preview the Draft"));
    expect(section().textContent).toContain("Organized from the agent's pasted draft, checked by OAH.");
    await click(inImport("Apply to the Wiki"));
    expect(section().querySelector('[role="alert"]')?.textContent).toContain("The documents or the wiki changed after the preview.");
    const before = imports(t).length;
    await click(inImport("Preview Again"));
    // The old draft is not sent again: the same paths are read locally, without a draft.
    expect(imports(t)).toHaveLength(before + 1);
    expect(imports(t).at(-1)).toEqual({ action: "plan", folder: null, paths: ["README.md", "docs/design.md", "notes/meeting.txt"], draft: null });
    expect(imports(t).filter((input) => input.action === "plan" && input.draft === draft)).toHaveLength(1);
    expect(section().querySelector('[role="alert"]')).toBeNull();
    expect(section().textContent).toContain("Organized locally on this computer.");
    // The old request, pasted draft and scope acknowledgement are cleared; the agent can be asked again.
    expect(section().querySelector("textarea")).toBeNull();
    expect(section().querySelector<HTMLInputElement>(".wiki-import-consent input")?.checked).toBe(false);
    expect(inImport("Prepare Request").getAttribute("aria-disabled")).toBe("true");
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
    // The earlier list and its selection stay; nothing was previewed.
    expect(boxes()).toHaveLength(3);
    expect(imports(t).some((input) => input.action === "plan")).toBe(false);
  });

  it("ignores an answer for another project and a preview superseded by Back", async () => {
    const t = withWiki();
    const held = deferred<WikiImportReply>();
    t.override.projectWikiImport = async (req) => {
      if (req.input.action === "scan") return { ...sampleImportReply(req.project_id, req.input), project_id: "another-project" };
      return sampleImportReply(req.project_id, req.input);
    };
    await openPage(t);
    await click(inImport("Find Documents"));
    expect(section().querySelector('[role="alert"]')?.textContent).toContain("The answer was for another project or plan");
    expect(boxes()).toHaveLength(0);

    t.override.projectWikiImport = async (req) => (req.input.action === "plan" && !req.input.draft ? held.promise : sampleImportReply(req.project_id, req.input));
    await click(inImport("Find Again"));
    expect(boxes()).toHaveLength(3);
    await click(inImport("Preview Selected (3)"));
    // Closing the import while a preview is read drops the late answer.
    await click(inImport("Close Import"));
    await emit(() => held.resolve(sampleImportReply(sampleProject.id, { action: "plan", paths: ["README.md"] })));
    expect(section().querySelector(".wiki-import-preview")).toBeNull();
    expect(section().querySelector(".wiki-import-body")).toBeNull();
  });

  it("prepares a text-only request for a signed-in agent and previews its grouped draft before applying exactly that draft", async () => {
    const t = withWiki();
    const signedIn: AgentStatusDto = { ...syntheticAgents.claude, installed: true };
    const signedOut: AgentStatusDto = { ...syntheticAgents.codex, installed: true, sign_in: "signed-out" };
    t.override.agentsList = async () => [signedIn, signedOut];
    const draft = JSON.stringify({ source_id: "s1", rows: [] });
    t.override.projectWikiImport = async (req: WorkflowProjectReq<WikiImportInput>) => {
      const reply = sampleImportReply(req.project_id, req.input);
      if (reply.action === "plan" && req.input.action === "plan" && req.input.draft) {
        if (req.input.draft === "not json") throw { code: "OAH_WIKI_IMPORT_INVALID", message: "the draft is not one JSON object", hint: null };
        return {
          ...reply,
          rows: req.input.paths.map((path) => sampleImportRow(path, path.endsWith(".txt") ? "Meetings" : "Design")),
        };
      }
      return reply;
    };
    await openPage(t);
    await click(inImport("Find Documents"));
    await click(inImport("Preview Selected (3)"));
    const local = imports(t)[1]!;
    const localPlan = sampleImportReply(sampleProject.id, local);
    const agentCalls = t.calls.filter((call) => call === "agents_list").length;
    await click(inImport("Organize with an agent (optional)"));
    expect(t.calls.filter((call) => call === "agents_list").length).toBe(agentCalls + 1);
    expect(section().textContent).toContain("OAH sends nothing and starts no agent.");
    // Only installed, signed-in agents can be chosen.
    const radios = Array.from(section().querySelectorAll<HTMLInputElement>('.wiki-import-handoff input[type="radio"]'));
    expect(radios.map((radio) => radio.parentElement?.textContent?.trim())).toEqual([signedIn.name]);
    await click(radios[0]!);
    await click(inImport("Prepare Request"));
    expect(imports(t)).toHaveLength(2);
    await click(section().querySelector<HTMLInputElement>(".wiki-import-consent input")!);
    await click(inImport("Prepare Request"));
    expect(imports(t)[2]).toEqual({
      action: "agent-request",
      folder: null,
      paths: ["README.md", "docs/design.md", "notes/meeting.txt"],
      plan_id: localPlan.action === "plan" ? localPlan.plan_id : "",
      agent: "claude",
      approved: true,
    });
    expect(section().querySelector<HTMLTextAreaElement>("textarea[readonly]")?.value).toBe("Organize 3 excerpts. Reply with JSON.");
    // A broken draft keeps the selection and offers both ways on.
    const answer = Array.from(section().querySelectorAll<HTMLTextAreaElement>("textarea")).find((node) => !node.readOnly)!;
    await type(answer, "not json");
    await click(inImport("Preview the Draft"));
    expect(section().querySelector('[role="alert"]')?.textContent).toContain("The pasted draft could not be used. Your selection is kept.");
    expect(inImport("Try the Draft Again")).toBeTruthy();
    expect(inImport("Use Local Organization")).toBeTruthy();
    await type(answer, draft);
    await click(inImport("Try the Draft Again"));
    expect(imports(t).at(-1)).toEqual({ action: "plan", folder: null, paths: ["README.md", "docs/design.md", "notes/meeting.txt"], draft });
    expect(Array.from(section().querySelectorAll(".wiki-import-group h4")).map((node) => node.textContent)).toEqual(["Design", "Meetings"]);
    expect(section().textContent).toContain("Organized from the agent's pasted draft, checked by OAH.");
    const draftPlan = sampleImportReply(sampleProject.id, imports(t).at(-1)!);
    await click(inImport("Apply to the Wiki"));
    expect(imports(t).at(-1)).toEqual({
      action: "apply",
      folder: null,
      paths: ["README.md", "docs/design.md", "notes/meeting.txt"],
      draft,
      plan_id: draftPlan.action === "plan" ? draftPlan.plan_id : "",
      approved: true,
    });
    // Nothing was ever rendered as markup: the summaries and the request are text.
    expect(section().querySelector("script, iframe")).toBeNull();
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
    await click(byText("button", "Prepare This Project") as HTMLElement);
    await flush();
    expect(sinks).toHaveLength(1);
    const stamp = "2026-11-30T08:15:00Z";
    await emit(() =>
      sinks[0]!({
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
    expect(builtLine()).toBe(`Last built ${time} · 0 files.`);
    // The card says the map was current and when it was actually built, not when it was checked.
    expect(document.querySelector('[data-tool="impact-map"] .tool-status')?.textContent).toBe(
      `The Impact Map was already current. Nothing was rebuilt. Last built ${time} · 0 files.`,
    );
    expect(document.querySelector("[data-graph-summary]")?.textContent).toBe("Verified graph: 1,234 nodes and 5,678 edges.");

    // An answer without facts (an older core) clears them: no time is made up from the check.
    await click(byText("button", "Check Graphify") as HTMLElement);
    await emit(() =>
      sinks[1]!({ event: "done", data: { project_id: sampleProject.id, action: "status", changed: false, graph: "stale", refusal: null } }),
    );
    expect(builtLine()).toBeNull();
    expect(document.querySelector("[data-graph-summary]")).toBeNull();
  });
});
