import { useId, useLayoutEffect, useRef, useState, type KeyboardEvent, type RefObject } from "react";
import { Icon, type IconName } from "./icons";
import { count, databaseNodeKind, groupName, isHistoricalDatabaseNode, kindName, relationName, translator } from "./graph-copy";
import { isUncertain, type GraphEdge, type GraphGroup } from "./graph-data";
import type { GraphView, Mark, Scene, Wire } from "./graph-layout";
import type { GraphKind, GraphLocale } from "./graph-route";

type Camera = { zoom: number; left: number; top: number; initialized: boolean };
export const initialCamera = (): Camera => ({ zoom: 1, left: 0, top: 0, initialized: false });
const CARD_W = 178;
const CARD_H = 80;
function fitZoom(el: HTMLDivElement, minWidth: number, scene: Scene) {
  if (!el.clientWidth || !el.clientHeight) return 1;
  const base = Math.max(el.clientWidth, minWidth);
  return Math.min(1, el.clientWidth / base, el.clientHeight * scene.width / (scene.height * base));
}
const typeIcons: Readonly<Record<string, IconName>> = { table: "clipboard", db_table: "clipboard", view: "doc", trigger: "spark", grant: "key", db_grant: "key", schema: "folder" };
function markIcon(mark: Mark): IconName {
  if (mark.group) return "map";
  const type = mark.node!.kind;
  return Object.hasOwn(typeIcons, type) ? typeIcons[type]! : "flow";
}
function activate(event: KeyboardEvent<SVGElement>, action: () => void) {
  if (event.key !== "Enter" && event.key !== " ") return;
  event.preventDefault();
  action();
}
type Point = readonly [number, number];
function roundedPath(points: Point[]) {
  const [first, ...rest] = points.filter(([x, y], i) => !i || points[i - 1]![0] !== x || points[i - 1]![1] !== y);
  let d = "M" + first!.join(",");
  rest.forEach(([x, y], i) => {
    const next = rest[i + 1];
    if (!next) { d += " L" + x + "," + y; return; }
    const prev = i > 0 ? rest[i - 1]! : first!;
    const radius = Math.min(7, Math.hypot(x - prev[0], y - prev[1]) / 2, Math.hypot(next[0] - x, next[1] - y) / 2);
    d += ` L${x + Math.sign(prev[0] - x) * radius},${y + Math.sign(prev[1] - y) * radius} Q${x},${y} ${x + Math.sign(next[0] - x) * radius},${y + Math.sign(next[1] - y) * radius}`;
  });
  return d;
}
function portSide(wire: Wire, mark: Mark) {
  if (wire.from.x === wire.to.x) return wire.from.y <= wire.to.y ? 1 : -1;
  return (mark === wire.from ? wire.to.x : wire.from.x) > mark.x ? 1 : -1;
}
function portY(wire: Wire, mark: Mark, scene: Scene) {
  const side = portSide(wire, mark);
  const peers = scene.wires.filter((w) => (w.from === mark || w.to === mark) && portSide(w, mark) === side);
  return mark.y + (peers.indexOf(wire) - (peers.length - 1) / 2) * Math.min(10, 54 / peers.length);
}
function wirePath(wire: Wire, db: boolean, track: number, scene: Scene) {
  const { from: a, to: b } = wire;
  const halfW = db ? CARD_W / 2 + 2 : a.size + 2;
  const endW = db ? CARD_W / 2 + 4 : b.size + 3;
  const halfH = db ? CARD_H / 2 + 2 : a.size + 2;
  if (a === b) {
    const x = a.x + halfW, y = a.y - halfH;
    return { d: `M${x},${a.y} C${x + 41},${a.y - 3} ${x + 25},${y - 34} ${a.x + 9},${y}`, x, y: y - 18 };
  }
  if (!db) {
    const dx = b.x - a.x, dy = b.y - a.y, length = Math.hypot(dx, dy);
    const x = (a.x + b.x) / 2 - dy / length * track, y = (a.y + b.y) / 2 + dx / length * track;
    return { d: `M${a.x + dx / length * halfW},${a.y + dy / length * halfW} Q${x},${y} ${b.x - dx / length * endW},${b.y - dy / length * endW}`, x, y };
  }
  const side = portSide(wire, a);
  const start = a.x + side * halfW, end = b.x + portSide(wire, b) * endW;
  const sy = portY(wire, a, scene), ey = portY(wire, b, scene);
  const y = (sy + ey) / 2;
  const spacing = 15 + (scene.wires.indexOf(wire) % 4) * 4;
  if (a.x === b.x) {
    const x = start + side * spacing;
    return { d: roundedPath([[start, sy], [x, sy], [x, ey], [end, ey]]), x, y };
  }
  const x = (start + end) / 2;
  const middle = scene.marks.filter((m) => (m.x - a.x) * (m.x - b.x) < 0);
  if (middle.length) {
    const gap = CARD_H / 2 + spacing / 2 + 4;
    const levels = [y, ...middle.flatMap((m) => [m.y - gap, m.y + gap])];
    const clear = levels.filter((line) => middle.every((m) => Math.abs(m.y - line) >= gap - 0.01))
      .sort((one, two) => Math.abs(one - y) - Math.abs(two - y))[0]!;
    const x1 = start + side * spacing, x2 = end - side * spacing;
    return { d: roundedPath([[start, sy], [x1, sy], [x1, clear], [x2, clear], [x2, ey], [end, ey]]), x, y: clear };
  }
  const bend = x + side * (spacing - 21);
  return { d: roundedPath([[start, sy], [bend, sy], [bend, ey], [end, ey]]), x: bend, y };
}

