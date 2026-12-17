import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { bookstoreDbGraph, bookstoreWikiGraph, dbGraph, largeGraph, wikiGraph } from "../support/graph-samples";

const params = new URLSearchParams(location.search);
const kind = params.get("graph") === "database" ? "database" : "wiki";
const locale = params.get("locale") === "ko" ? "ko" : "en";
const bookstore = params.get("sample") === "bookstore";
const graph = params.has("large")
  ? largeGraph(kind)
  : bookstore
    ? kind === "database"
      ? bookstoreDbGraph(locale)
      : bookstoreWikiGraph(locale)
    : kind === "database"
      ? dbGraph()
      : wikiGraph(locale);
if (params.has("stale")) {
  graph.state = "stale";
  graph.truncated = true;
  graph.total_nodes = graph.nodes.length + 3;
  graph.total_edges = graph.edges.length + 5;
  graph.unparsed_files = 2;
}
mockWindows(kind === "wiki" ? "wiki-graph" : "database-graph");
mockIPC((cmd, args) => {
  if (cmd === "graph_read") return graph;
  if (cmd === "graph_note" && args && "id" in args) {
    const node = graph.nodes.find((n) => n.id === args.id);
    if (node) {
      const links = graph.edges.filter((e) => e.source === node.id).map((e) => graph.nodes.find((n) => n.id === e.target)!.label);
      return { title: node.label, path: node.path, content: "# " + node.label + "\n\n" + links.map((name) => "[[" + name + "]]").join("\n") };
    }
  }
  throw new Error("Unexpected fixture request: " + cmd);
}, { shouldMockEvents: true });
if (params.has("large")) {
  const firstMap = new MutationObserver(() => {
    if (!document.querySelector(".graph-drawing")) return;
    firstMap.disconnect();
    requestAnimationFrame(() => requestAnimationFrame(() => performance.mark("first-graph-frame")));
  });
  firstMap.observe(document.getElementById("root")!, { subtree: true, childList: true });
}
void import("../../src/main");
