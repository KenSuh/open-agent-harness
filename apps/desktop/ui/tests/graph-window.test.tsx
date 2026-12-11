import { afterEach, describe, expect, it, vi } from "vitest";
import { indexGraph, type GraphNote, type GraphSnapshot, type GraphTransport } from "../src/graph-data";
import { layoutGraph } from "../src/graph-layout";
import { graphRoute } from "../src/graph-route";
import { GraphWindow } from "../src/graph-window";
import { click, emit, mount, unmount } from "./support/dom";
import { dbGraph, largeGraph, wikiGraph } from "./support/graph-samples";

afterEach(unmount);
function connection(snapshot: GraphSnapshot) {
  let changed = () => {};
  const stop = vi.fn();
  const transport: GraphTransport = {
    read: vi.fn(async () => snapshot),
    note: vi.fn(async () => ({ title: "Release guide", path: "Releases/Release guide.md", content: "<img src=x> [[Checklist]]" })),
    onChange: vi.fn(async (listener) => { changed = listener; return stop; }),
  };
  return { transport, stop, change: () => changed() };
}
function pending<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => { resolve = done; });
  return { promise, resolve };
}
function named<T extends Element = HTMLElement>(host: ParentNode, selector: string, label: string): T {
  const matches = [...host.querySelectorAll<T>(selector)];
  const match = matches.find((n) => (n.getAttribute("aria-label") ?? n.textContent?.trim()) === label);
  if (!match) throw new Error("Missing control " + label);
  return match;
}
async function search(host: HTMLElement, text: string) {
  const input = host.querySelector("input[type=search]")!;
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, text);
  await emit(() => input.dispatchEvent(new Event("input", { bubbles: true })));
  return input;
}
async function enter(el: Element, key = "Enter") {
  await emit(() => el.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true })));
}
function panel(host: HTMLElement) { return host.querySelector("aside")!; }
async function resultLabels(host: HTMLElement, query: string) {
  await search(host, query);
  return [...panel(host).querySelectorAll("li b")].map((label) => label.textContent);
}

