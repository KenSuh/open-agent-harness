import type { GraphEdge, GraphNode, GraphSnapshot } from "../../src/graph-data";
import type { GraphKind, GraphLocale } from "../../src/graph-route";

export function wikiGraph(locale: GraphLocale = "en"): GraphSnapshot {
  const folders = locale === "ko" ? ["프로젝트", "설계", "운영", "릴리스"] : ["Project", "Design", "Operations", "Releases"];
  const titles = locale === "ko" ? [
    ["프로젝트 개요", "로드맵", "참여 안내", "용어집"], ["설계 개요", "데이터 모델", "접근성", "탐색 구조"],
    ["운영 안내", "검증 절차", "배포 환경"], ["출시 안내", "체크리스트", "변경 기록"],
  ] : [
    ["Project guide", "Roadmap", "Contributing", "Glossary"], ["Design overview", "Data model", "Accessibility", "Navigation"],
    ["Operations guide", "Verification", "Environments"], ["Release guide", "Checklist", "Changelog"],
  ];
  const nodes = titles.flatMap((items, i) => items.map((label, j) => ({
    id: i + "/" + j, label, kind: "note", group: folders[i]!, path: folders[i] + "/" + label + ".md",
  })));
  const edges: GraphEdge[] = [];
  function link(source: string, target: string, line: number) {
    edges.push({ source, target, relation: "wiki-link", path: nodes.find((node) => node.id === source)!.path, line });
  }
  titles.forEach((items, i) => items.slice(1).forEach((_, j) => link(i + "/0", i + "/" + (j + 1), 8 + j)));
  link("0/0", "1/0", 12); link("0/1", "3/0", 14); link("3/0", "2/1", 17); link("2/0", "3/0", 9);
  return { schema: 1, kind: "wiki", project_name: "atlas-workspace", state: "ready", nodes, edges, truncated: false, unresolved_links: 1 };
}

export function dbGraph(): GraphSnapshot {
  const fields = [
    ["widget_ids", "view"], ["widgets", "table"], ["widget_events", "table"], ["record_widget", "function"],
    ["after_widget_change", "trigger"], ["archive_log", "table"],
  ];
  const nodes: GraphNode[] = fields.map(([id, kind]) => ({ id: id!, label: id!, kind: kind!, group: "inventory" }));
  const edges = [
    { source: "widget_ids", target: "widgets", relation: "view-source", path: "db/migrations/001_init.sql", line: 2 },
    { source: "widget_events", target: "widgets", relation: "foreign-key", path: "db/migrations/002_events.sql", line: 7 },
    { source: "after_widget_change", target: "widgets", relation: "trigger-on", path: "db/migrations/003_audit.sql", line: 14 },
    { source: "after_widget_change", target: "record_widget", relation: "calls", path: "db/migrations/003_audit.sql", line: 15 },
    { source: "record_widget", target: "widget_events", relation: "uses", path: "db/migrations/003_audit.sql", line: 6 },
  ];
  return { schema: 1, kind: "database", project_name: "atlas-workspace", state: "ready", nodes, edges, truncated: false };
}

export function largeGraph(kind: GraphKind, size = 6000): GraphSnapshot {
  const wiki = kind === "wiki";
  const nodes = Array.from({ length: size }, (_, n) => {
    const id = (wiki ? "Note " : "table_") + String(n).padStart(4, "0");
    const group = "Area " + (n % 32 + 1);
    return { id, label: id, kind: wiki ? "note" : "table", group, path: wiki ? group + "/" + id + ".md" : undefined };
  });
  const edges = nodes.flatMap((node, n) => [1, 7].map((step) => ({
    source: node.id, target: nodes[(n + step) % size]!.id, relation: wiki ? "wiki-link" : "foreign-key",
    path: wiki ? node.path : "db/schema.sql", line: n * 2 + step,
  })));
  return { schema: 1, kind, project_name: "atlas-scale", state: "ready", nodes, edges, truncated: false };
}
