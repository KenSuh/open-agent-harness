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

export function bookstoreWikiGraph(locale: GraphLocale = "en"): GraphSnapshot {
  const ko = locale === "ko";
  const folders = ko
    ? ["아키텍처", "도서 카탈로그", "주문·결제", "운영"]
    : ["Architecture", "Catalog", "Orders", "Operations"];
  const titles = ko
    ? [
        ["시스템 개요", "데이터 모델", "인증 정책", "API 명세"],
        ["도서 목록", "검색 인덱스", "재고 동기화", "가격 규칙"],
        ["결제 흐름", "결제 연동", "배송 추적"],
        ["출시 안내", "검증 절차", "운영 런북"],
      ]
    : [
        ["System overview", "Data model", "Auth policy", "API contract"],
        ["Book catalog", "Search index", "Inventory sync", "Pricing rules"],
        ["Checkout flow", "Payment gateway", "Shipping tracker"],
        ["Release guide", "Verification", "Runbook"],
      ];
  const nodes: GraphNode[] = titles.flatMap((items, i) =>
    items.map((label, j) => ({
      id: i + "/" + j,
      label,
      kind: "note",
      group: folders[i]!,
      path: "docs/wiki/" + folders[i] + "/" + label + ".md",
    })),
  );
  const edges: GraphEdge[] = [];
  function link(source: string, target: string, line: number) {
    edges.push({ source, target, relation: "wiki-link", path: nodes.find((node) => node.id === source)!.path, line });
  }
  titles.forEach((items, i) => items.slice(1).forEach((_, j) => link(i + "/0", i + "/" + (j + 1), 8 + j)));
  link("0/0", "1/0", 14);
  link("0/1", "1/2", 19);
  link("0/3", "2/0", 24);
  link("1/0", "2/0", 16);
  link("2/0", "3/1", 21);
  link("3/0", "3/2", 12);
  link("3/1", "0/0", 18);
  return {
    schema: 1,
    kind: "wiki",
    project_name: ko ? "동네서점-web" : "bookstore-web",
    state: "ready",
    nodes,
    edges,
    truncated: false,
  };
}

export function bookstoreDbGraph(locale: GraphLocale = "en"): GraphSnapshot {
  const ko = locale === "ko";
  const fields: ReadonlyArray<readonly [string, string, string]> = [
    ["authors", "table", "catalog"],
    ["books", "table", "catalog"],
    ["inventory_levels", "table", "catalog"],
    ["active_catalog", "view", "catalog"],
    ["orders", "table", "commerce"],
    ["order_items", "table", "commerce"],
    ["reserve_stock", "function", "commerce"],
    ["after_order_placed", "trigger", "commerce"],
    ["audit_log", "table", "operations"],
  ];
  const nodes: GraphNode[] = fields.map(([id, kind, group]) => ({ id, label: id, kind, group }));
  const edges: GraphEdge[] = [
    { source: "books", target: "authors", relation: "foreign-key", path: "db/migrations/001_catalog.sql", line: 14 },
    { source: "inventory_levels", target: "books", relation: "foreign-key", path: "db/migrations/001_catalog.sql", line: 28 },
    { source: "active_catalog", target: "books", relation: "view-source", path: "db/migrations/002_views.sql", line: 4 },
    { source: "active_catalog", target: "inventory_levels", relation: "view-source", path: "db/migrations/002_views.sql", line: 6 },
    { source: "order_items", target: "orders", relation: "foreign-key", path: "db/migrations/003_orders.sql", line: 12 },
    { source: "order_items", target: "books", relation: "foreign-key", path: "db/migrations/003_orders.sql", line: 13 },
    { source: "after_order_placed", target: "order_items", relation: "trigger-on", path: "db/migrations/004_stock_trigger.sql", line: 18 },
    { source: "after_order_placed", target: "reserve_stock", relation: "calls", path: "db/migrations/004_stock_trigger.sql", line: 19 },
    { source: "reserve_stock", target: "inventory_levels", relation: "uses", path: "db/migrations/004_stock_trigger.sql", line: 7 },
    { source: "reserve_stock", target: "audit_log", relation: "uses", path: "db/migrations/004_stock_trigger.sql", line: 11 },
  ];
  return {
    schema: 1,
    kind: "database",
    project_name: ko ? "동네서점-web" : "bookstore-web",
    state: "ready",
    nodes,
    edges,
    truncated: false,
  };
}
