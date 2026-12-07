// 한국어: 프로젝트 탐색기 테스트 — 위키 노트를 열고 관계를 골라 따라가며, 영향 지도 파일·DB 대상을 쪽 단위로 읽고, 낡은·없는 지도와 잘못된 대상, 유니코드 경로, 많은 관계, 늦게 온 답과 프로젝트 변경을 본다 (독립 테스트 전송 계층, 쓰기 없음).
import { afterEach, describe, expect, it } from "vitest";
import { App } from "../src/App";
import type { ImpactMapRunDto, ImpactQueryDto, TaskEvent, WikiNoteDto } from "../src/contract";
import { button, byText, click, emit, mount, projectButton, unmount } from "./support/dom";
import { createFakeTransport, deferred, sampleProject, sampleProjectTools, sampleWiki, type FakeTransport } from "./support/fakeTransport";
import { sampleImpactQuery, sampleWikiNote } from "./support/explorerSamples";

afterEach(async () => {
  await unmount();
});

const id = sampleProject.id;
const secondProject = { ...sampleProject, id: "second-project", root: "/example/second" };

function transport(): FakeTransport {
  const t = createFakeTransport({ project: sampleProject });
  t.override.projectToolsStatus = async ({ project_id }) => ({
    project_id,
    tools: sampleProjectTools.tools.map((card) => (card.id === "impact-map" ? { ...card, state: "map-found" } : card)),
  });
  t.override.projectWikiOverview = async ({ project_id }) => ({ ...sampleWiki.overviewReady, project_id });
  return t;
}

async function openPage(t: FakeTransport = transport()) {
  await mount(<App transport={t} />);
  await click(button("Project Tools"));
  return t;
}

async function type(element: HTMLInputElement, value: string) {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(element, value);
  await emit(() => element.dispatchEvent(new Event("input", { bubbles: true })));
}

async function choose(element: HTMLSelectElement, value: string) {
  Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")!.set!.call(element, value);
  await emit(() => element.dispatchEvent(new Event("change", { bubbles: true })));
}

const wiki = () => document.querySelector<HTMLElement>(".wiki-explorer");
const impact = () => document.querySelector<HTMLElement>(".impact-explorer")!;
const group = (root: HTMLElement | null, name: string) =>
  Array.from(root?.querySelectorAll<HTMLElement>(".explorer-group") ?? []).find((node) => node.querySelector("h6")?.firstChild?.textContent?.trim() === name) ?? null;
const items = (node: HTMLElement | null) => Array.from(node?.querySelectorAll<HTMLButtonElement>(".explorer-item") ?? []);
const itemTexts = (node: HTMLElement | null) => items(node).map((item) => item.querySelector("code")?.textContent);
const focal = (root: HTMLElement | null) => root?.querySelector(".explorer-focal h6")?.textContent ?? "";
const within = (root: HTMLElement | null, label: string | RegExp) =>
  Array.from(root?.querySelectorAll<HTMLButtonElement>("button") ?? []).find((node) =>
    typeof label === "string" ? node.textContent?.trim() === label : label.test(node.textContent ?? ""),
  ) ?? null;
const target = () => impact().querySelector<HTMLInputElement>('input[type="text"]')!;

async function openWikiNote(t?: FakeTransport) {
  const used = await openPage(t);
  await click(button("Wiki Setup & Search"));
  await click(button("Open index.md"));
  return used;
}

async function explore(subject: string) {
  await type(target(), subject);
  await click(within(impact(), "Explore")!);
}

