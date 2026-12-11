import { invoke } from "@tauri-apps/api/core";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { useEffect, useRef, useState } from "react";
import { Icon } from "./icons";
import { count, titleFor, translator } from "./graph-copy";
import { indexGraph, type GraphIndex, type GraphNote, type GraphSnapshot, type GraphTransport } from "./graph-data";
import { GraphExplorer } from "./graph-explorer";
import type { GraphKind, GraphLocale } from "./graph-route";
import "./graph-window.css";

export const nativeGraph: GraphTransport = {
  read: (follow) => invoke<GraphSnapshot>("graph_read", { follow }),
  note: (id) => invoke<GraphNote>("graph_note", { id }),
  onChange: (listener) => getCurrentWebviewWindow().listen("graph-project-changed", listener),
};

type Load = { state: "loading" | "error" | "changed" } | { state: "loaded"; graph: GraphSnapshot; generation: number };
interface Props { kind: GraphKind; locale: GraphLocale; transport: GraphTransport }

function IndexedExplorer({ graph, kind, locale, transport, query, setQuery, searchRef }: Props & {
  graph: GraphSnapshot; query: string; setQuery(query: string): void; searchRef: React.RefObject<HTMLInputElement | null>;
}) {
  const t = translator(locale);
  const [include, setInclude] = useState(false);
  const [ready, setReady] = useState<{ index: GraphIndex; include: boolean } | null>(null);
  useEffect(() => {
    function local() { setReady({ index: indexGraph(graph, include), include }); }
    if (graph.nodes.length + graph.edges.length < 500 || typeof Worker === "undefined") { local(); return; }
    let worker: Worker;
    try {
      worker = new Worker(new URL("./graph-worker.ts", import.meta.url), { type: "module" });
    } catch { local(); return; }
    let active = true;
    worker.onmessage = (event: MessageEvent<GraphIndex>) => {
      if (active) setReady({ index: event.data, include });
      worker.terminate();
    };
    worker.onerror = () => { worker.terminate(); if (active) local(); };
    worker.postMessage({ graph, includeUncertain: include });
    return () => { active = false; worker.terminate(); };
  }, [graph, include]);
  const index = ready?.include === include ? ready.index : null;
  return <>
    {ready && (ready.index.uncertain > 0 || ready.index.missingEndpoints > 0) && <div className="graph-limit-row">
      {ready.index.uncertain > 0 && <label><input type="checkbox" checked={include} onChange={(e) => setInclude(e.target.checked)} />{t("Show unverified links")} ({ready.index.uncertain})</label>}
      {ready.index.missingEndpoints > 0 && <span>{t("Links with missing endpoints")} · {ready.index.missingEndpoints}</span>}
    </div>}
    {index ? <GraphExplorer kind={kind} locale={locale} index={index} transport={transport} query={query} setQuery={setQuery} searchRef={searchRef} /> :
      <p className="graph-state" role="status">{t("Loading map…")}</p>}
  </>;
}

