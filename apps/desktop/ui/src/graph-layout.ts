import { DB_OVERVIEW_LIMIT, type GraphIndex, type GraphNode, type GraphGroup, type GraphEdge } from "./graph-data";
import type { GraphKind } from "./graph-route";

export type GraphView = { type: "overview" } | { type: "group"; id: number } | { type: "focus"; id: string };
export interface Mark {
  key: string;
  x: number;
  y: number;
  node?: GraphNode;
  group?: GraphGroup;
  size: number;
  label: boolean;
  central?: boolean;
  tone?: number;
}
export interface Wire {
  from: Mark;
  to: Mark;
  edges: GraphEdge[];
  bundled?: boolean;
}
export interface Island { group: GraphGroup; x: number; y: number; w: number; h: number }
export interface Scene { marks: Mark[]; wires: Wire[]; islands: Island[]; width: number; height: number; grouped: boolean }

const WIDTH = 760;
const WIRE_LIMIT = 36;
const byDegree = (a: GraphNode, b: GraphNode, index: GraphIndex) => index.degree.get(b.id)! - index.degree.get(a.id)!;
function nodeMark(node: GraphNode, x: number, y: number, index: GraphIndex, label = true): Mark {
  return { key: node.id, node, x, y, label, size: 6 + Math.min(9, 2 * Math.sqrt(index.degree.get(node.id) ?? 0)) };
}
function nodeWires(marks: Mark[], index: GraphIndex): Wire[] {
  const locations = new Map(marks.map((mark) => [mark.node!.id, mark]));
  const wires: Wire[] = [];
  for (const from of marks) {
    for (const edge of index.outgoing.get(from.node!.id) ?? []) {
      const to = locations.get(edge.target);
      if (to) wires.push({ from, to, edges: [edge] });
      if (wires.length === WIRE_LIMIT) return wires;
    }
  }
  return wires;
}
function wikiScene(index: GraphIndex, group: GraphGroup | null): Scene {
  const groups = group ? [group] : index.groups.slice(0, 6);
  const single = groups.length === 1;
  const cols = single ? 1 : 2;
  const rowHeight = single ? 370 : 211;
  const marks: Mark[] = [];
  const islands: Island[] = [];
  groups.forEach((folder, i) => {
    const lastOdd = groups.length % 2 === 1 && i === groups.length - 1;
    const x = lastOdd ? WIDTH / 2 : WIDTH / cols * (i % cols + 0.5);
    const y = 22 + Math.floor(i / cols) * rowHeight + rowHeight / 2;
    const w = single ? 626 : 320;
    const h = rowHeight - 24;
    islands.push({ group: folder, x, y, w, h });
    const shown = [...folder.members].sort((a, b) => byDegree(a, b, index)).slice(0, single ? 14 : 7);
    shown.forEach((node, j) => {
      const angle = -1.22 + (j - 1) * 2 * Math.PI / Math.max(1, shown.length - 1);
      const cx = j ? x + Math.cos(angle) * w * 0.36 : x;
      const cy = y + 13 + (j ? Math.sin(angle) * h * 0.30 : 0);
      marks.push({ ...nodeMark(node, cx, cy, index, j === 0 || (single && shown.length < 6)), tone: folder.id % 4 });
    });
  });
  return { marks, wires: nodeWires(marks, index), islands, width: WIDTH, height: 44 + Math.ceil(groups.length / cols) * rowHeight, grouped: false };
}
function placeCards(marks: Mark[], wires: Wire[]) {
  const sends = new Set(wires.map((wire) => wire.from));
  const receives = new Set(wires.map((wire) => wire.to));
  const lanes: Mark[][] = [[], [], []];
  const separate: Mark[] = [];
  for (const mark of marks) {
    if (!sends.has(mark) && !receives.has(mark)) separate.push(mark);
    else if (sends.has(mark) && !receives.has(mark)) lanes[0]!.push(mark);
    else if (receives.has(mark) && !sends.has(mark)) lanes[2]!.push(mark);
    else lanes[1]!.push(mark);
  }
  let used = lanes.filter((lane) => lane.length);
  if (used.length === 1 && used[0]!.length > 2) {
    const connected = used[0]!;
    used = [[], [], []];
    connected.forEach((mark, i) => used[i % 3]!.push(mark));
  }
  const rows = Math.max(1, ...used.map((lane) => lane.length));
  const height = used.length ? Math.max(230, 40 + rows * 116) : 0;
  used.forEach((lane, col) => lane.forEach((mark, row) => {
    mark.x = (col + 0.5) * WIDTH / used.length;
    mark.y = height / 2 + (row - (lane.length - 1) / 2) * 116;
  }));
  const cols = Math.min(3, separate.length);
  separate.forEach((mark, i) => {
    mark.x = (i % cols + 0.5) * WIDTH / cols;
    mark.y = height + 70 + Math.floor(i / cols) * 102;
  });
  return Math.max(260, height + (separate.length ? 28 + Math.ceil(separate.length / cols) * 102 : 0));
}
function databaseScene(index: GraphIndex, group: GraphGroup | null): Scene {
  const grouped = !group && index.nodes.length > DB_OVERVIEW_LIMIT;
  const marks: Mark[] = grouped
    ? index.groups.slice(0, 6).map((g) => ({ key: String(g.id), group: g, x: 0, y: 0, size: 0, label: true }))
    : (group?.members ?? index.nodes).slice(0, DB_OVERVIEW_LIMIT).map((node) => nodeMark(node, 0, 0, index));
  const wires: Wire[] = [];
  if (grouped) {
    const positions = new Map(marks.map((mark) => [mark.group!.id, mark]));
    for (const link of index.groupLinks) {
      const from = positions.get(link.source), to = positions.get(link.target);
      if (from && to) wires.push({ from, to, edges: link.edges, bundled: true });
      if (wires.length === WIRE_LIMIT) break;
    }
  } else wires.push(...nodeWires(marks, index));
  return { marks, wires, islands: [], width: WIDTH, height: placeCards(marks, wires), grouped };
}
function focusScene(index: GraphIndex, node: GraphNode, pinned: GraphEdge | null): Scene {
  const middle = nodeMark(node, WIDTH / 2, 0, index);
  middle.key = "focus/" + node.id;
  middle.central = true;
  const marks = [middle];
  const wires: Wire[] = [];
  const lanes = [["in", index.incoming.get(node.id) ?? []], ["out", index.outgoing.get(node.id) ?? []]] as const;
  let maxRows = 1;
  for (const [dir, edges] of lanes) {
    const side = new Map<string, Mark>();
    const items = pinned && edges.includes(pinned) ? [pinned, ...edges.filter((e) => e !== pinned)] : edges;
    const laneLimit = wires.length + WIRE_LIMIT / 2;
    for (const edge of items) {
      if (wires.length >= laneLimit) break;
      const id = dir === "in" ? edge.source : edge.target;
      if (id === node.id) {
        if (dir === "out") wires.push({ from: middle, to: middle, edges: [edge] });
        continue;
      }
      let mark = side.get(id);
      if (!mark) {
        if (side.size === 4) continue;
        mark = nodeMark(index.byId.get(id)!, dir === "in" ? 110 : WIDTH - 110, 0, index);
        mark.key = dir + "/" + id;
        side.set(id, mark);
        marks.push(mark);
      }
      wires.push({ from: dir === "in" ? mark : middle, to: dir === "in" ? middle : mark, edges: [edge] });
    }
    maxRows = Math.max(maxRows, side.size);
    [...side.values()].forEach((mark, i) => { mark.y = (i - (side.size - 1) / 2) * 105; });
  }
  const height = Math.max(340, 84 + maxRows * 105);
  marks.forEach((mark) => { mark.y += height / 2; });
  return { marks, wires, islands: [], width: WIDTH, height, grouped: false };
}
export function layoutGraph(index: GraphIndex, kind: GraphKind, view: GraphView, pinned: GraphEdge | null = null) {
  if (view.type === "focus") {
    const node = index.byId.get(view.id)!;
    const scene = focusScene(index, node, null);
    return pinned && !scene.wires.some((w) => w.edges.includes(pinned)) ? focusScene(index, node, pinned) : scene;
  }
  const group = view.type === "group" ? index.groups[view.id]! : null;
  return kind === "wiki" ? wikiScene(index, group) : databaseScene(index, group);
}
