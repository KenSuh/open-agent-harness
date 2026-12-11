import type { GraphKind } from "./graph-route";

export interface GraphNode {
  id: string;
  label: string;
  kind: string;
  group: string;
  path?: string | null;
}
export interface GraphEdge {
  source: string;
  target: string;
  relation: string;
  path?: string | null;
  line?: number | null;
}
export interface GraphSnapshot {
  schema: 1;
  kind: GraphKind;
  state: "ready" | "missing" | "empty" | "stale" | "project-changed";
  project_name: string;
  nodes: GraphNode[];
  edges: GraphEdge[];
  truncated: boolean;
  total_nodes?: number | null;
  total_edges?: number | null;
  unresolved_links?: number | null;
  unparsed_files?: number | null;
}
export interface GraphNote { title: string; path: string; content: string }
export interface GraphTransport {
  read(follow: boolean): Promise<GraphSnapshot>;
  note(id: string): Promise<GraphNote>;
  onChange(listener: () => void): Promise<() => void>;
}

export interface GraphGroup {
  id: number;
  name: string;
  isolated: boolean;
  members: GraphNode[];
  kinds: Map<string, number>;
}
export interface GroupLink { source: number; target: number; edges: GraphEdge[] }
export interface GraphIndex {
  nodes: GraphNode[];
  byId: Map<string, GraphNode>;
  edges: GraphEdge[];
  incoming: Map<string, GraphEdge[]>;
  outgoing: Map<string, GraphEdge[]>;
  degree: Map<string, number>;
  groups: GraphGroup[];
  groupOf: Map<string, number>;
  groupLinks: GroupLink[];
  uncertain: number;
  missingEndpoints: number;
}

const order = new Intl.Collator("en", { numeric: true });
const compareNodes = (a: GraphNode, b: GraphNode) => order.compare(a.label, b.label) || order.compare(a.id, b.id);
export const DB_OVERVIEW_LIMIT = 12;
export function isUncertain(relation: string) {
  return /^(unknown|uncertain|unverified|unresolved|ambiguous|possible|needs[-_]review)(?:$|:)/i.test(relation);
}
function append<K, V>(map: Map<K, V[]>, key: K, value: V) {
  const list = map.get(key);
  if (list) list.push(value);
  else map.set(key, [value]);
}

export function indexGraph(graph: GraphSnapshot, includeUncertain: boolean): GraphIndex {
  const nodes = [...graph.nodes].sort(compareNodes);
  const byId = new Map(nodes.map((n) => [n.id, n]));
  const outgoing = new Map<string, GraphEdge[]>();
  const incoming = new Map<string, GraphEdge[]>();
  const neighbours = new Map<string, Set<string>>();
  const edges: GraphEdge[] = [];
  let uncertain = 0;
  let missingEndpoints = 0;
  for (const edge of graph.edges) {
    if (!byId.has(edge.source) || !byId.has(edge.target)) { missingEndpoints++; continue; }
    if (isUncertain(edge.relation)) {
      uncertain++;
      if (!includeUncertain) continue;
    }
    edges.push(edge);
    append(outgoing, edge.source, edge);
    append(incoming, edge.target, edge);
    for (const [from, to] of [[edge.source, edge.target], [edge.target, edge.source]] as const) {
      const connected = neighbours.get(from) ?? new Set<string>();
      connected.add(to);
      neighbours.set(from, connected);
    }
  }
  const degree = new Map(nodes.map((n) => [n.id, neighbours.get(n.id)?.size ?? 0]));
  const groups: GraphGroup[] = [];
  const groupOf = new Map<string, number>();
  function group(name: string, members: GraphNode[], isolated = false) {
    const id = groups.length;
    const kinds = new Map<string, number>();
    for (const member of members) {
      groupOf.set(member.id, id);
      kinds.set(member.kind, (kinds.get(member.kind) ?? 0) + 1);
    }
    groups.push({ id, name, members, kinds, isolated });
  }
  if (graph.kind === "wiki") {
    const folders = new Map<string, GraphNode[]>();
    for (const node of nodes) append(folders, node.group || node.path?.split("/").slice(0, -1).join("/") || "", node);
    for (const [name, members] of [...folders].sort(([a], [b]) => order.compare(a, b))) group(name, members);
  } else {
    // Walk each connected component before cutting its traversal into bounded neighbourhoods.
    // Isolates have their own labelled collection and never acquire a drawn connection.
    const seen = new Set<string>();
    const isolates: GraphNode[] = [];
    for (const start of nodes) {
      if (seen.has(start.id)) continue;
      if (!neighbours.has(start.id)) { isolates.push(start); continue; }
      const queue = [start];
      seen.add(start.id);
      for (let head = 0; head < queue.length; head++) {
        const next = [...neighbours.get(queue[head]!.id)!].sort(order.compare);
        for (const id of next) {
          if (!seen.has(id)) { seen.add(id); queue.push(byId.get(id)!); }
        }
      }
      for (let i = 0; i < queue.length; i += DB_OVERVIEW_LIMIT) {
        const members = queue.slice(i, i + DB_OVERVIEW_LIMIT);
        group(members[0]!.label, members);
      }
    }
    if (isolates.length) group("", isolates, true);
  }
  const between = new Map<string, GroupLink>();
  for (const edge of edges) {
    const source = groupOf.get(edge.source)!;
    const target = groupOf.get(edge.target)!;
    if (source === target) continue;
    const key = source + "/" + target;
    const link = between.get(key) ?? { source, target, edges: [] };
    link.edges.push(edge);
    between.set(key, link);
  }
  return { nodes, byId, edges, outgoing, incoming, degree, groups, groupOf, groupLinks: [...between.values()], uncertain, missingEndpoints };
}