describe("native graph entry and evidence", () => {
  it("chooses the renderer by the native label even when the URL requests another graph", () => {
    expect(graphRoute("main", "?graph=wiki")).toBeNull();
    expect(graphRoute("elsewhere", "?graph=database")).toBeNull();
    expect(graphRoute("database-graph", "?graph=wiki&locale=ko&theme=dark&path=untrusted")).toEqual({ kind: "database", locale: "ko", theme: "dark" });
    expect(graphRoute("wiki-graph", "?theme=other")).toEqual({ kind: "wiki", locale: "en", theme: "system" });
  });
  it("opens a note by keyboard, distinguishes both directions and reads source content as text", async () => {
    const { transport } = connection(wikiGraph());
    const host = await mount(<GraphWindow kind="wiki" locale="en" transport={transport} />);
    await click(named(host, "button", "Zoom in"));
    const input = await search(host, "release guide");
    await enter(input);
    expect(panel(host).querySelector("h2")?.textContent).toBe("Release guide");
    expect(panel(host).textContent).toContain("Incoming links");
    expect(panel(host).textContent).toContain("Outgoing links");
    await click(named(panel(host), "button", "Open note"));
    expect(transport.note).toHaveBeenCalledWith("3/0");
    expect(host.querySelector("pre")?.textContent).toBe("<img src=x> [[Checklist]]");
    expect(host.querySelector("article img")).toBeNull();
    await click(named(panel(host), "button", "View evidence · Verification · Releases/Release guide.md:17"));
    expect(panel(host).querySelector("code")?.textContent).toBe("Releases/Release guide.md:17");
    await click(named(host, "button", "Back to overview"));
    expect(named(host, "button", "Fit map").textContent).toBe("125%");
  });
  it("disambiguates equal titles by path and keeps nodes outside the drawing reachable", async () => {
    const data = wikiGraph();
    data.nodes.push({ id: "duplicate", label: "Release guide", path: "Other/Release guide.md", kind: "note", group: "Other" });
    const { transport } = connection(data);
    const host = await mount(<GraphWindow kind="wiki" locale="en" transport={transport} />);
    await search(host, "release guide");
    expect(panel(host).textContent).toContain("2 results");
    await click(named(panel(host), "button", "Release guideOther/Release guide.md"));
    expect(panel(host).querySelector(".graph-path")?.textContent).toBe("Other/Release guide.md");
    expect(panel(host).textContent).toContain("No connections");
  });
  it("searches visible Wiki names, paths and folders without matching private ID or kind fields", async () => {
    const data = wikiGraph();
    data.nodes = [
      { id: "wiki:903:docs/Stories/alpha.md", label: "Alpha", path: "docs/Stories/alpha.md", group: "Stories", kind: "note" },
      { id: "wiki:903:docs/Field/wiki-903.md", label: "Notebook", path: "docs/Field/wiki-903.md", group: "Field", kind: "note" },
    ];
    data.edges = [];
    const host = await mount(<GraphWindow kind="wiki" locale="en" transport={connection(data).transport} />);
    expect(await resultLabels(host, "NoTe")).toEqual(["Notebook"]);
    expect(await resultLabels(host, "wiki")).toEqual(["Notebook"]);
    expect(await resultLabels(host, "903")).toEqual(["Notebook"]);
    expect(await resultLabels(host, "wiki:903:")).toEqual([]);
    expect(await resultLabels(host, "stories")).toEqual(["Alpha"]);
  });
  it.each([["en", "Wiki root"], ["ko", "위키 최상위"]] as const)(
    "keeps the Wiki root separate from a folder named after the Wiki directory in %s", async (locale, root) => {
      const data = wikiGraph();
      data.nodes = [
        { id: "wiki:4:wiki/Index.md", label: "Index", path: "wiki/Index.md", group: "", kind: "note" },
        { id: "wiki:4:wiki/wiki/Inner.md", label: "Inner", path: "wiki/wiki/Inner.md", group: "wiki", kind: "note" },
      ];
      data.edges = [];
      const host = await mount(<GraphWindow kind="wiki" locale={locale} transport={connection(data).transport} />);
      expect([...panel(host).querySelectorAll("li b")].map((label) => label.textContent)).toEqual([root, "wiki"]);
      expect(await resultLabels(host, root)).toEqual(["Index"]);
      expect(await resultLabels(host, "wiki/wiki/")).toEqual(["Inner"]);
    });
  it.each([["en", "Table", "Reference-only object"], ["ko", "테이블", "참조로만 확인된 개체"]] as const)(
    "searches DB names, paths, groups and localized kinds including referenced objects in %s", async (locale, table, reference) => {
      const data = dbGraph();
      data.nodes = [
        { id: "db_table:903", label: "Ledger", kind: "db_table", group: "db_table", path: "db/ledger-24.sql" },
        { id: "db_table:904", label: "Balance", kind: "reference", group: "reference" },
        { id: "db_view:905", label: "Rollup", kind: "view", group: "Finance", path: "db/summary.sql" },
      ];
      data.edges = [];
      const host = await mount(<GraphWindow kind="database" locale={locale} transport={connection(data).transport} />);
      expect(await resultLabels(host, "db_table")).toEqual([]);
      expect(await resultLabels(host, "903")).toEqual([]);
      expect(await resultLabels(host, table)).toEqual(["Ledger"]);
      expect(await resultLabels(host, "ledger-24.sql")).toEqual(["Ledger"]);
      expect(await resultLabels(host, "finance")).toEqual(["Rollup"]);
      await enter(host.querySelector("input[type=search]")!);
      expect(panel(host).querySelector(".graph-path")?.textContent).toContain("Finance");
      expect(await resultLabels(host, reference)).toEqual(["Balance"]);
      expect(panel(host).querySelector("li small")?.textContent).toBe(reference);
      await enter(host.querySelector("input[type=search]")!);
      expect(panel(host).querySelector("header small")?.textContent).toContain(reference);
      expect(panel(host).querySelector(".graph-path")?.textContent).not.toBe("reference");
    });
  it("opens the exact directed SQL evidence for a selected wire, including parallel records", async () => {
    const data = dbGraph();
    data.edges.push({ ...data.edges[0]!, path: "db/second.sql", line: 57 });
    const { transport } = connection(data);
    const host = await mount(<GraphWindow kind="database" locale="ko" transport={transport} />);
    const wires = [...host.querySelectorAll(".graph-wire")].filter((el) => el.getAttribute("aria-label")?.includes("widget_ids → widgets"));
    expect(wires).toHaveLength(2);
    await enter(wires[1]!);
    expect(panel(host).querySelector(".graph-endpoint")?.textContent).toContain("출발widget_ids");
    expect(panel(host).querySelectorAll(".graph-endpoint")[1]?.textContent).toContain("도착widgets");
    expect(panel(host).querySelector("code")?.textContent).toBe("db/second.sql:57");
    expect(host.querySelectorAll(".graph-wire.active")).toHaveLength(1);
    expect(transport.note).not.toHaveBeenCalled();
  });
  it("finds an off-map object and reveals the source records behind a group connection", async () => {
    const { transport } = connection(largeGraph("database", 122));
    const host = await mount(<GraphWindow kind="database" locale="en" transport={transport} />);
    expect(host.querySelectorAll(".graph-db-card")).toHaveLength(6);
    const first = host.querySelector(".graph-wire")!;
    await enter(first);
    expect(panel(host).querySelector("h2")?.textContent).toBe("Connections between groups");
    await click(panel(host).querySelector("li button")!);
    expect(panel(host).querySelector("code")?.textContent).toMatch(/^db\/schema\.sql:\d+$/);
    const input = await search(host, "table_0107");
    await enter(input);
    expect(panel(host).querySelector("h2")?.textContent).toBe("table_0107");
    expect(panel(host).textContent).toContain("Referenced by");
    expect(panel(host).textContent).toContain("References");
  });
  it("starts each selected bundle on its first page and opens the smaller bundle's SQL evidence", async () => {
    const host = await mount(<GraphWindow kind="database" locale="en" transport={connection(largeGraph("database", 122)).transport} />);
    const large = host.querySelectorAll('.graph-wire[aria-label$=" · 13 links"]');
    const small = host.querySelector('.graph-wire[aria-label$=" · 2 links"]')!;
    for (const wire of [large[0]!, large[1]!]) {
      await enter(wire);
      expect(panel(host).querySelector("nav span")?.textContent).toBe("1–10 / 13");
      await click(named(panel(host), "button", "Next page"));
      expect(panel(host).querySelector("nav span")?.textContent).toBe("11–13 / 13");
    }
    await enter(small);
    expect(panel(host).querySelectorAll("li button")).toHaveLength(2);
    expect(panel(host).querySelector("nav")).toBeNull();
    await click(panel(host).querySelector("li button")!);
    expect(panel(host).querySelector("code")?.textContent).toBe("db/schema.sql:45");
  });
  it("reports partial coverage and only displays explicit unverified relations on request", async () => {
    const data = dbGraph();
    data.edges.push({ source: "archive_log", target: "widgets", relation: "uncertain" });
    Object.assign(data, { state: "stale", total_nodes: 90, total_edges: 208, truncated: true, unparsed_files: 2 });
    const { transport } = connection(data);
    const host = await mount(<GraphWindow kind="database" locale="en" transport={transport} />);
    expect(host.textContent).toContain("Previous snapshot");
    expect(host.textContent).toContain("Limited snapshot");
    expect(host.textContent).toContain("6 objects / 90");
    expect(host.textContent).toContain("Unparsed SQL files · 2");
    expect(host.querySelector(".graph-wire.uncertain")).toBeNull();
    await click(host.querySelector("input[type=checkbox]")!);
    expect(host.querySelector(".graph-wire.uncertain")).toBeTruthy();
  });
  it.each([["en", "Table", "Historical object"], ["ko", "테이블", "이전 개체"]] as const)(
    "identifies historical DB objects and keeps their SQL relationships in %s", async (locale, type, history) => {
      const data = dbGraph();
      const former = data.nodes.find((node) => node.id === "widget_events")!;
      former.group = "removed";
      former.path = "db/migrations/004_rename.sql";
      const host = await mount(<GraphWindow kind="database" locale={locale} transport={connection(data).transport} />);
      expect(named(panel(host), "li button", former.label + type + " · " + history)).toBeTruthy();
      expect(await resultLabels(host, history)).toEqual([former.label]);
      expect(await resultLabels(host, "removed")).toEqual([]);
      await search(host, "");
      const mark = named(host, ".graph-mark", former.label + " · " + history);
      expect(mark.textContent).toContain(type + " · " + history);
      await enter(mark);
      expect(panel(host).querySelector("header small")?.textContent).toContain(type + " · " + history);
      expect(panel(host).querySelector(".graph-path")?.textContent).toBe(former.path);
      expect(panel(host).querySelectorAll(".graph-related-row")).toHaveLength(2);
      await click(panel(host).querySelectorAll<HTMLButtonElement>(".graph-evidence-btn")[1]!);
      expect(panel(host).querySelector("code")?.textContent).toBe("db/migrations/002_events.sql:7");
      expect(panel(host).querySelector(".graph-endpoint")?.textContent).toContain(history);
    });
  it.each([["en", "Unread notes", "Historical object"], ["ko", "읽지 못한 노트", "이전 개체"]] as const)(
    "reports Wiki unread notes and preserves a folder named removed in %s", async (locale, unread, history) => {
      const data = wikiGraph(locale);
      const note = data.nodes[0]!;
      note.group = "removed";
      note.path = "removed/Index.md";
      data.unparsed_files = 2;
      const host = await mount(<GraphWindow kind="wiki" locale={locale} transport={connection(data).transport} />);
      expect(host.querySelector(".graph-notices")?.textContent).toContain(unread + " · 2");
      expect(await resultLabels(host, "removed")).toEqual([note.label]);
      await enter(host.querySelector("input[type=search]")!);
      expect(panel(host).querySelector(".graph-path")?.textContent).toBe(note.path);
      expect(host.textContent).not.toContain(history);
    });
  it.each([
    ["en", "Open Impact Map in the main window and refresh it."],
    ["ko", "메인 창에서 영향 지도를 열고 새로 고치세요."],
  ] as const)("gives a recovery action for missing DB data in %s without implying zero coverage", async (locale, message) => {
    const { transport } = connection({ ...dbGraph(), state: "missing", nodes: [], edges: [] });
    const host = await mount(<GraphWindow kind="database" locale={locale} transport={transport} />);
    expect(host.querySelector(".graph-state h2")?.textContent).toBe(message);
    expect(host.querySelector(".graph-summary")).toBeNull();
  });
  it.each([
    { state: "stale", truncated: true, total_nodes: null, total_edges: null, countsShown: false, message: "The stored Impact Map exceeds the read limit." },
    { state: "stale", truncated: true, total_nodes: 5, countsShown: true, message: "No objects returned in this snapshot." },
    { state: "stale", truncated: false, countsShown: true, message: "No objects returned in this snapshot." },
    { state: "empty", truncated: false, countsShown: true, message: "No readable DB definitions in this project." },
  ] as const)("reports zero rows for $state (truncated=$truncated, counts shown=$countsShown)",
    async ({ countsShown, message, ...data }) => {
      const { transport } = connection({ ...dbGraph(), ...data, nodes: [], edges: [] });
      const host = await mount(<GraphWindow kind="database" locale="en" transport={transport} />);
      expect(host.querySelector(".graph-state h2")?.textContent).toBe(message);
      expect(host.querySelector(".graph-summary")?.textContent?.includes("0 objects")).toBe(countsShown);
      expect(host.querySelector(".graph-summary")?.textContent?.includes("0 links")).toBe(countsShown);
      if (data.state === "stale") expect(host.querySelector(".graph-notices")?.textContent).toContain("Previous snapshot");
    });
  it("drops late graph and note responses and can rebind through the header or explicit follow", async () => {
    const data = wikiGraph();
    const { transport, change, stop } = connection(data);
    const first = pending<GraphSnapshot>();
    vi.mocked(transport.read).mockReturnValueOnce(first.promise);
    const changed: GraphSnapshot = { ...data, state: "project-changed", nodes: [], edges: [] };
    vi.mocked(transport.read).mockResolvedValueOnce(changed);
    const host = await mount(<GraphWindow kind="wiki" locale="en" transport={transport} />);
    await emit(change);
    await emit(() => first.resolve(data));
    expect(host.textContent).toContain("Project changed");
    expect(host.textContent).not.toContain("atlas-workspace");
    await click(named(host, "button", "Open current project"));
    expect(transport.read).toHaveBeenLastCalledWith(true);
    const note = pending<GraphNote>();
    vi.mocked(transport.note).mockReturnValueOnce(note.promise);
    await enter(await search(host, "Release guide"));
    await click(named(panel(host), "button", "Open note"));
    vi.mocked(transport.read).mockResolvedValueOnce(changed);
    await emit(change);
    await emit(() => note.resolve({ title: "Previous project", path: "old.md", content: "old content" }));
    expect(host.querySelector("aside")).toBeNull();
    expect(host.textContent).not.toContain("old content");
    vi.mocked(transport.read).mockResolvedValueOnce({ ...data, project_name: "rebound" });
    await emit(change);
    expect(transport.read).toHaveBeenLastCalledWith(false);
    expect(host.textContent).toContain("rebound");
    expect(panel(host).querySelector("h2")?.textContent).toBe("Directory");
    await unmount();
    expect(stop).toHaveBeenCalledTimes(2);
  });
});

