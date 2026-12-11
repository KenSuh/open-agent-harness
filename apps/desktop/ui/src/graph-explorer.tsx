import { useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { Icon } from "./icons";
import { GraphCanvas, initialCamera } from "./graph-canvas";
import { count, databaseNodeKind, groupName, isHistoricalDatabaseNode, kindName, relationName, translator, type GraphText } from "./graph-copy";
import { DB_OVERVIEW_LIMIT, isUncertain, type GraphEdge, type GraphIndex, type GraphNode, type GraphNote, type GraphTransport, type GroupLink } from "./graph-data";
import { layoutGraph, type GraphView, type Wire } from "./graph-layout";
import type { GraphKind, GraphLocale } from "./graph-route";

function Pages<T>({ items, children, t }: { items: T[]; children(item: T, i: number): ReactNode; t: GraphText }) {
  const [page, setPage] = useState(0);
  const start = page * 10;
  return <><ul className="graph-list">{items.slice(start, start + 10).map((item, i) => <li key={i}>{children(item, start + i)}</li>)}</ul>
    {items.length > 10 && <nav className="graph-pages" aria-label={t("Directory")}>
      <button aria-label={t("Previous page")} disabled={!page} onClick={() => setPage(page - 1)}><Icon name="back" size={16} /></button>
      <span>{start + 1}–{Math.min(start + 10, items.length)} / {items.length}</span>
      <button aria-label={t("Next page")} disabled={start + 10 >= items.length} onClick={() => setPage(page + 1)}><Icon name="right" size={16} /></button>
    </nav>}</>;
}
function locationOf(edge: GraphEdge, t: GraphText) {
  return edge.path ? edge.path + (edge.line && edge.line > 0 ? ":" + edge.line : "") : t("Location not supplied");
}
function databaseGroup(node: GraphNode) {
  return node.group === node.kind || isHistoricalDatabaseNode(node) ? "" : node.group;
}

function NoteReader({ node, transport, t }: { node: GraphNode; transport: GraphTransport; t: GraphText }) {
  const [open, setOpen] = useState(false);
  const [reply, setReply] = useState<GraphNote | "error" | null>(null);
  useEffect(() => {
    if (!open) return;
    let current = true;
    transport.note(node.id).then((note) => { if (current) setReply(note); }, () => { if (current) setReply("error"); });
    return () => { current = false; };
  }, [open, transport, node.id]);
  return <div className="graph-note-reader">
    <button type="button" className="graph-note-open" aria-expanded={open} onClick={() => { setReply(null); setOpen(!open); }}>
      <Icon name="book" size={17} />{t(open ? "Close note" : "Open note")}
    </button>
    {open && (!reply || reply === "error" ? <p role="status">{t(reply === "error" ? "The note could not be read." : "Reading note…")}</p> :
      <article aria-label={reply.title}><small>{reply.path}</small><pre tabIndex={0}>{reply.content}</pre></article>)}
  </div>;
}

export function GraphExplorer({ kind, locale, index, transport, query, setQuery, searchRef }: {
  kind: GraphKind; locale: GraphLocale; index: GraphIndex; transport: GraphTransport;
  query: string; setQuery(query: string): void; searchRef: React.RefObject<HTMLInputElement | null>;
}) {
  const t = useMemo(() => translator(locale), [locale]);
  const db = kind === "database";
  const [view, setView] = useState<GraphView>({ type: "overview" });
  const [edge, setEdge] = useState<GraphEdge | null>(null);
  const [bundle, setBundle] = useState<GroupLink | null>(null);
  const [showGroups, setShowGroups] = useState(!db || index.nodes.length > DB_OVERVIEW_LIMIT);
  const camera = useRef(initialCamera());
  const heading = useRef<HTMLHeadingElement>(null);
  const focusNext = useRef(false);
  const needle = query.trim().toLocaleLowerCase(locale);
  const matches = useMemo(() => {
    if (!needle) return [];
    const includes = (text?: string | null) => text?.toLocaleLowerCase(locale).includes(needle);
    return index.nodes.filter((n) => {
      if (includes(n.label) || includes(n.path)) return true;
      if (db) return includes(databaseNodeKind(n, t)) || includes(databaseGroup(n));
      return includes(groupName(index.groups[index.groupOf.get(n.id)!]!, t));
    });
  }, [index, needle, locale, db, t]);
  const scene = useMemo(() => layoutGraph(index, kind, view, edge), [index, kind, view, edge]);
  const node = view.type === "focus" ? index.byId.get(view.id)! : null;
  const nodeLocation = db && node ? [databaseGroup(node), node.path].filter(Boolean).join(" · ") : node?.path || node?.group;
  const group = view.type === "group" ? index.groups[view.id]! : null;
  const incoming = node ? index.incoming.get(node.id) ?? [] : [];
  const outgoing = node ? index.outgoing.get(node.id) ?? [] : [];
  const viewKey = view.type === "overview" ? view.type : view.type + "/" + view.id;
  const label = node?.label ?? (group ? groupName(group, t) : t("Overview"));
  const scopes = useMemo(() => {
    if (scene.grouped) return [index.groups.length, index.groupLinks.reduce((n, l) => n + l.edges.length, 0)];
    if (view.type === "group") {
      const g = index.groups[view.id]!;
      const links = g.members.reduce((n, member) => n + (index.outgoing.get(member.id) ?? []).filter((e) => index.groupOf.get(e.target) === view.id).length, 0);
      return [g.members.length, links];
    }
    if (view.type === "focus") {
      const edges = new Set([...(index.incoming.get(view.id) ?? []), ...(index.outgoing.get(view.id) ?? [])]);
      const nodes = new Set([view.id]);
      for (const e of edges) { nodes.add(e.source); nodes.add(e.target); }
      return [nodes.size, edges.size];
    }
    return [index.nodes.length, index.edges.length];
  }, [index, scene.grouped, view]);
  function navigate(next: GraphView, evidence: GraphEdge | null = null, link: GroupLink | null = null) {
    focusNext.current = true;
    setQuery(""); setView(next); setEdge(evidence); setBundle(link);
  }
  function focus(id: string) { navigate({ type: "focus", id }); }
  function overview() { navigate({ type: "overview" }); }
  function showWire(wire: Wire) {
    if (wire.bundled) navigate(view, null, { source: wire.from.group!.id, target: wire.to.group!.id, edges: wire.edges });
    else {
      const first = wire.edges[0]!;
      navigate(node ? view : { type: "focus", id: first.source }, first);
    }
  }
  useLayoutEffect(() => {
    if (focusNext.current) { heading.current?.focus(); focusNext.current = false; }
  }, [view, edge, bundle, query]);
  function nodeRow(n: GraphNode) {
    return <button className="graph-directory-row" onClick={() => focus(n.id)}>
      <Icon name={db ? "flow" : "doc"} size={17} /><span><b>{n.label}</b><small>{db ? databaseNodeKind(n, t) : n.path || n.group}</small></span><Icon name="right" size={15} />
    </button>;
  }
  function edgeRows(edges: GraphEdge[], direction: "in" | "out") {
    if (!edges.length) return null;
    return <section className="graph-relations">
      <h3>{direction === "in" ? t(db ? "Referenced by" : "Incoming links") : t(db ? "References" : "Outgoing links")} <small>{edges.length}</small></h3>
      <Pages key={viewKey + direction} items={edges} t={t}>{(item) => {
        const other = index.byId.get(direction === "in" ? item.source : item.target)!;
        return <div className="graph-related-row">
          <button className="graph-directory-row" onClick={() => focus(other.id)}>
            <span aria-hidden="true" className="direction-arrow">{direction === "in" ? "↙" : "↗"}</span>
            <span><b>{other.label}</b><small>{relationName(item.relation, t)}</small></span>
          </button>
          <button className="graph-evidence-btn" title={t("View evidence")} aria-label={t("View evidence") + " · " + other.label + " · " + locationOf(item, t)} onClick={() => navigate(view, item)}><Icon name="link" size={17} /></button>
        </div>;
      }}</Pages>
    </section>;
  }
  function keydown(event: React.KeyboardEvent) {
    if (event.key === "Escape") {
      if (query) { setQuery(""); searchRef.current?.focus(); }
      else if (edge || bundle) navigate(view);
      else if (view.type !== "overview") overview();
      else searchRef.current?.focus();
    }
  }
  const search = searchRef.current;
  useEffect(() => {
    if (!search) return;
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (e.isComposing) return;
      if (e.key === "Enter" && matches[0]) { e.preventDefault(); focus(matches[0].id); }
      if (e.key === "Escape") { e.preventDefault(); setQuery(""); }
    };
    search.addEventListener("keydown", onKey);
    return () => search.removeEventListener("keydown", onKey);
  }, [search, matches, setQuery]);
  const groupWord = db ? "group" : "folder", nodeWord = db ? "object" : "note";
  const groupConnections = useMemo(() => db && group ? index.groupLinks.filter((link) => link.source === group.id || link.target === group.id) : [], [db, index, group]);
  const units = db ? t("Objects") : t("Notes");
  const groupLabel = db ? t("Groups") : t("Folders");
  const panelTitle = needle ? t("Search results") : edge ? t("Evidence") : bundle ? t("Connections between groups") : group || node ? label : t("Directory");
  return <div className="graph-workspace" onKeyDown={keydown}>
    <button className="graph-skip" onClick={() => heading.current?.focus()}>{t("Skip to list")}</button>
    <GraphCanvas key={viewKey} kind={kind} locale={locale} view={view} scene={scene} camera={camera} label={label}
      selectedEdge={edge ?? undefined} scopeNodes={scopes[0]!} scopeEdges={scopes[1]!}
      onNode={focus} onGroup={(id) => navigate({ type: "group", id })} onOverview={overview} onWire={showWire} />
    <aside className="graph-inspector" aria-label={panelTitle}>
      <header className="graph-panel-head">
        {node && !needle && !edge && <small>{t("One-hop focus")} · {db ? databaseNodeKind(node, t) : kindName(node.kind, t)}</small>}
        {group && !needle && <small>{groupLabel} · {count(group.members.length, nodeWord, locale)}</small>}
        <h2 ref={heading} tabIndex={-1}>{panelTitle}</h2>
        {node && !needle && !edge && nodeLocation && <p className="graph-path">{nodeLocation}</p>}
      </header>
      {needle ? <>
        <p className="graph-panel-count" role="status">{count(matches.length, "result", locale)}</p>
        {matches.length ? <Pages key={"search/" + query} items={matches} t={t}>{nodeRow}</Pages> : <p className="graph-panel-message">{t("No matches")}</p>}
      </> : edge ? <div className="graph-evidence">
        <div className="graph-evidence-relation"><Icon name="link" size={16} />{relationName(edge.relation, t)}{isUncertain(edge.relation) && <> · {t("Unverified")}</>}</div>
        {(["source", "target"] as const).map((side) => <div className="graph-endpoint" key={side}><small>{t(side === "source" ? "Source" : "Target")}</small>{nodeRow(index.byId.get(edge[side])!)}</div>)}
        <div className="graph-provenance"><small>{t(db ? "SQL source" : "Source note")}</small><code>{locationOf(edge, t)}</code></div>
        {!db && <NoteReader key={edge.source} node={index.byId.get(edge.source)!} transport={transport} t={t} />}
        <button className="graph-text-button" onClick={() => navigate(view)}><Icon name="back" size={15} />{t(db ? "Back to object" : "Back to note")}</button>
      </div> : bundle ? <>
        <p className="graph-panel-count">{count(bundle.edges.length, "link", locale)}</p>
        <Pages key={"bundle/" + bundle.source + "/" + bundle.target} items={bundle.edges} t={t}>{(item) =>
          <button className="graph-directory-row" onClick={() => navigate({ type: "focus", id: item.source }, item)}>
            <span><b>{index.byId.get(item.source)!.label} → {index.byId.get(item.target)!.label}</b><small>{locationOf(item, t)}</small></span><Icon name="right" size={15} />
          </button>}</Pages>
        <button className="graph-text-button" onClick={() => navigate(view)}><Icon name="back" size={15} />{t(group ? "Back to group" : "Back to overview")}</button>
      </> : node ? <>
        {!db && <NoteReader key={node.id} node={node} transport={transport} t={t} />}
        {edgeRows(incoming, "in")}{edgeRows(outgoing, "out")}
        {!incoming.length && !outgoing.length && <p className="graph-panel-message">{t("No connections in this snapshot.")}</p>}
      </> : group ? <>
        <Pages key={viewKey} items={group.members} t={t}>{nodeRow}</Pages>
        {groupConnections.length > 0 && <section className="graph-relations"><h3>{t("Connections between groups")}</h3>
          <Pages key={viewKey + "/links"} items={groupConnections} t={t}>{(link) =>
            <button className="graph-directory-row" onClick={() => navigate(view, null, link)}>
              <span><b>{groupName(index.groups[link.source]!, t)} → {groupName(index.groups[link.target]!, t)}</b><small>{count(link.edges.length, "link", locale)}</small></span><Icon name="right" size={15} />
            </button>}</Pages>
        </section>}
      </> : <>
        <div className="graph-switch" aria-label={t("Directory")} role="group">
          <button aria-pressed={showGroups} onClick={() => setShowGroups(true)}>{groupLabel} <small>{index.groups.length}</small></button>
          <button aria-pressed={!showGroups} onClick={() => setShowGroups(false)}>{units} <small>{index.nodes.length}</small></button>
        </div>
        {showGroups ? <Pages key={groupWord} items={index.groups} t={t}>{(g) => <button className="graph-directory-row" onClick={() => navigate({ type: "group", id: g.id })}>
          <i className={"graph-folder-icon tone-" + g.id % 4}><Icon name={db ? "map" : "folder"} size={18} /></i><span><b>{groupName(g, t)}</b><small>{count(g.members.length, nodeWord, locale)}</small></span><Icon name="right" size={15} />
        </button>}</Pages> : <Pages key={nodeWord} items={index.nodes} t={t}>{nodeRow}</Pages>}
      </>}
    </aside>
  </div>;
}