describe("Wiki note explorer", () => {
  it("opens a real note, shows its links grouped by certainty and follows a selected relation", async () => {
    const t = await openWikiNote();
    expect(t.wikiNoteRequests).toEqual([{ project_id: id, input: { dir: "notes", note: "index.md" } }]);
    expect(focal(wiki())).toBe("동네서점 위키");
    expect(wiki()?.querySelector(".explorer-text")?.textContent).toContain("[[2026-출시-계획]]");
    expect(itemTexts(group(wiki(), "Links to notes"))).toEqual(["결정/2026-출시-계획.md", "결정/결제-점검.md", "허브.md"]);
    expect(itemTexts(group(wiki(), "Ambiguous links"))).toEqual(["[[회의록]]"]);
    // The picture is decorative; every relation is a button in a list.
    expect(wiki()?.querySelector("svg")?.getAttribute("aria-hidden")).toBe("true");

    const first = items(group(wiki(), "Links to notes"))[0]!;
    await click(first);
    expect(first.getAttribute("aria-expanded")).toBe("true");
    expect(wiki()?.querySelector(".explorer-card")?.textContent).toContain("A note of this wiki.");
    await click(within(wiki(), "Open this note")!);
    expect(t.wikiNoteRequests.at(-1)?.input.note).toBe("결정/2026-출시-계획.md");
    expect(focal(wiki())).toBe("2026 출시 계획");
    expect(document.activeElement).toBe(wiki()?.querySelector(".explorer-focal h6"));
    expect(itemTexts(group(wiki(), "Broken links"))).toEqual(["없는-노트", "../../../README.md"]);
    expect(itemTexts(group(wiki(), "May link here"))).toEqual(["회의/2026-02-03.md:2"]);
    expect(Array.from(wiki()!.querySelectorAll(".explorer-trail code")).map((node) => node.textContent)).toEqual(["index.md", "결정/2026-출시-계획.md"]);

    // An ambiguous link lists the candidates and opens the one chosen.
    await click(items(group(wiki(), "Ambiguous links"))[0]!);
    expect(within(wiki(), "Open 회의/회의록.md")).not.toBeNull();
    await click(within(wiki(), "Back")!);
    expect(focal(wiki())).toBe("동네서점 위키");
    await click(within(wiki(), "Back to Search")!);
    expect(wiki()).toBeNull();
    expect(document.querySelector(".wiki-search")).not.toBeNull();
  });

  it("keeps a high-fanout note reachable a step at a time and filters by Unicode name in either form", async () => {
    const t = await openWikiNote();
    await click(items(group(wiki(), "Links to notes")).find((item) => item.textContent === "허브.md")!);
    await click(within(wiki(), "Open this note")!);
    expect(focal(wiki())).toBe("모든 노트");
    const hub = () => group(wiki(), "Links to notes");
    expect(hub()?.querySelector(".explorer-count")?.textContent).toBe("140");
    expect(items(hub())).toHaveLength(20);
    expect(Number(wiki()?.querySelector("svg")?.getAttribute("data-dots"))).toBeLessThanOrEqual(24);
    for (let shown = 20; shown < 140; shown += 20) await click(within(hub(), "Show 20 more")!);
    expect(items(hub())).toHaveLength(140);
    expect(within(hub(), /Show \d+ more/)).toBeNull();
    expect(new Set(itemTexts(hub())).size).toBe(140);

    const filter = wiki()!.querySelector<HTMLInputElement>('input[type="search"]')!;
    await type(filter, "노트-13".normalize("NFD"));
    expect(itemTexts(hub())).toEqual(Array.from({ length: 10 }, (_, n) => `노트/노트-13${n}.md`));
    expect(t.wikiNoteRequests).toHaveLength(2);
  });

  it("lists every file of an ambiguous name but offers to open only notes", async () => {
    const t = transport();
    t.override.projectWikiNote = async (req) => {
      const note = sampleWikiNote(req.project_id, "index.md");
      // Core decides what opens: the attachments have no action, the note has one.
      const candidates = [{ path: "a/logo.png", open: null }, { path: "b/logo.png", open: null }, { path: "c/logo.MD", open: "c/logo.MD" }];
      return { ...note, links: [{ target: "logo", wiki: true, line: 3, count: 1, state: "ambiguous" as const, path: null, open: null, candidates, candidates_total: 4 }] };
    };
    await openWikiNote(t);
    await click(items(group(wiki(), "Ambiguous links"))[0]!);
    expect(Array.from(wiki()!.querySelectorAll(".explorer-candidates li")).map((node) => node.textContent)).toEqual(["a/logo.png", "b/logo.png", "Open c/logo.MD"]);
    expect(Array.from(wiki()!.querySelectorAll(".explorer-candidates button")).map((node) => node.textContent)).toEqual(["Open c/logo.MD"]);
    expect(wiki()?.textContent).toContain("And 1 more.");
  });

  it("offers Open only where core approves it: a Unicode note opens and a refused Markdown path stays listed", async () => {
    const wide = "a/retry\uFF0E\uFF4D\uFF44";
    const long = ["l".repeat(100), "m".repeat(100), "n".repeat(100), "o".repeat(112), "retry.md"].join("/");
    const t = transport();
    t.override.projectWikiNote = async (req) => {
      const base = sampleWikiNote(req.project_id, "index.md");
      if (req.input.note === wide) return { ...base, path: wide, title: "Wide", links: [], backlinks: [], links_total: 0, backlinks_total: 0 };
      const candidates = [{ path: wide, open: wide }, { path: "b/retry.md", open: "b/retry.md" }, { path: "c/retry", open: null }, { path: "d/retry.md/", open: null }, { path: long, open: null }];
      return {
        ...base,
        links: [
          { target: "retry", wiki: true, line: 2, count: 1, state: "ambiguous" as const, path: null, open: null, candidates, candidates_total: 5 },
          { target: long.slice(0, 300), wiki: false, line: 3, count: 1, state: "note" as const, path: long, open: null, candidates: [], candidates_total: 0 },
        ],
        links_total: 2,
        backlinks: [{ path: long, open: null, title: "Long", line: 2, count: 1, state: "confirmed" as const }],
        backlinks_total: 1,
      };
    };
    await openWikiNote(t);
    await click(items(group(wiki(), "Ambiguous links"))[0]!);
    expect(Array.from(wiki()!.querySelectorAll(".explorer-candidates li")).map((node) => node.textContent)).toEqual(["Open " + wide, "Open b/retry.md", "c/retry", "d/retry.md/", long]);
    expect(Array.from(wiki()!.querySelectorAll(".explorer-candidates button")).map((node) => node.textContent)).toEqual(["Open " + wide, "Open b/retry.md"]);

    // The refused Markdown path is still a note link and a backlink with its evidence, but has no action.
    await click(items(group(wiki(), "Links to notes"))[0]!);
    expect(wiki()?.querySelector(".explorer-card")?.textContent).toContain("A note of this wiki.");
    expect(within(wiki(), "Open this note")).toBeNull();
    await click(items(group(wiki(), "Linked from"))[0]!);
    expect(wiki()?.querySelector(".explorer-card")?.textContent).toContain("This note links here on line 2.");
    expect(within(wiki(), "Open this note")).toBeNull();
    expect(itemTexts(group(wiki(), "Linked from"))).toEqual([long + ":2"]);

    // The server-approved Unicode spelling opens with the argument core gave.
    await click(items(group(wiki(), "Ambiguous links"))[0]!);
    await click(within(wiki(), "Open " + wide)!);
    expect(t.wikiNoteRequests.at(-1)?.input).toEqual({ dir: "notes", note: wide });
    expect(focal(wiki())).toBe("Wide");
  });

  it("opens a search hit only with the open path core gives and keeps a hit without one as evidence", async () => {
    // Hits as core answers them: a colliding spelling and an over-long Markdown path have no open path; a fullwidth .md does.
    const wide = "w/wide\uFF0E\uFF4D\uFF44";
    const long = ["l".repeat(100), "m".repeat(100), "n".repeat(100), "o".repeat(112), "retry.md"].join("/");
    const t = transport();
    t.override.projectWikiSearch = async ({ project_id }) => ({
      ...sampleWiki.search,
      project_id,
      truncated: false,
      skipped: [],
      skipped_total: 0,
      hits: [
        { file: "a/retry.md", open: null, line: 2, heading: "Note", context: "needle here" },
        { file: "b/retry.md", open: "b/retry.md", line: 2, heading: "Note", context: "needle here" },
        { file: long, open: null, line: 2, heading: "Note", context: "needle here" },
        { file: wide, open: wide, line: 2, heading: "Note", context: "needle here" },
      ],
    });
    t.override.projectWikiNote = async (req) => ({
      ...sampleWikiNote(req.project_id, "index.md"),
      path: req.input.note,
      title: "Opened " + req.input.note,
      links: [],
      backlinks: [],
      links_total: 0,
      backlinks_total: 0,
    });
    await openPage(t);
    await click(button("Wiki Setup & Search"));
    await type(document.getElementById("project-wiki-query") as HTMLInputElement, "needle");
    await click(button("Search"));
    const hits = Array.from(document.querySelectorAll<HTMLElement>(".wiki-hits li"));
    expect(hits.map((hit) => hit.querySelector("code")?.textContent)).toEqual(["a/retry.md:2", "b/retry.md:2", long + ":2", wide + ":2"]);
    expect(hits.map((hit) => hit.querySelector(".wiki-hit-open") !== null)).toEqual([false, true, false, true]);
    for (const hit of hits) {
      expect(hit.textContent).toContain("under “Note”");
      expect(hit.querySelector(".wiki-hit-context")?.textContent).toBe("needle here");
    }
    expect(document.querySelector(".wiki-search-status")?.textContent).toBe("4 matches for “needle” in 42 files.");
    await click(hits[3]!.querySelector<HTMLButtonElement>(".wiki-hit-open")!);
    expect(t.wikiNoteRequests).toEqual([{ project_id: id, input: { dir: "notes", note: wide } }]);
    expect(focal(wiki())).toBe("Opened " + wide);
  });

  it("explains a missing note and recovers through Try Again or the wiki index", async () => {
    const t = await openPage();
    await click(button("Wiki Setup & Search"));
    await click(button("Search"));
    const query = document.getElementById("project-wiki-query") as HTMLInputElement;
    await type(query, "release");
    await click(button("Search"));
    await click(document.querySelector<HTMLButtonElement>(".wiki-hit-open")!);
    expect(t.wikiNoteRequests.at(-1)?.input).toEqual({ dir: "notes", note: "decisions/2026-release.md" });
    expect(wiki()?.querySelector('[role="alert"]')?.textContent).toContain("This note is not in the wiki now.");
    expect(wiki()?.textContent).toContain("OAH_WIKI_NOTE_MISSING");
    await click(within(wiki(), "Try Again")!);
    expect(t.wikiNoteRequests).toHaveLength(2);
    await click(within(wiki(), "Open index.md")!);
    expect(focal(wiki())).toBe("동네서점 위키");
  });

  it("drops a late answer for an earlier note and an answer for another project", async () => {
    const t = transport();
    const late = deferred<WikiNoteDto>();
    t.override.projectWikiNote = () => late.promise;
    await openWikiNote(t);
    expect(wiki()?.querySelector('[role="status"]')?.textContent).toBe("Opening index.md…");
    await click(within(wiki(), "Back to Search")!);
    t.override.projectWikiNote = async (req) => sampleWikiNote(req.project_id, "결정/결제-점검.md");
    await click(button("Open index.md"));
    expect(focal(wiki())).toBe("결제 모듈 점검");
    await emit(() => late.resolve(sampleWikiNote(id, "허브.md")));
    expect(focal(wiki())).toBe("결제 모듈 점검");

    t.override.projectWikiNote = async (req) => sampleWikiNote("another", req.input.note);
    await click(within(wiki(), "Back to Search")!);
    await click(button("Open index.md"));
    expect(focal(wiki())).toBe("");
    expect(wiki()?.textContent).toContain("The answer was for another project, so it is not used.");
  });
});