describe("bounded graph layout", () => {
  it("keeps an explicitly selected SQL record visible in a crowded one-hop focus", () => {
    const data = dbGraph();
    const node = data.nodes[0]!, other = data.nodes[1]!;
    data.edges = Array.from({ length: 100 }, (_, n) => ({
      source: n < 50 ? other.id : node.id, target: n < 50 ? node.id : other.id,
      relation: "uses", path: "many.sql", line: n + 1,
    }));
    const selected = data.edges.at(-1)!;
    const view = layoutGraph(indexGraph(data, false), "database", { type: "focus", id: node.id }, selected);
    expect(view.wires.length).toBeLessThanOrEqual(36);
    expect(view.wires.some((w) => w.edges.includes(selected) && w.from.central)).toBe(true);
  });
  it.each(["wiki", "database"] as const)("keeps all 6,000 %s nodes indexed and only draws received relationships", (kind) => {
    const data = largeGraph(kind);
    const index = indexGraph(data, false);
    expect(index.byId.size).toBe(6000);
    expect(index.edges).toHaveLength(12000);
    const overview = layoutGraph(index, kind, { type: "overview" });
    expect(overview.marks.length).toBeLessThanOrEqual(42);
    expect(overview.wires.length).toBeLessThanOrEqual(36);
    const originals = new Set(data.edges);
    for (const wire of overview.wires) for (const edge of wire.edges) {
      expect(originals.has(edge)).toBe(true);
      expect(wire.from.group?.id ?? wire.from.node?.id).toBe(wire.bundled ? index.groupOf.get(edge.source) : edge.source);
      expect(wire.to.group?.id ?? wire.to.node?.id).toBe(wire.bundled ? index.groupOf.get(edge.target) : edge.target);
    }
    const last = index.nodes.at(-1)!;
    const focus = layoutGraph(index, kind, { type: "focus", id: last.id });
    expect(focus.marks.find((m) => m.central)?.node).toBe(last);
    expect(focus.wires.every((w) => w.edges.every((e) => e.source === last.id || e.target === last.id))).toBe(true);
  });
});