interface Props {
  kind: GraphKind; locale: GraphLocale; view: GraphView; scene: Scene; camera: RefObject<Camera>;
  label: string; selectedEdge?: GraphEdge; scopeNodes: number; scopeEdges: number;
  onNode(id: string): void; onGroup(id: number): void; onWire(wire: Wire): void; onOverview(): void;
}
export function GraphCanvas({ kind, locale, view, scene, camera, label, selectedEdge, scopeNodes, scopeEdges, onNode, onGroup, onWire, onOverview }: Props) {
  const t = translator(locale), db = kind === "database", overview = view.type === "overview";
  const minWidth = db ? 615 : 520;
  const [zoom, setZoom] = useState(overview ? camera.current.zoom : 1);
  const viewport = useRef<HTMLDivElement>(null);
  const anchor = useRef<{ x: number; y: number } | null>(null);
  const drag = useRef<{ x: number; y: number; left: number; top: number } | null>(null);
  const marker = useId();
  useLayoutEffect(() => {
    const el = viewport.current;
    if (!el) return;
    if (overview && !camera.current.initialized && el.clientWidth && el.clientHeight) {
      camera.current.initialized = true;
      camera.current.zoom = Math.max(0.7, fitZoom(el, minWidth, scene));
      setZoom(camera.current.zoom);
    }
    el.scrollLeft = overview ? camera.current.left : (el.scrollWidth - el.clientWidth) / 2;
    el.scrollTop = overview ? camera.current.top : (el.scrollHeight - el.clientHeight) / 2;
  }, [overview, camera, minWidth, scene.width, scene.height]);
  useLayoutEffect(() => {
    const el = viewport.current, point = anchor.current;
    const sheet = el?.querySelector("svg")?.getBoundingClientRect();
    if (!el || !sheet || !point) return;
    const box = el.getBoundingClientRect();
    el.scrollLeft += sheet.left + sheet.width * point.x - box.left - el.clientWidth / 2;
    el.scrollTop += sheet.top + sheet.height * point.y - box.top - el.clientHeight / 2;
    anchor.current = null;
  }, [zoom]);
  function scale(next: number, preserveCenter = true) {
    const el = viewport.current;
    const sheet = el?.querySelector("svg")?.getBoundingClientRect();
    if (preserveCenter && el && sheet?.width && sheet.height) {
      const box = el.getBoundingClientRect();
      anchor.current = { x: (box.left + el.clientWidth / 2 - sheet.left) / sheet.width, y: (box.top + el.clientHeight / 2 - sheet.top) / sheet.height };
    } else anchor.current = null;
    const value = Math.max(0.25, Math.min(2.5, next));
    setZoom(value);
    if (overview) camera.current.zoom = value;
  }
  function fit() {
    const el = viewport.current;
    if (!el) return;
    scale(fitZoom(el, minWidth, scene), false);
    el.scrollLeft = el.scrollTop = 0;
  }
  const tracks = new Map<string, number>();
  const markedNodes = new Set(scene.marks.map((m) => m.node?.id ?? m.group!.id)).size;
  const drawnEdges = scene.wires.reduce((sum, w) => sum + w.edges.length, 0);
  const visibleRelations = [...new Set(scene.wires.filter((w) => !w.bundled).map((w) => w.edges[0]!.relation))];
  const unit = scene.grouped ? "group" : db ? "object" : "note";
  function nodeName(mark: Mark) { return mark.node?.label ?? groupName(mark.group!, t); }
  function choose(mark: Mark) { if (mark.node) onNode(mark.node.id); else onGroup(mark.group!.id); }
  function types(group: GraphGroup) {
    return [...group.kinds].map(([k, n]) => kindName(k, t) + " " + n).join(" · ");
  }
  return <section className="graph-plane" aria-label={t("Map")}>
    <div className="graph-plane-bar">
      <div className="graph-crumb">
        {overview ? <><Icon name="map" /><strong>{t("Overview")}</strong></> :
          <><button type="button" onClick={onOverview} aria-label={t("Back to overview")}><Icon name="back" />{t("Overview")}</button><span aria-hidden="true">/</span><strong title={label}>{label}</strong></>}
      </div>
      <div className="graph-zoom" role="group" aria-label={t("Map controls")}>
        <button type="button" title={t("Zoom out")} aria-label={t("Zoom out")} disabled={zoom <= 0.25} onClick={() => scale(zoom - 0.25)}><Icon name="minus" size={16} /></button>
        <button type="button" title={t("Fit map")} aria-label={t("Fit map")} onClick={fit}>{Math.round(zoom * 100)}%</button>
        <button type="button" title={t("Zoom in")} aria-label={t("Zoom in")} disabled={zoom >= 2.5} onClick={() => scale(zoom + 0.25)}>+</button>
      </div>
    </div>
    <div className="graph-viewport" ref={viewport} tabIndex={0} aria-label={t("Map")}
      onScroll={(e) => { if (overview) { camera.current.left = e.currentTarget.scrollLeft; camera.current.top = e.currentTarget.scrollTop; } }}
      onPointerDown={(e) => {
        if (e.pointerType !== "mouse" || e.button !== 0 || (e.target as Element).closest('[role="button"]')) return;
        const el = e.currentTarget;
        drag.current = { x: e.clientX, y: e.clientY, left: el.scrollLeft, top: el.scrollTop };
        el.setPointerCapture(e.pointerId);
      }}
      onPointerMove={(e) => {
        if (drag.current) { e.currentTarget.scrollLeft = drag.current.left + drag.current.x - e.clientX; e.currentTarget.scrollTop = drag.current.top + drag.current.y - e.clientY; }
      }}
      onLostPointerCapture={() => { drag.current = null; }}>
      <div className="graph-sheet" style={{ width: zoom * 100 + "%", minWidth: Math.round(minWidth * zoom) }}>
        <svg viewBox={`0 0 ${scene.width} ${scene.height}`} className={"graph-drawing" + (zoom > 1.25 ? " detailed" : "") + (scene.grouped || selectedEdge ? " muted-wires" : "")} role="group" aria-label={label}>
          <defs>
            {["normal", "selected"].map((state) => <marker key={state} id={marker + state} viewBox="0 0 8 8" refX="7" refY="4" markerWidth="7" markerHeight="7" orient="auto">
              <path className={"graph-arrow " + state} d="M0 0L8 4L0 8Z" />
            </marker>)}
          </defs>
          {scene.islands.map(({ group, x, y, w, h }) => <g key={group.id} className={"graph-island tone-" + group.id % 4}>
            <ellipse cx={x} cy={y} rx={w / 2} ry={h / 2} />
          </g>)}
          {scene.wires.map((wire, i) => {
            const edge = wire.edges[0]!;
            const key = JSON.stringify([wire.from.key, wire.to.key].sort());
            const position = tracks.get(key) ?? 0;
            tracks.set(key, position + 1);
            const offset = (position % 2 === 1 ? 1 : -1) * Math.ceil(position / 2) * 25;
            const path = wirePath(wire, db, offset, scene);
            const selected = selectedEdge !== undefined && wire.edges.includes(selectedEdge);
            const caption = wire.bundled ? count(wire.edges.length, "link", locale) : relationName(edge.relation, t);
            const actionableLabel = t("View evidence") + " · " + nodeName(wire.from) + " → " + nodeName(wire.to) + " · " + caption;
            return <g key={i} className={"graph-wire" + (selected ? " active" : "") + (isUncertain(edge.relation) ? " uncertain" : "")}
              role="button" tabIndex={0} aria-label={actionableLabel} onClick={() => onWire(wire)} onKeyDown={(e) => activate(e, () => onWire(wire))}>
              <title>{actionableLabel}</title>
              <path d={path.d} className="wire-hit" />
              <path d={path.d} className="wire-ink" markerEnd={db || view.type === "focus" ? `url(#${marker}${selected ? "selected" : "normal"})` : undefined} />
              {db && <text x={path.x} y={path.y - 8} className={"wire-caption" + (scene.wires.length === 1 || selected ? "" : " on-interaction")}>{caption}</text>}
            </g>;
          })}
          {scene.islands.map(({ group, x, y, h }) => <g key={group.id} className="graph-folder" role="button" tabIndex={0}
            aria-label={groupName(group, t) + " · " + count(group.members.length, "note", locale)} onClick={() => onGroup(group.id)} onKeyDown={(e) => activate(e, () => onGroup(group.id))}>
            <title>{groupName(group, t)}</title>
            <foreignObject x={x - 135} y={y - h / 2 - 11} width="270" height="32"><span className="folder-chip"><Icon name="folder" size={15} /><b>{groupName(group, t)}</b><small>{group.members.length}</small></span></foreignObject>
          </g>)}
          {scene.marks.map((mark) => {
            const name = nodeName(mark);
            const accessibleName = db && mark.node && isHistoricalDatabaseNode(mark.node) ? name + " · " + t("Historical object") : name;
            return <g key={mark.key} role="button" tabIndex={0} aria-label={accessibleName} className={"graph-mark" + (mark.central ? " central" : "")}
              onClick={() => choose(mark)} onKeyDown={(e) => activate(e, () => choose(mark))}>
              <title>{accessibleName}</title>
              {db ? <foreignObject x={mark.x - CARD_W / 2} y={mark.y - CARD_H / 2} width={CARD_W} height={CARD_H}>
                <div className={"graph-db-card" + (mark.group ? " grouped" : "")}>
                  <small><Icon name={markIcon(mark)} size={15} />
                    {mark.group ? count(mark.group.members.length, "object", locale) : databaseNodeKind(mark.node!, t)}
                    {mark.central && <Icon name="check" size={14} />}</small>
                  <b>{name}</b>{mark.group && <span>{types(mark.group)}</span>}
                </div>
              </foreignObject> : <>
                <circle cx={mark.x} cy={mark.y} r={Math.max(20, mark.size + 5)} fill="transparent" />
                {mark.central && <circle className="focus-ring" cx={mark.x} cy={mark.y} r={mark.size + 7} />}
                <circle className={"note-dot tone-" + (mark.tone ?? 0)} cx={mark.x} cy={mark.y} r={mark.size} />
                <foreignObject className={mark.label ? "note-caption" : "note-caption detail-only"} x={mark.x - 83} y={mark.y + mark.size + 4} width="166" height="47"><span>{name}</span></foreignObject>
              </>}
            </g>;
          })}
        </svg>
      </div>
    </div>
    <div className="graph-map-foot">
      <span>{t("On the map")} <b>{markedNodes}/{scopeNodes}</b> {t(unit === "group" ? "groups" : unit === "object" ? "objects" : "notes")} · <b>{drawnEdges}/{scopeEdges}</b> {t(scene.grouped ? "links between groups" : "links")}</span>
      {db && visibleRelations.length > 0 && <span className="graph-legend"><span aria-hidden="true">⟶</span> {visibleRelations.map((r) => relationName(r, t)).join(" · ")}</span>}
    </div>
  </section>;
}