describe("Impact Map explorer", () => {
  it("reads a file's neighbourhood a page at a time, keeps confidence apart and reaches every row once", async () => {
    const t = await openPage();
    expect(t.impactQueryRequests).toEqual([]);
    await explore(" src/checkout/payment.ts ");
    expect(t.impactQueryRequests).toEqual([{ project_id: id, input: { target: "src/checkout/payment.ts", offset: 0, group: null } }]);
    expect(focal(impact())).toBe("src/checkout/payment.ts");
    const count = (name: string) => group(impact(), name)?.querySelector(".explorer-count")?.textContent;
    expect([count("Confirmed"), count("Linked"), count("Possible")]).toEqual(["3", "60", "75"]);
    expect(impact().textContent).toContain("50 of 138 loaded.");
    await click(within(impact(), "Load 50 more from the map")!);
    expect(t.impactQueryRequests.at(-1)?.input).toEqual({ target: "src/checkout/payment.ts", offset: 50, group: null });
    await click(within(impact(), "Load 38 more from the map")!);
    expect(within(impact(), /Load \d+ more/)).toBeNull();
    const all = [...items(group(impact(), "Confirmed")), ...items(group(impact(), "Linked")), ...items(group(impact(), "Possible"))];
    // Each group shows twenty at first; the rest are a "Show more" away.
    for (const name of ["Linked", "Possible"]) {
      while (within(group(impact(), name), /Show \d+ more/)) await click(within(group(impact(), name), /Show \d+ more/)!);
    }
    const every = [...items(group(impact(), "Confirmed")), ...items(group(impact(), "Linked")), ...items(group(impact(), "Possible"))];
    expect(all.length).toBeLessThan(every.length);
    expect(every).toHaveLength(138);
    expect(new Set(every.map((item) => item.textContent)).size).toBe(138);
    expect(impact().querySelector(".explorer-coverage-list summary")?.textContent).toBe("Coverage: incomplete, see what is left out");
    expect(impact().querySelector(".explorer-coverage-list")?.textContent).toContain("payment (34)");
    expect(impact().querySelector(".explorer-coverage-list")?.textContent).toContain("SQL regions not fully parsed: 2.");
  });

  it("shows a row's source and confidence and drills into a database table it names", async () => {
    const t = await openPage();
    await explore("src/checkout/payment.ts");
    const linked = items(group(impact(), "Linked"))[0]!;
    await click(linked);
    const card = impact().querySelector(".explorer-card")!;
    expect(card.textContent).toContain("Linked: A deterministic reference");
    expect(card.textContent).toContain("Database graph");
    await click(within(impact(), "Explore db_table:orders")!);
    expect(t.impactQueryRequests.at(-1)?.input).toEqual({ target: "db_table:orders", offset: 0, group: null });
    expect(focal(impact())).toBe("db_table:orders");
    expect(impact().querySelector(".explorer-focal p")?.textContent).toContain("Database table");
    await click(items(group(impact(), "Possible"))[0]!);
    await click(within(impact(), "Explore db_routine:monthly_report")!);
    expect(impact().textContent).toContain("The map's database graph has no such table or routine at this commit.");
    await click(within(impact(), "Back")!);
    expect(focal(impact())).toBe("db_table:orders");

    await choose(impact().querySelector("select")!, "possible");
    expect(t.impactQueryRequests.at(-1)?.input).toEqual({ target: "db_table:orders", offset: 0, group: "possible" });
    expect(items(group(impact(), "Linked"))).toHaveLength(0);
    expect(itemTexts(group(impact(), "Possible"))).toEqual(["db/migrations/020_report.sql:3"]);
  });

  it("keeps the reason and Refresh in view for a map from another version, and builds a missing one", async () => {
    const t = transport();
    const stale: ImpactQueryDto = {
      ...sampleImpactQuery(id, { target: "src/checkout/payment.ts", offset: 0, group: null }),
      state: "stale",
    };
    stale.query = { ...stale.query!, known: false, total: 0, matched: 0, rows: [], counts: { pin: 0, exec: 0, link: 0, mention: 0 }, coverage: { ...stale.query!.coverage, map: "stale", map_reason: "tool-changed" } };
    t.override.projectImpactQuery = async () => stale;
    let deliver: (event: TaskEvent<ImpactMapRunDto>) => void = () => undefined;
    t.override.startImpactMap = async (req, onEvent) => {
      expect(req.input.action).toBe("refresh");
      deliver = onEvent;
      return "impact-9";
    };
    await openPage(t);
    await explore("src/checkout/payment.ts");
    const problem = impact().querySelector<HTMLElement>(".explorer-problem")!;
    expect(problem.dataset.reason).toBe("tool-changed");
    expect(problem.textContent).toContain("made by another OAH version");
    await click(within(problem, "Refresh Impact Map")!);
    expect(t.calls).toContain("start_impact_map");
    t.override.projectImpactQuery = async (req) => sampleImpactQuery(req.project_id, req.input);
    const asked = t.impactQueryRequests.length;
    await emit(() => deliver({ event: "done", data: { project_id: id, action: "refresh", changed: true, graph: "absent", refusal: null } }));
    expect(t.impactQueryRequests.length).toBe(asked + 1);
    expect(focal(impact())).toBe("src/checkout/payment.ts");

    t.override.projectImpactQuery = async (req) => ({ ...stale, project_id: req.project_id, state: "missing", query: { ...stale.query!, coverage: { ...stale.query!.coverage, map: "missing", map_reason: "missing" } } });
    await explore("docs/안내.md");
    expect(within(impact().querySelector(".explorer-problem"), "Build Impact Map")).not.toBeNull();
  });

  it("explains a refused target, a failed read and an unknown file, and passes a Unicode path unchanged", async () => {
    const t = transport();
    t.override.projectImpactQuery = async (req) => ({ project_id: req.project_id, target: req.input.target, state: null, refusal: "OAH_IMPACT_TARGET_INVALID", head: null, map_commit: null, query: null });
    await openPage(t);
    await explore("../etc/passwd");
    expect(impact().querySelector("[data-refusal]")?.textContent).toContain("Name a file inside the project");

    t.override.projectImpactQuery = async () => {
      throw { code: "OAH_PROJECT_TOOLS_INTERRUPTED", message: "the read stopped", hint: null };
    };
    await explore("src/a.py");
    expect(impact().querySelector('[role="alert"]')?.textContent).toContain("The Impact Map could not be read.");
    t.override.projectImpactQuery = async (req) => sampleImpactQuery(req.project_id, req.input);
    await click(within(impact(), "Try Again")!);
    expect(impact().querySelector("[data-unknown]")?.textContent).toContain("This file is not in the stored map.");

    const nfd = "문서/안내.md".normalize("NFD");
    await explore(nfd);
    expect(t.impactQueryRequests.at(-1)?.input.target).toBe(nfd);
  });

  it("explores a gate row's ledger file and keeps the gate in its evidence", async () => {
    const t = transport();
    const gate = (source: string) => {
      const page = sampleImpactQuery(id, { target: "src/checkout/payment.ts", offset: 0, group: null });
      const first = page.query!.rows[0]!;
      return { ...page, query: { ...page.query!, rows: [{ ...first, source, line: null }, ...page.query!.rows.slice(1)] } };
    };
    t.override.projectImpactQuery = async () => gate("docs/#1/GATES.md#G3");
    await openPage(t);
    await explore("src/checkout/payment.ts");
    await click(items(group(impact(), "Confirmed"))[0]!);
    expect(impact().querySelector(".explorer-card code")?.textContent).toBe("docs/#1/GATES.md#G3");
    await click(within(impact(), "Explore this file")!);
    expect(t.impactQueryRequests.at(-1)?.input.target).toBe("docs/#1/GATES.md");
  });

  it("does not mix a page from a map that changed between pages and reloads from the first page", async () => {
    const t = await openPage();
    await explore("src/checkout/payment.ts");
    expect(impact().textContent).toContain("50 of 138 loaded.");
    const before = items(group(impact(), "Linked")).map((item) => item.textContent);
    // Another process refreshed the map for the same project and HEAD: same commit, another identity.
    t.override.projectImpactQuery = async (req) => {
      const page = sampleImpactQuery(req.project_id, req.input);
      return { ...page, query: { ...page.query!, map_id: "sha256:" + "cd".repeat(32) } };
    };
    await click(within(impact(), "Load 50 more from the map")!);
    expect(t.impactQueryRequests.at(-1)?.input.offset).toBe(50);
    expect(impact().querySelector("[data-map-changed]")?.textContent).toContain("The relations changed after the first page");
    expect(items(group(impact(), "Linked")).map((item) => item.textContent)).toEqual(before);
    expect(within(impact(), /Load \d+ more/)).toBeNull();
    await click(within(impact(), "Reload from the First Page")!);
    expect(t.impactQueryRequests.at(-1)?.input).toEqual({ target: "src/checkout/payment.ts", offset: 0, group: null });
    expect(impact().querySelector("[data-map-changed]")).toBeNull();
    expect(impact().textContent).toContain("50 of 138 loaded.");
  });

  it("starts no second read while one is in flight, from Explore, the group filter or Load more", async () => {
    const t = transport();
    await openPage(t);
    await explore("src/checkout/payment.ts");
    const slow = deferred<ImpactQueryDto>();
    t.override.projectImpactQuery = () => slow.promise;
    await click(within(impact(), "Load 50 more from the map")!);
    expect(t.impactQueryRequests).toHaveLength(2);
    await click(within(impact(), /Load \d+ more/)!);
    await choose(impact().querySelector("select")!, "possible");
    await explore("db_table:orders");
    expect(t.impactQueryRequests).toHaveLength(2);
    await emit(() => slow.resolve(sampleImpactQuery(id, { target: "src/checkout/payment.ts", offset: 50, group: null })));
    expect(impact().textContent).toContain("100 of 138 loaded.");
    t.override.projectImpactQuery = async (req) => sampleImpactQuery(req.project_id, req.input);
    await explore("db_table:orders");
    expect(t.impactQueryRequests).toHaveLength(3);
    expect(focal(impact())).toBe("db_table:orders");
  });

  it("drops a result that arrives after the project changed", async () => {
    const t = transport();
    t.override.projectOpenDialog = async () => secondProject;
    const late = deferred<ImpactQueryDto>();
    t.override.projectImpactQuery = () => late.promise;
    await openPage(t);
    await explore("src/checkout/payment.ts");
    expect(impact().querySelector('[role="status"]')?.textContent).toContain("Reading the map for src/checkout/payment.ts");
    await click(projectButton());
    await emit(() => late.resolve(sampleImpactQuery(id, { target: "src/checkout/payment.ts", offset: 0, group: null })));
    expect(document.querySelector(".impact-explorer .explorer-focal")).toBeNull();
    expect(byText("code", "src/checkout/payment.ts")).toBeNull();
  });
});