export function GraphWindow({ kind, locale, transport }: Props) {
  const t = translator(locale), title = titleFor(kind, t), wiki = kind === "wiki";
  const [request, setRequest] = useState({ follow: false });
  const [load, setLoad] = useState<Load>({ state: "loading" });
  const [query, setQuery] = useState("");
  const search = useRef<HTMLInputElement>(null);
  useEffect(() => {
    let active = true, generation = 0;
    let off: (() => void) | undefined;
    setLoad({ state: "loading" });
    setQuery("");
    async function read(follow: boolean) {
      const started = ++generation;
      try {
        const graph = await transport.read(follow);
        if (!active || started !== generation) return;
        if (graph.schema !== 1 || graph.kind !== kind) { setLoad({ state: "error" }); return; }
        setLoad(graph.state === "project-changed" ? { state: "changed" } : { state: "loaded", graph, generation });
      } catch { if (active && started === generation) setLoad({ state: "error" }); }
    }
    transport.onChange(() => {
      if (!active) return;
      setLoad({ state: "changed" });
      setQuery("");
      void read(false);
    }).then((stop) => {
      if (!active) { stop(); return; }
      off = stop;
      if (!generation) void read(request.follow);
    }, () => { if (active) setLoad({ state: "error" }); });
    return () => { active = false; off?.(); };
  }, [kind, request, transport]);
  const graph = load.state === "loaded" ? load.graph : null;
  const name = graph?.project_name;
  useEffect(() => { document.title = name ? title + " · " + name : title; }, [name, title]);
  useEffect(() => {
    const shortcut = (e: KeyboardEvent) => {
      if (e.key === "/" && !e.ctrlKey && !e.metaKey && !e.altKey && !(e.target instanceof HTMLInputElement)) {
        e.preventDefault(); search.current?.focus();
      }
    };
    window.addEventListener("keydown", shortcut);
    return () => window.removeEventListener("keydown", shortcut);
  }, []);
  const usable = Boolean(graph && graph.state !== "missing" && graph.state !== "empty" && graph.nodes.length);
  const limited = graph && (graph.truncated || (graph.total_nodes ?? 0) > graph.nodes.length || (graph.total_edges ?? 0) > graph.edges.length);
  const noCoverage = graph && graph.nodes.length === 0 && graph.edges.length === 0 && graph.total_nodes == null && graph.total_edges == null;
  const aboveReadLimit = noCoverage && graph.state === "stale" && graph.truncated;
  const showCounts = graph && !(aboveReadLimit || (noCoverage && graph.state === "missing"));
  const notices: string[] = [];
  if (graph?.state === "stale") notices.push(t("Previous snapshot"));
  if (limited) notices.push(t("Limited snapshot"));
  if (graph?.unresolved_links) notices.push(t("Unresolved links") + " · " + graph.unresolved_links);
  if (graph?.unparsed_files) notices.push(t(wiki ? "Unread notes" : "Unparsed SQL files") + " · " + graph.unparsed_files);
  const searchLabel = t(wiki ? "Find a note" : "Find a database object");
  return <main className="graph-window">
    <header className="graph-head">
      <div className="graph-heading">
        <span className="graph-app-icon"><Icon name={wiki ? "map" : "flow"} size={29} /></span>
        <div>{name && <p className="graph-project"><Icon name="folder" size={14} />{name}</p>}<h1>{title}</h1></div>
      </div>
      <div className="graph-search"><Icon name="search" size={18} />
        <input ref={search} type="search" aria-label={searchLabel} aria-keyshortcuts="/" placeholder={searchLabel} value={query} disabled={!usable} onChange={(e) => setQuery(e.target.value)} />
        {query ? <button aria-label={t("Clear search")} onClick={() => { setQuery(""); search.current?.focus(); }}><Icon name="x" size={15} /></button> : <kbd aria-hidden="true">/</kbd>}
      </div>
    </header>
    {graph && (showCounts || notices.length > 0) && <div className="graph-summary">{showCounts && <span>{limited && <>{t("Received")} · </>}
      {count(graph.nodes.length, wiki ? "note" : "object", locale)}{limited && graph.total_nodes != null && " / " + graph.total_nodes.toLocaleString(locale)}
      <i aria-hidden="true">·</i>{count(graph.edges.length, "link", locale)}{limited && graph.total_edges != null && " / " + graph.total_edges.toLocaleString(locale)}</span>}
      {notices.length > 0 && <span className="graph-notices" role="status"><Icon name="info" size={15} />{notices.join(" · ")}</span>}
    </div>}
    {load.state === "loaded" && usable ? <IndexedExplorer key={load.generation} graph={load.graph} kind={kind} locale={locale} transport={transport} query={query} setQuery={setQuery} searchRef={search} /> :
      <div className="graph-state" role="status">
        <Icon name={load.state === "changed" ? "folder" : load.state === "error" ? "alert" : wiki ? "book" : "flow"} size={36} />
        <h2>{load.state === "loading" ? t("Loading map…") : load.state === "error" ? t("The map could not be read.") :
          load.state === "changed" ? t("Project changed") : !name ? t("Select a project in the main window.") :
          graph?.state === "missing" ? t(wiki ? "No Wiki is available for this project." : "Open Impact Map in the main window and refresh it.") :
          !wiki && aboveReadLimit ? t("The stored Impact Map exceeds the read limit.") :
          graph?.state === "stale" || limited ? t(wiki ? "No notes returned in this snapshot." : "No objects returned in this snapshot.") :
          t(wiki ? "No Wiki notes found." : "No readable DB definitions in this project.")}</h2>
        {load.state !== "loading" && <button onClick={() => setRequest({ follow: load.state === "changed" })}>
          <Icon name="refresh" size={16} />{t(load.state === "changed" ? "Open current project" : "Try again")}
        </button>}
      </div>}
  </main>;
}
