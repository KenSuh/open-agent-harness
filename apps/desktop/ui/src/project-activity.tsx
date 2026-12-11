// 한국어: 프로젝트 활동 화면 — 작업 중(세션별 탭·고치는 곳과 1차·2차 영향 카드 그림)·검증(게이트별·세션별 증거)·자동 진행(준비·규칙·리스·게이트)을 실제 응답으로만 그린다. 요청은 프로젝트 ID 와 요청 번호에 묶이고 지난 프로젝트의 답은 버린다.
import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import type { ErrorDto, RulesStateDto } from "./contract";
import { AGENT_LABELS, isAgentId } from "./agentIdentity";
import { AgentMark, FeatureArt } from "./brand";
import { Icon, type IconName } from "./icons";
import { LeadCard, PageHead, Seal, type SealTone } from "./page-head";
import { CoreText, rich, useI18n, useT, type Locale, type MessageId, type Translate } from "./i18n";
import { useActivityText, type ActivityMessage } from "./i18n/activity";
import "./project-activity.css";
import {
  badReply,
  type ActivityImpactDto,
  type ActivitySnapshotDto,
  type GateRow,
  type GateState,
  type ImpactEdge,
  type ImpactEdgeBinding,
  type SessionRow,
} from "./projectActivity";
import { overallOf, type Overall, type ProjectSetup } from "./projectSetup";
import { usePreparation } from "./project-setup";
import { toErrorDto, type Transport } from "./transport/types";
import type { ActivityReader } from "./activity-reader";

/** After this long a read still in progress says so, and stays cancellable by leaving the page. */
const SLOW_MS = 4000;

type Read<T> =
  | { readonly phase: "loading"; readonly slow: boolean }
  | { readonly phase: "ready"; readonly value: T; readonly refreshing?: boolean }
  | { readonly phase: "error"; readonly error: ErrorDto };

const changedProject = (): ErrorDto => ({
  code: "UI_PROJECT_CHANGED",
  message: "The answer was for another project or plan, so it was not used.",
  hint: null,
});

/**
 * One fenced read: it starts when `key` changes, says when it is slow, and keeps only the newest answer that passes
 * `accept`. Leaving the page or changing the key drops any answer still on its way.
 */
function useFencedRead<T>(key: string | ActivityReader | null, read: (force: boolean) => Promise<T>, accept: (value: T) => boolean, previous?: () => T | undefined): [Read<T>, () => void] {
  const startingRead = (): Read<T> => {
    const value = previous?.();
    return value === undefined ? { phase: "loading", slow: false } : { phase: "ready", value, refreshing: true };
  };
  const [state, setState] = useState(() => ({ key, read: startingRead() }));
  const ticket = useRef(0);
  const [attempt, setAttempt] = useState(0);
  const readRef = useRef(read);
  readRef.current = read;
  const acceptRef = useRef(accept);
  acceptRef.current = accept;

  useEffect(() => {
    if (key === null) return;
    const mine = ++ticket.current;
    setState({ key, read: startingRead() });
    const timer = window.setTimeout(() => {
      if (mine === ticket.current) setState((now) => (now.read.phase === "loading" ? { key, read: { phase: "loading", slow: true } } : now));
    }, SLOW_MS);
    readRef.current(attempt > 0).then(
      (value) => {
        if (mine !== ticket.current) return;
        setState({ key, read: acceptRef.current(value) ? { phase: "ready", value } : { phase: "error", error: changedProject() } });
      },
      (raw: unknown) => {
        if (mine === ticket.current) setState({ key, read: { phase: "error", error: toErrorDto(raw) } });
      },
    );
    return () => {
      window.clearTimeout(timer);
      ticket.current += 1;
    };
  }, [key, attempt]);

  const again = useCallback(() => setAttempt((now) => now + 1), []);
  // A key that changed this render has no answer yet: what was read for the earlier key is never shown under it.
  return [state.key === key ? state.read : startingRead(), again];
}

export function useActivitySnapshot(reader: ActivityReader): [Read<ActivitySnapshotDto>, () => void] {
  return useFencedRead(reader, reader.read, () => true, reader.previous);
}

export function ActivityRefreshing({ read }: { read: Read<ActivitySnapshotDto> }) {
  const t = useT();
  return read.phase === "ready" && read.refreshing
    ? <p className="muted" role="status">{t("Showing the last read while checking for changes…")}</p>
    : null;
}

function formatTime(value: string, locale: Locale): string {
  const time = Date.parse(value);
  if (Number.isNaN(time)) return value;
  return new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" }).format(time);
}

function ErrorLine({ error, onRetry }: { error: ErrorDto; onRetry?: () => void }) {
  const t = useT();
  return (
    <div className="activity-problem" role="alert" data-activity-state="failed">
      <p className="status-error">
        <span translate="no">{error.code}</span>: <CoreText text={error.message} />
        {error.hint ? <> <CoreText text={error.hint} /></> : null}
      </p>
      {onRetry ? (
        <button type="button" onClick={onRetry}>
          {t("Try Again")}
        </button>
      ) : null}
    </div>
  );
}

function Loading({ slow, text }: { slow: boolean; text: MessageId }) {
  const t = useT();
  return (
    <p className="muted activity-loading" role="status" data-activity-state={slow ? "slow" : "loading"}>
      {t(text)} {slow ? t("This is taking longer than usual. You can leave this page; nothing is changed.") : null}
    </p>
  );
}

/** What a snapshot that has nothing to show means: no source is set up, or the source has nothing yet. */
function Unavailable({ reason, text, onRetry }: { reason: string | null; text: MessageId; onRetry: () => void }) {
  const t = useT();
  return (
    <div className="activity-empty" data-activity-state="unavailable">
      <p>{t(text)}</p>
      {reason ? (
        <p className="muted">
          {t("Reason reported:")} <code translate="no">{reason}</code>
        </p>
      ) : null}
      <button type="button" onClick={onRetry}>
        {t("Check Again")}
      </button>
    </div>
  );
}

function AgentName({ agent }: { agent: string }) {
  return (
    <span className="agent-name">
      <AgentMark agent={agent} />
      <span translate="no">{isAgentId(agent) ? AGENT_LABELS[agent] : agent}</span>
    </span>
  );
}

/** A file named by the project: always text, never a link that could leave the app. */
function FileName({ path }: { path: string }) {
  return (
    <code className="file-name" translate="no">
      {path}
    </code>
  );
}

const SESSION_STATE: Record<SessionRow["state"], MessageId> = { active: "Active", expired: "Expired" };
const SESSION_SIGN: Record<SessionRow["state"], string> = { active: "●", expired: "○" };

const agentLabel = (agent: string) => (isAgentId(agent) ? AGENT_LABELS[agent] : agent);

/** A time of today as its clock time, any other day with its date too. */
function clock(value: string, locale: Locale): string {
  const time = Date.parse(value);
  if (Number.isNaN(time)) return value;
  const sameDay = new Date(time).toDateString() === new Date().toDateString();
  return new Intl.DateTimeFormat(locale, sameDay ? { timeStyle: "short" } : { month: "numeric", day: "numeric", hour: "numeric", minute: "2-digit" }).format(time);
}

/** A path as its folder and its own name, so a card can lead with the name. */
function splitPath(path: string): { dir: string; base: string } {
  const trimmed = path.endsWith("/") ? path.slice(0, -1) : path;
  const cut = trimmed.lastIndexOf("/");
  return cut < 0 ? { dir: "", base: path } : { dir: trimmed.slice(0, cut + 1), base: path.slice(cut + 1) };
}

/** A lease scope covers a path when it names it, or names a folder (ending in a slash) that holds it. */
const covers = (scope: string, path: string) => scope === path || (scope.endsWith("/") && path.startsWith(scope));

/** Another lease whose recorded scope holds this path: the only collision the supplied data supports. */
function holderOf(path: string, current: SessionRow, sessions: readonly SessionRow[]): SessionRow | null {
  return sessions.find((other) => other.id !== current.id && other.scope.some((scope) => covers(scope, path))) ?? null;
}

const BINDING_LABEL: Record<ImpactEdgeBinding, MessageId> = {
  pin: "Gate pin",
  exec: "Gate runs it",
  link: "Linked",
  mention: "Mentioned",
};
const confirmedBinding = (binding: ImpactEdgeBinding) => binding === "pin" || binding === "exec";
const STRENGTH: Record<ImpactEdgeBinding, number> = { pin: 3, exec: 3, link: 2, mention: 1 };
/** The short tag a card wears for its strongest relation, as in the design. */
const BINDING_TAG: Record<ImpactEdgeBinding, ActivityMessage> = { pin: "Confirmed", exec: "Confirmed", link: "Linked", mention: "Possible" };

function EdgeList({ title, edges, empty, order }: { title: string; edges: readonly ImpactEdge[]; empty: MessageId; order: "first" | "second" }) {
  const t = useT();
  return (
    <section className="edge-list" data-edge-order={order} aria-label={title}>
      <h5>
        {title} <span className="explorer-count">{edges.length}</span>
      </h5>
      {edges.length === 0 ? (
        <p className="muted">{t(empty)}</p>
      ) : (
        <ul>
          {edges.map((edge) => (
            <li key={edge.from + "→" + edge.to + ":" + edge.binding} data-binding={edge.binding}>
              <FileName path={edge.to} />{" "}
              <span className="explorer-badge" data-binding={edge.binding}>
                {t(BINDING_LABEL[edge.binding])}
              </span>{" "}
              <span className="muted">
                {t("from")} <FileName path={edge.from} />
              </span>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

const IMPACT_STATE: Record<ActivityImpactDto["state"], MessageId> = {
  ready: "Current for this checkout",
  stale: "Not current for this checkout",
  unavailable: "No trustworthy map",
};

type Lane = "changed" | "first" | "second";
/** Cards a lane shows before its "more" card, as in the design. */
const LANE_LIMIT: Record<Lane, number> = { changed: 5, first: 5, second: 4 };
type LineKind = "e-pin" | "e-link" | "e-maybe" | "e-touch" | "e-touch e-maybe" | "e-2nd" | "e-2nd e-maybe";

interface DiagramNode {
  readonly key: string;
  readonly lane: Lane;
  readonly path: string;
  readonly binding: ImpactEdgeBinding | null;
  readonly count: number;
  readonly via: readonly string[];
  readonly holder: SessionRow | null;
}

interface DiagramLink {
  readonly from: string;
  readonly to: string;
  readonly kind: LineKind;
}

/** One lane's nodes, keyed by path, in the order the answer gives them, with every relation that reaches each. */
function laneOf(lane: Lane, edges: readonly ImpactEdge[], session: SessionRow, sessions: readonly SessionRow[]): DiagramNode[] {
  const byPath = new Map<string, { binding: ImpactEdgeBinding; count: number; via: string[] }>();
  for (const edge of edges) {
    const found = byPath.get(edge.to);
    if (!found) byPath.set(edge.to, { binding: edge.binding, count: 1, via: [edge.from] });
    else {
      found.count += 1;
      if (!found.via.includes(edge.from)) found.via.push(edge.from);
      if (STRENGTH[edge.binding] > STRENGTH[found.binding]) found.binding = edge.binding;
    }
  }
  return Array.from(byPath, ([path, value]) => ({ key: lane + ":" + path, lane, path, ...value, holder: holderOf(path, session, sessions) }));
}

/** The line between two cards, named for the design's stroke: solid confirmed, lighter linked, dashed possible. */
function lineKind(lane: Lane, binding: ImpactEdgeBinding, touches: boolean): LineKind {
  const maybe = binding === "mention";
  if (lane === "second") return maybe ? "e-2nd e-maybe" : "e-2nd";
  if (touches) return maybe ? "e-touch e-maybe" : "e-touch";
  return confirmedBinding(binding) ? "e-pin" : maybe ? "e-maybe" : "e-link";
}

function SessionTag({ session, near }: { session: SessionRow; near?: boolean }) {
  const at = useActivityText();
  return (
    <span className="lm-ses">
      <AgentMark agent={session.agent} size={16} />
      <span className="lm-who" translate="no">
        {agentLabel(session.agent)} · {sessionLabel(session)}
      </span>
      {near ? <span className="lm-near">· {at("touching session")}</span> : null}
    </span>
  );
}

function DiagramCard({ node, own, register }: { node: DiagramNode; own: SessionRow | null; register: (key: string, element: HTMLElement | null) => void }) {
  const at = useActivityText();
  const { dir, base } = splitPath(node.path);
  const state = own ? (own.state === "active" ? "lm-run" : "lm-stale") : node.holder ? (node.holder.state === "active" ? "lm-warn" : "lm-stale") : "";
  const classes = ["lm-node", "lm-" + node.lane, own ? "lm-own" : "", state].filter(Boolean).join(" ");
  return (
    <li className={classes} ref={(element) => register(node.key, element)} data-node={node.path} data-lane={node.lane}>
      {node.binding && node.lane === "first" ? (
        <span className="lm-tag" data-binding={node.binding}>
          {at(BINDING_TAG[node.binding])}
          {node.count > 1 ? " " + String(node.count) : ""}
        </span>
      ) : null}
      {dir ? (
        <span className="lm-path" translate="no">
          {dir}
        </span>
      ) : null}
      <span className="lm-name" translate="no">
        {base}
      </span>
      {node.lane === "second" && node.via.length > 0 ? (
        <span className="lm-near">{rich(at("via {name}"), { name: <span translate="no">{node.via.map((path) => splitPath(path).base).join(", ")}</span> })}</span>
      ) : null}
      {own ? <SessionTag session={own} /> : node.holder ? <SessionTag session={node.holder} near={node.lane === "first"} /> : null}
    </li>
  );
}

const LANE_HEAD: Record<Lane, ActivityMessage> = {
  changed: "Changed or in scope",
  first: "First order · directly connected",
  second: "Second order · one step further",
};
const LANE_MORE: Record<Lane, ActivityMessage> = { changed: "{count} more changed", first: "{count} more first-order", second: "{count} more second-order" };
const LEGEND: readonly { kind: LineKind; text: ActivityMessage }[] = [
  { kind: "e-pin", text: "Confirmed · a gate pins or runs it" },
  { kind: "e-link", text: "Linked · code refers to it" },
  { kind: "e-maybe", text: "Possible · named or changed together" },
  { kind: "e-touch", text: "Touches another session's scope" },
];

const round = (value: number) => Math.round(value * 10) / 10;

/**
 * The session's neighbourhood as the design's three lanes of cards: what it changes, what is directly connected, and
 * one step further. Lines are measured from the cards' own edges after layout. Each lane shows its first few cards and
 * a "more" card for the rest; every relation is also in the list, which narrow windows show instead of the picture.
 */
export function ImpactDiagram({ session, sessions, impact, second }: {
  session: SessionRow;
  sessions: readonly SessionRow[];
  impact: ActivityImpactDto;
  second: readonly ImpactEdge[];
}) {
  const t = useT();
  const at = useActivityText();
  const [all, setAll] = useState<Record<Lane, boolean>>({ changed: false, first: false, second: false });
  const [list, setList] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  const cards = useRef(new Map<string, HTMLElement>());
  const [paths, setPaths] = useState<readonly { key: string; d: string; kind: LineKind }[]>([]);

  const changed: DiagramNode[] = Array.from(new Set(impact.changed), (path) => ({
    key: "changed:" + path, lane: "changed" as const, path, binding: null, count: 0, via: [], holder: null,
  }));
  const order = (nodes: readonly DiagramNode[], before: readonly DiagramNode[]) => {
    // Cards sit beside the card they come from, so lines cross as little as the data allows.
    const rank = (node: DiagramNode) => Math.min(...node.via.map((path) => before.findIndex((item) => item.path === path)).map((index) => (index < 0 ? 1e6 : index)));
    return [...nodes].sort((a, b) => rank(a) - rank(b));
  };
  const first = order(laneOf("first", impact.first, session, sessions), changed);
  const secondNodes = order(laneOf("second", second, session, sessions), first);
  const lanes: Record<Lane, DiagramNode[]> = { changed, first, second: secondNodes };
  const shown = (lane: Lane) => (all[lane] ? lanes[lane] : lanes[lane].slice(0, LANE_LIMIT[lane]));

  const links: DiagramLink[] = [];
  const visible = new Set([...shown("changed"), ...shown("first"), ...shown("second")].map((node) => node.key));
  const kinds = new Set<LineKind>();
  for (const [lane, edges, fromLane] of [["first", impact.first, "changed"], ["second", second, "first"]] as const) {
    for (const edge of edges) {
      const from = fromLane + ":" + edge.from;
      const to = lane + ":" + edge.to;
      if (!visible.has(from) || !visible.has(to)) continue;
      const target = lanes[lane].find((node) => node.key === to);
      const kind = lineKind(lane, edge.binding, Boolean(target?.holder));
      kinds.add(kind);
      if (!links.some((link) => link.from === from && link.to === to)) links.push({ from, to, kind });
    }
  }
  const linkKey = links.map((link) => link.from + ">" + link.to + "=" + link.kind).join("|");

  const register = useCallback((key: string, element: HTMLElement | null) => {
    if (element) cards.current.set(key, element);
    else cards.current.delete(key);
  }, []);

  useLayoutEffect(() => {
    const root = box.current;
    if (!root) return;
    const draw = () => {
      const base = root.getBoundingClientRect();
      const next = links.flatMap((link) => {
        const a = cards.current.get(link.from)?.getBoundingClientRect();
        const b = cards.current.get(link.to)?.getBoundingClientRect();
        if (!a || !b || a.width === 0 || b.width === 0) return [];
        const x1 = round(a.right - base.left);
        const y1 = round(a.top + a.height / 2 - base.top);
        const x2 = round(b.left - base.left);
        const y2 = round(b.top + b.height / 2 - base.top);
        const middle = round((x1 + x2) / 2);
        return [{ key: link.from + ">" + link.to, kind: link.kind, d: "M" + x1 + " " + y1 + "C" + middle + " " + y1 + " " + middle + " " + y2 + " " + x2 + " " + y2 }];
      });
      setPaths((now) => (now.length === next.length && now.every((item, index) => item.d === next[index]!.d && item.kind === next[index]!.kind) ? now : next));
    };
    draw();
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(draw);
    observer?.observe(root);
    return () => observer?.disconnect();
    // The links are rebuilt every render; their key says when they really changed.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [linkKey]);

  const own = (lane: Lane) => (lane === "changed" ? session : null);
  return (
    <>
      <div className="lm-scroll">
        <div className="lm" ref={box} role="group" aria-label={at("What this session changes and what it affects")}>
          <svg className="lm-lines" aria-hidden="true" focusable="false">
            {paths.map((path) => (
              <path key={path.key} className={path.kind} d={path.d} />
            ))}
          </svg>
          {(["changed", "first", "second"] as const).map((lane) => {
            const rest = lanes[lane].length - LANE_LIMIT[lane];
            return (
              <div key={lane} className="lm-lane" data-lane={lane}>
                <p className="lm-col">{at(LANE_HEAD[lane])}</p>
                <ul className="lm-stack">
                  {shown(lane).map((node) => (
                    <DiagramCard key={node.key} node={node} own={own(lane)} register={register} />
                  ))}
                  {lanes[lane].length === 0 && lane !== "changed" ? (
                    <li className="lm-node lm-empty">{at(lane === "first" ? "No first-order neighbours are recorded." : "No second-order neighbours are recorded.")}</li>
                  ) : null}
                  {rest > 0 ? (
                    <li className="lm-fold-item">
                      <button type="button" className="lm-node lm-fold" data-lane-more={lane} aria-expanded={all[lane]}
                        onClick={() => setAll((now) => ({ ...now, [lane]: !now[lane] }))}>
                        {all[lane] ? at("Show fewer") : at(LANE_MORE[lane], { count: rest })}
                      </button>
                    </li>
                  ) : null}
                </ul>
              </div>
            );
          })}
        </div>
      </div>
      <div className="lm-foot">
        {kinds.size > 0 ? (
          <ul className="lm-legend" aria-label={at("What this session changes and what it affects")}>
            {LEGEND.filter((item) => [...kinds].some((kind) => kind.split(" ").includes(item.kind))).map((item) => (
              <li key={item.kind} className="lm-li">
                <svg className="lm-lk" viewBox="0 0 34 8" aria-hidden="true" focusable="false">
                  <line className={item.kind} x1="0" y1="4" x2="34" y2="4" />
                </svg>
                {at(item.text)}
              </li>
            ))}
          </ul>
        ) : null}
        <button type="button" className="more lm-list-toggle" aria-expanded={list} onClick={() => setList((now) => !now)} data-relations-list>
          {list ? at("Hide List") : at("Show as List")}
        </button>
      </div>
      <div className="edge-lists lm-list" data-open={list ? "" : undefined}>
        <div className="edge-list">
          <h5>
            {t("Changed or in scope")} <span className="explorer-count">{changed.length}</span>
          </h5>
          <ul>
            {changed.map((node) => (
              <li key={node.path}>
                <FileName path={node.path} />
              </li>
            ))}
          </ul>
        </div>
        <EdgeList order="first" title={t("First-order neighbours")} edges={impact.first} empty="The map records no direct neighbours for these files." />
        <EdgeList order="second" title={t("Second-order neighbours")} edges={second} empty="The map records no second-order neighbours." />
      </div>
    </>
  );
}

/**
 * One session's bounded impact, read when its tab is visited, both hops at once. An answer for another project or
 * session is dropped. A lease whose worktree is gone keeps its tab, but a map refresh cannot help it, so none is offered.
 */
function SessionImpact({ transport, projectId, session, sessions, onOpenImpact }: {
  transport: Transport;
  projectId: string;
  session: SessionRow;
  sessions: readonly SessionRow[];
  onOpenImpact: () => void;
}) {
  const t = useT();
  const at = useActivityText();
  const fetchImpact = async () => {
    const reply = await transport.projectActivity({ project_id: projectId, input: { kind: "impact", session_id: session.id, secondary: true } });
    if (reply.kind !== "impact") throw badReply();
    return reply;
  };
  const accept = (reply: ActivityImpactDto) => reply.project_id === projectId && reply.session_id === session.id;
  const [read, retry] = useFencedRead(projectId + ":" + session.id, fetchImpact, accept);
  const gone = !session.worktree_available;

  if (read.phase === "loading") return <Loading slow={read.slow} text="Reading this session's impact from the stored map…" />;
  if (read.phase === "error") return <ErrorLine error={read.error} onRetry={retry} />;
  const impact = read.value;
  if (impact.state === "unavailable") {
    return (
      <div className="activity-empty" data-impact-state="unavailable" data-worktree-gone={gone ? "" : undefined}>
        <p>
          {gone
            ? at("This session's worktree is missing or no longer registered, so its impact cannot be read here.")
            : t("This project has no trustworthy Impact Map for this checkout, so no impact is shown.")}
        </p>
        {impact.reason ? (
          <p className="muted">
            {t("Reason reported:")} <code translate="no">{impact.reason}</code>
          </p>
        ) : null}
        {gone ? null : (
          <button type="button" className="tool-save" onClick={onOpenImpact}>
            {t("Open Impact Map")}
          </button>
        )}
      </div>
    );
  }
  return (
    <div className="session-impact" data-impact-state={impact.state}>
      <div className="lm-head">
        <h4>{at("What this session changes and what it affects")}</h4>
        <span className="lm-map">
          <Seal tone={impact.state === "ready" ? "ok" : "warn"}>{t(IMPACT_STATE[impact.state])}</Seal>
          {impact.checkout ? (
            <span className="muted">
              {t("Checkout")} <code translate="no">{impact.checkout.slice(0, 12)}</code>
            </span>
          ) : null}
        </span>
      </div>
      {impact.state === "stale" ? (
        <p className="notice lm-stale-note">
          {t("The map was made for another state of this checkout. Refresh it on the Impact Map page before relying on these relations.")}{" "}
          {gone ? null : (
            <button type="button" className="more" onClick={onOpenImpact}>
              {t("Open Impact Map")}
            </button>
          )}
        </p>
      ) : null}
      {impact.changed.length === 0 ? (
        <p className="muted">{t("No changed or scoped files are recorded for this session.")}</p>
      ) : (
        <ImpactDiagram session={session} sessions={sessions} impact={impact} second={impact.second} />
      )}
      {impact.truncated ? <p className="muted">{t("Only part of the relations is shown: the answer was cut at its limit.")}</p> : null}
    </div>
  );
}

function sessionLabel(session: SessionRow): string {
  return session.task || session.id;
}

/** The session in one line under its tab: status, owner, task, expiry, and an overlap the agents recorded. */
function SessionLine({ session, sessions, onPick }: { session: SessionRow; sessions: readonly SessionRow[]; onPick: (id: string) => void }) {
  const { locale, t } = useI18n();
  const at = useActivityText();
  const overlap = session.overlaps.map((id) => sessions.find((candidate) => candidate.id === id)).find((found) => found !== undefined) ?? null;
  return (
    <p className="session-line" data-session-line={session.id}>
      <Seal tone={session.state === "active" ? "run" : "warn"}>{t(SESSION_STATE[session.state])}</Seal>
      <AgentName agent={session.agent} />
      <span className="muted">·</span>
      <span translate="no">{sessionLabel(session)}</span>
      <span className="muted">
        · {session.state === "expired" ? at("Expired {time}", { time: clock(session.expires_at, locale) }) : at("Expires {time}", { time: clock(session.expires_at, locale) })}
      </span>
      {session.worktree_available ? null : (
        <span data-worktree-missing>
          <Seal tone="warn">{at("Worktree missing")}</Seal>
        </span>
      )}
      {overlap ? (
        <button type="button" className="more" data-overlap-indicator={overlap.id} onClick={() => onPick(overlap.id)}>
          <Icon name="alert" size={14} />
          {rich(t("Overlap recorded with {name}"), { name: <span translate="no">{sessionLabel(overlap)}</span> })}
        </button>
      ) : null}
    </p>
  );
}
function SessionFacts({ session, sessions, onPick }: { session: SessionRow; sessions: readonly SessionRow[]; onPick: (id: string) => void }) {
  const { locale, t } = useI18n();
  return (
    <dl className="activity-facts">
      <dt>{t("Agent")}</dt>
      <dd>
        <AgentName agent={session.agent} />
      </dd>
      <dt>{t("Status")}</dt>
      <dd>
        <span className="status-stamp" data-stamp={session.state === "active" ? "passed" : "unavailable"}>
          <span aria-hidden="true">{SESSION_SIGN[session.state]} </span>
          {t(SESSION_STATE[session.state])}
        </span>
      </dd>
      <dt>{t("Started")}</dt>
      <dd>{formatTime(session.created_at, locale)}</dd>
      <dt>{session.state === "expired" ? t("Expired at") : t("Expires")}</dt>
      <dd>{formatTime(session.expires_at, locale)}</dd>
      <dt>{t("Scope")}</dt>
      <dd>
        {session.scope.length === 0 ? (
          t("No scope recorded.")
        ) : (
          <ul className="inline-list">
            {session.scope.map((path) => (
              <li key={path}>
                <FileName path={path} />
              </li>
            ))}
          </ul>
        )}
      </dd>
      <dt>{t("Overlap decisions")}</dt>
      <dd data-overlaps={session.overlaps.length}>
        {session.overlaps.length === 0 ? (
          t("No overlap recorded.")
        ) : (
          <ul className="inline-list">
            {session.overlaps.map((other) => {
              const found = sessions.find((candidate) => candidate.id === other);
              return (
                <li key={other}>
                  {found ? (
                    <button type="button" className="link-button" onClick={() => onPick(found.id)}>
                      <span translate="no">{sessionLabel(found)}</span>
                    </button>
                  ) : (
                    <code translate="no">{other}</code>
                  )}
                </li>
              );
            })}
          </ul>
        )}
      </dd>
      <dt>{t("Where")}</dt>
      <dd>
        {session.worktree_available ? null : <WorktreeNote />}
        <details className="quiet-details">
          <summary>{t("Worktree and branch")}</summary>
          <p>
            <code translate="no">{session.worktree}</code>
            {session.branch ? (
              <>
                {" · "}
                <code translate="no">{session.branch}</code>
              </>
            ) : null}
          </p>
          <p className="muted">
            {t("Lease ID")} <code translate="no">{session.id}</code>
          </p>
        </details>
      </dd>
    </dl>
  );
}

/** Arrow keys, Home and End move between tabs, as in any tab list. */
function useTabKeys(ids: readonly string[], current: string | null, choose: (id: string) => void, prefix: string) {
  return (event: KeyboardEvent<HTMLDivElement>) => {
    if (current === null || ids.length === 0) return;
    const index = ids.indexOf(current);
    let next: number | null = null;
    if (event.key === "ArrowRight" || event.key === "ArrowDown") next = (index + 1) % ids.length;
    else if (event.key === "ArrowLeft" || event.key === "ArrowUp") next = (index - 1 + ids.length) % ids.length;
    else if (event.key === "Home") next = 0;
    else if (event.key === "End") next = ids.length - 1;
    if (next === null) return;
    event.preventDefault();
    const id = ids[next]!;
    choose(id);
    document.getElementById(prefix + "-tab-" + String(next))?.focus();
  };
}

function ActivityHead({ feature, title, lede, onCheck, busy }: { feature?: "lease" | "gates"; title: string; lede: string; onCheck: () => void; busy: boolean }) {
  const t = useT();
  return (
    <PageHead
      feature={feature}
      title={title}
      lede={lede}
      actions={
        <button type="button" className="btn" aria-disabled={busy} onClick={() => (busy ? undefined : onCheck())}>
          <Icon name="refresh" size={16} />
          {t("Check Again")}
        </button>
      }
    />
  );
}

function WorktreeNote() {
  const at = useActivityText();
  return (
    <p className="lm-gone" data-worktree-note>
      {at("This worktree is no longer on disk or no longer registered. The lease keeps its state until it is released.")}
    </p>
  );
}

/**
 * Working: who is doing what in this project. One tab per lease, with its owner, scope and expiry, the overlap
 * decisions agents recorded, and the bounded first and second impact of the session's files as the design's diagram.
 */
export function WorkingView({ transport, projectId, activityReader, onOpenImpact, onOpenGates }: {
  transport: Transport;
  projectId: string;
  activityReader: ActivityReader;
  onOpenImpact: () => void;
  onOpenGates: (sessionId: string) => void;
}) {
  const t = useT();
  const at = useActivityText();
  const prefix = useId();
  const [read, again] = useActivitySnapshot(activityReader);
  const [chosen, setChosen] = useState<{ projectId: string; id: string } | null>(null);
  const sessions = read.phase === "ready" ? read.value.sessions : [];
  const ids = sessions.map((session) => session.id);
  // A choice made under another project, or of a lease no longer listed, falls back to the first active lease.
  const fallback = sessions.find((session) => session.state === "active")?.id ?? ids[0] ?? null;
  const current = chosen && chosen.projectId === projectId && ids.includes(chosen.id) ? chosen.id : fallback;
  const choose = (id: string) => setChosen({ projectId, id });
  const onKeys = useTabKeys(ids, current, choose, prefix);
  const session = sessions.find((candidate) => candidate.id === current) ?? null;
  const expiredLead = sessions.find((item) => item.state === "expired") ?? null;
  const gateCount = (id: string) => (read.phase === "ready" ? read.value.gates.filter((gate) => gate.session_id === id).length : 0);

  let body: ReactNode;
  if (read.phase === "loading") body = <Loading slow={read.slow} text="Reading this project's leases…" />;
  else if (read.phase === "error") body = <ErrorLine error={read.error} onRetry={again} />;
  else if (read.value.state === "unavailable") {
    body = <Unavailable reason={read.value.reason} onRetry={again} text="OAH has no lease records it can read for this project, so nothing is shown. This is not the same as no work." />;
  } else if (sessions.length === 0) {
    body = (
      <div className="activity-empty" data-activity-state="empty">
        <p>{t("No lease is recorded in this project right now.")}</p>
      </div>
    );
  } else {
    body = (
      <>
        <div className="gt-view">
          <span className="gt-view-label" id={prefix + "-label"}>
            {at("Session")}
          </span>
          <div className="activity-tabs lm-tabs" role="tablist" aria-labelledby={prefix + "-label"} onKeyDown={onKeys}>
            {sessions.map((item, index) => (
              <button
                key={item.id}
                id={prefix + "-tab-" + String(index)}
                type="button"
                role="tab"
                aria-selected={item.id === current}
                aria-controls={prefix + "-panel"}
                tabIndex={item.id === current ? 0 : -1}
                data-session={item.id}
                data-state={item.state}
                onClick={() => choose(item.id)}
              >
                <AgentMark agent={item.agent} size={18} />
                <span className="tab-label">
                  <span translate="no">{agentLabel(item.agent)}</span>
                  <span aria-hidden="true"> · </span>
                  <span translate="no">{sessionLabel(item)}</span>
                </span>
                {item.state === "expired" ? <span className="tab-state">({at("Expired")})</span> : <span className="visually-hidden">{at("Active")}</span>}
              </button>
            ))}
          </div>
        </div>
        {session ? (
          <section
            id={prefix + "-panel"}
            role="tabpanel"
            aria-labelledby={prefix + "-tab-" + String(ids.indexOf(session.id))}
            className="activity-panel lm-panel"
            data-session={session.id}
          >
            <h3 className="visually-hidden" translate="no">{sessionLabel(session)}</h3>
            <SessionLine session={session} sessions={sessions} onPick={choose} />
            <div className="activity-links session-links">
              <details className="quiet-details session-details">
                <summary>{t("Session details")}</summary>
                <SessionFacts session={session} sessions={sessions} onPick={choose} />
              </details>
              <button type="button" className="more" onClick={() => onOpenGates(session.id)}>
                {t("Evidence for this session ({count})", { count: gateCount(session.id) })}
                <Icon name="right" size={14} />
              </button>
            </div>
            <SessionImpact key={projectId + ":" + session.id} transport={transport} projectId={projectId} session={session} sessions={sessions} onOpenImpact={onOpenImpact} />
          </section>
        ) : null}
        {read.value.truncated ? <p className="muted">{t("Only part of the activity is shown: the answer was cut at its limit.")}</p> : null}
      </>
    );
  }
  return (
    <section className="activity working" aria-labelledby={prefix + "-title"}>
      <div id={prefix + "-title"} className="visually-hidden">
        {t("Working")}
      </div>
      <ActivityHead feature="lease" title={t("Who is working on what")} onCheck={again} busy={read.phase === "loading"}
        lede={t("When an agent starts work it leaves a lease on the scope it changes. See who holds what, and what that scope connects to on the Impact Map.")} />
      <ActivityRefreshing read={read} />
      {expiredLead ? (
        <LeadCard icon="clock" tone="warn" label={t("Next step")} data={{ "data-lead": "expired" }}
          title={rich(t("The lease of {task} has expired"), { task: <span translate="no">{expiredLead.task}</span> })}
          text={t("Its time ran out without a renewal or a finish. The record stays until a person or an agent releases it; OAH does not release it by itself.")}>
          <button type="button" className="btn" onClick={() => choose(expiredLead.id)}>
            {t("Show This Session")}
          </button>
        </LeadCard>
      ) : null}
      {body}
    </section>
  );
}

const GATE_LABEL: Record<GateState, ActivityMessage> = {
  // A pass is what the ledger recorded, not a check run now; the page's lede says so once.
  passed: "Passed",
  failed: "Failed",
  running: "Running",
  pending: "Not run",
  landing: "At landing",
  unavailable: "Unreadable",
  stale: "Stale evidence",
  "missing-evidence": "No evidence",
  abandoned: "Abandoned",
  invalid: "Invalid entry",
};
/** The design's seal colour per state: a recorded skip is neutral, never the colour of a pass. */
const GATE_TONE: Record<GateState, SealTone> = {
  passed: "ok", failed: "fail", running: "run", pending: "idle", landing: "later", unavailable: "idle",
  stale: "warn", "missing-evidence": "warn", abandoned: "idle", invalid: "fail",
};
const GATE_ICON: Record<GateState, IconName> = {
  passed: "check", failed: "x", running: "dots", pending: "ring", landing: "clock", unavailable: "minus",
  stale: "alert", "missing-evidence": "alert", abandoned: "minus", invalid: "alert",
};
const LEGEND_ORDER: readonly GateState[] = ["passed", "failed", "invalid", "stale", "missing-evidence", "running", "pending", "landing", "abandoned", "unavailable"];
/** States that need someone to act, beside a failure. */
const NEEDS_ATTENTION: readonly GateState[] = ["stale", "missing-evidence", "invalid"];
const FAILURES: readonly GateState[] = ["failed", ...NEEDS_ATTENTION];
/** What a row says under its title when the ledger's evidence does not say it. */
const GATE_LINE: Record<GateState, ActivityMessage> = {
  passed: "The ledger records no evidence text.",
  failed: "The check failed. No output is recorded.",
  running: "A check is running now. No output is recorded yet.",
  pending: "Nothing has run this check yet.",
  landing: "Deferred to landing: it runs once just before merge.",
  unavailable: "This gate cannot be read.",
  stale: "The evidence is older than the current work.",
  "missing-evidence": "Checked without evidence, so it does not count as passed.",
  abandoned: "Skipped on purpose. Not a pass.",
  invalid: "This ledger entry cannot be parsed.",
};
/** The one action on each row, as in the design; every one opens what the ledger records, none runs anything. */
const GATE_ACTION: Record<GateState, ActivityMessage> = {
  passed: "Evidence", failed: "Evidence", stale: "Evidence", running: "Status", pending: "How to Run", landing: "Why",
  abandoned: "Reason", "missing-evidence": "Ledger", invalid: "Ledger", unavailable: "Ledger",
};
/** States whose details say how to run the check with the approved CLI. */
const RUNNABLE: readonly GateState[] = ["pending", "failed", "stale", "missing-evidence"];

function GateStamp({ state, count }: { state: GateState; count?: number }) {
  const at = useActivityText();
  return (
    <span className={"seal seal-" + GATE_TONE[state]} data-stamp={state}>
      <Icon name={GATE_ICON[state]} size={13} />
      {at(GATE_LABEL[state])}
      {count === undefined ? null : <span className="num"> {count}</span>}
    </span>
  );
}

const firstLine = (text: string) => text.split(/\r?\n/).find((line) => line.trim() !== "")?.trim() ?? "";

/** The ledger's folder name, which is its task, else its own file name. */
function ledgerName(ledger: string): { name: string; file: string } {
  const parts = ledger.split(/[\\/]/).filter(Boolean);
  const file = parts.at(-1) ?? ledger;
  return { name: parts.length > 1 ? parts.at(-2)! : file, file };
}

/** The task of a ledger the CLI wrote, `.oah/tasks/<task>/GATES.md`; any other place has no task OAH can name. */
function taskOf(ledger: string): string | null {
  return /(?:^|[\\/])\.oah[\\/]tasks[\\/]([^\\/]+)[\\/]GATES\.md$/.exec(ledger)?.[1] ?? null;
}

function GateSession({ gate, sessions }: { gate: GateRow; sessions: readonly SessionRow[] }) {
  const { locale } = useI18n();
  const at = useActivityText();
  const session = gate.session_id ? sessions.find((candidate) => candidate.id === gate.session_id) : undefined;
  if (session) {
    return (
      <span className="gt-ses" data-gate-session={session.id}>
        <AgentMark agent={session.agent} size={18} />
        <span>
          <b translate="no">{agentLabel(session.agent)}</b> · <span translate="no">{sessionLabel(session)}</span>
          <small>
            {session.state === "active" ? at("since {time}", { time: clock(session.created_at, locale) }) : at("expired {time}", { time: clock(session.expires_at, locale) })}
            {" · "}
            {at(session.state === "active" ? "Active" : "Expired")}
            {session.worktree_available ? null : " · " + at("Worktree missing")}
          </small>
        </span>
      </span>
    );
  }
  if (gate.session_id) {
    return (
      <span className="gt-ses gt-none" data-gate-session={gate.session_id}>
        <span className="gt-dash" aria-hidden="true" />
        <span>
          <b>{at("Session not listed")}</b>
          <small>
            <code translate="no">{gate.session_id}</code>
          </small>
        </span>
      </span>
    );
  }
  const landing = gate.state === "landing";
  return (
    <span className="gt-ses gt-none">
      <span className="gt-dash" aria-hidden="true" />
      <span>
        <b>{at(landing ? "Before merge" : "No session recorded")}</b>
        <small>{at(landing ? "Runs at landing, not in a session." : gate.state === "pending" ? "Run it with the approved CLI." : "The ledger names no session.")}</small>
      </span>
    </span>
  );
}

function LedgerCell({ gate }: { gate: GateRow }) {
  const { name, file } = ledgerName(gate.ledger);
  return (
    <span className="gt-ses gt-led" title={gate.ledger} translate="no">
      <Icon name="clipboard" size={18} />
      <span>
        <b translate="no">{name}</b>
        <small translate="no">{name === file ? gate.ledger : file}</small>
      </span>
    </span>
  );
}

function RunHow({ gate, check }: { gate: GateRow; check: "check" | "status" }) {
  const at = useActivityText();
  const task = taskOf(gate.ledger);
  const command = check === "check" ? "oah gates check " + (task ?? "<task>") + " --approve" : "oah gates status " + (task ?? "<task>");
  return (
    <>
      <pre translate="no" data-gate-command>{command}</pre>
      {task ? null : <p className="muted">{rich(at("Use the task folder that holds this ledger as {task}."), { task: <code translate="no">{"<task>"}</code> })}</p>}
    </>
  );
}

/** What the ledger records for one gate, opened from its row. Nothing here runs a command. */
function GateDetails({ gate, sessions, id }: { gate: GateRow; sessions: readonly SessionRow[]; id: string }) {
  const t = useT();
  const at = useActivityText();
  const session = gate.session_id ? sessions.find((candidate) => candidate.id === gate.session_id) : undefined;
  const skipped = gate.state === "abandoned";
  return (
    <div className="gt-detail" id={id} data-gate-detail={gate.id}>
      <dl className="gt-facts">
        <dt>{at("Ledger")}</dt>
        <dd>
          <code translate="no">{gate.ledger}</code>
        </dd>
        <dt>{at("Gate")}</dt>
        <dd>
          <code translate="no">{gate.id}</code>
        </dd>
        {gate.session_id ? (
          <>
            <dt>{at("Session")}</dt>
            <dd className="gt-facts-ses">
              {session ? <AgentName agent={session.agent} /> : null}
              {session ? <span translate="no">{sessionLabel(session)}</span> : null}
              <code translate="no">{gate.session_id}</code>
            </dd>
          </>
        ) : null}
      </dl>
      {gate.state === "running" ? <p>{at("The ledger records that a check is running now. No output is recorded yet; the result appears here once the ledger records it.")}</p> : null}
      {gate.state === "landing" ? <p>{at("Deferred to landing. It runs once on the final commit before merge, and its evidence is filled in then.")}</p> : null}
      {gate.state === "invalid" ? (
        <p>{rich(at("OAH cannot parse this entry, so it cannot tell what it records. Fix the line in the ledger; {command} shows it."), { command: <code translate="no">oah gates status</code> })}</p>
      ) : null}
      <h5>{skipped ? at("Recorded reason") : gate.state === "running" ? at("Last recorded") : at("Recorded evidence")}</h5>
      {gate.evidence ? (
        <pre translate="no">{gate.evidence}</pre>
      ) : (
        <p className="muted">{skipped ? at("The ledger records no reason for this skip.") : t("The ledger records no evidence for this gate.")}</p>
      )}
      {RUNNABLE.includes(gate.state) || gate.state === "invalid" ? (
        <>
          <h5>{at("To run it")}</h5>
          <p className="muted">{at("OAH does not run project commands from this screen. Read the CHECK line in the ledger, then run this in the project's terminal; the CLI asks for your approval before it runs anything.")}</p>
          <RunHow gate={gate} check={gate.state === "invalid" ? "status" : "check"} />
        </>
      ) : null}
    </div>
  );
}

function GateItem({ gate, sessions, column, open, onToggle }: {
  gate: GateRow;
  sessions: readonly SessionRow[];
  column: "session" | "ledger";
  open: boolean;
  onToggle: () => void;
}) {
  const at = useActivityText();
  const detailId = useId();
  const attention = NEEDS_ATTENTION.includes(gate.state);
  const evidence = gate.evidence ? firstLine(gate.evidence) : "";
  const line = gate.state === "abandoned" && evidence
    ? at("Skipped: {reason}", { reason: evidence })
    : evidence && !attention && gate.state !== "running"
      ? evidence
      : at(GATE_LINE[gate.state]);
  const action = GATE_ACTION[gate.state];
  return (
    <li className="gt-row" data-gate={gate.id} data-state={gate.state} data-live={gate.state === "running" ? "" : undefined} data-open={open ? "" : undefined}>
      <div className="gt-main">
        <span className="gid" translate="no">
          {gate.id}
        </span>
        <div>
          <strong translate="no">{gate.title || gate.id}</strong>
          <p data-gate-why={attention ? gate.state : undefined} translate={evidence && line.endsWith(evidence) ? "no" : undefined}>
            {line}
          </p>
        </div>
      </div>
      <div className="gt-who">{column === "session" ? <GateSession gate={gate} sessions={sessions} /> : <LedgerCell gate={gate} />}</div>
      <div className="gt-side">
        <GateStamp state={gate.state} />
        <button type="button" className={gate.state === "pending" ? "btn gt-act gt-run" : "more gt-act"} aria-expanded={open} aria-controls={detailId} onClick={onToggle} data-gate-action={gate.state}>
          {open ? at("Hide") : at(action)}
          {gate.state === "pending" ? null : <Icon name="right" size={14} className="gt-chev" />}
        </button>
      </div>
      {open ? <GateDetails gate={gate} sessions={sessions} id={detailId} /> : null}
    </li>
  );
}

function gateKey(gate: GateRow): string {
  return gate.ledger + "#" + gate.id + "@" + (gate.session_id ?? "");
}

function attentionOf(counts: Record<GateState, number>): number {
  return NEEDS_ATTENTION.reduce((sum, state) => sum + counts[state], 0);
}

export function summary(gates: readonly GateRow[]): Record<GateState, number> {
  const counts: Record<GateState, number> = {
    passed: 0, failed: 0, pending: 0, landing: 0, running: 0, unavailable: 0, stale: 0, "missing-evidence": 0, abandoned: 0, invalid: 0,
  };
  for (const gate of gates) counts[gate.state] += 1;
  return counts;
}

function byLedger(gates: readonly GateRow[]): [string, GateRow[]][] {
  const groups = new Map<string, GateRow[]>();
  for (const gate of gates) groups.set(gate.ledger, [...(groups.get(gate.ledger) ?? []), gate]);
  return Array.from(groups);
}

/** "6 gates · 3 passed · 3 left", with abandoned gates said apart: they are neither passed nor left. */
function useGroupMeta() {
  const at = useActivityText();
  return (gates: readonly GateRow[]) => {
    const counts = summary(gates);
    const text = at("{count} gates · {passed} passed · {left} left", { count: gates.length, passed: counts.passed, left: gates.length - counts.passed - counts.abandoned });
    return counts.abandoned > 0 ? text + " · " + at("{count} abandoned", { count: counts.abandoned }) : text;
  };
}

type GateView = "gate" | "session" | "failed";
const VIEWS: readonly GateView[] = ["gate", "session", "failed"];
const VIEW_LABEL: Record<GateView, ActivityMessage> = { gate: "By gate", session: "By session", failed: "Failures" };

/**
 * Verification: has the work been verified, and what is left. Every evidence gate of the project as one row each,
 * gathered by ledger, by the session the ledger names, or only the failures. A gate's session is shown only when the
 * ledger records one, and every row's evidence and ledger open on demand.
 */
export function VerificationView({ activityReader, projectId, focusSession }: { activityReader: ActivityReader; projectId: string; focusSession?: string | null }) {
  const { locale, t } = useI18n();
  const at = useActivityText();
  const ids = useId();
  const meta = useGroupMeta();
  const [read, again] = useActivitySnapshot(activityReader);
  const [mode, setMode] = useState<GateView>(focusSession ? "session" : "gate");
  const [open, setOpen] = useState<{ projectId: string; keys: readonly string[] }>({ projectId, keys: [] });
  useEffect(() => {
    if (focusSession) setMode("session");
  }, [focusSession]);
  const openKeys = open.projectId === projectId ? open.keys : [];
  const toggle = (key: string) =>
    setOpen((now) => {
      const keys = now.projectId === projectId ? now.keys : [];
      return { projectId, keys: keys.includes(key) ? keys.filter((item) => item !== key) : [...keys, key] };
    });
  const onKeys = useTabKeys(VIEWS, mode, (view) => setMode(view as GateView), ids + "-view");
  const row = (gate: GateRow, column: "session" | "ledger") => (
    <GateItem key={gateKey(gate)} gate={gate} sessions={sessions} column={column} open={openKeys.includes(gateKey(gate))} onToggle={() => toggle(gateKey(gate))} />
  );
  const ledgerGroups = (gates: readonly GateRow[]) =>
    byLedger(gates).map(([ledger, list]) => {
      const { name, file } = ledgerName(ledger);
      return (
        <div key={ledger} className="gt-group" data-ledger={ledger}>
          <div className="gt-head">
            <h3 translate="no" title={ledger}>
              {name}
            </h3>
            <code translate="no">{name === file ? ledger : file}</code>
            <span className="gt-meta">{meta(list)}</span>
          </div>
          <ul className="gt-list">{list.map((gate) => row(gate, "session"))}</ul>
        </div>
      );
    });

  let sessions: readonly SessionRow[] = [];
  let body: ReactNode;
  if (read.phase === "loading") body = <Loading slow={read.slow} text="Reading this project's evidence gates…" />;
  else if (read.phase === "error") body = <ErrorLine error={read.error} onRetry={again} />;
  else if (read.value.state === "unavailable") {
    body = <Unavailable reason={read.value.reason} onRetry={again} text="OAH has no gate ledger it can read for this project, so nothing is shown. This is not the same as no gates." />;
  } else if (read.value.gates.length === 0) {
    body = (
      <div className="activity-empty" data-activity-state="empty">
        <p>{t("No evidence gate is recorded in this project yet.")}</p>
      </div>
    );
  } else {
    const gates = read.value.gates;
    sessions = read.value.sessions;
    const counts = summary(gates);
    const ledgers = new Set(gates.map((gate) => gate.ledger)).size;
    const notes = [
      attentionOf(counts) > 0 ? at("{count} need attention: old, missing or unparsable evidence.", { count: attentionOf(counts) }) : "",
      counts.abandoned > 0 ? at("{count} abandoned, not counted as passed.", { count: counts.abandoned }) : "",
      attentionOf(counts) === 0 && counts.running > 0 ? at("{count} running now.", { count: counts.running }) : "",
    ].filter(Boolean);
    const failures = gates.filter((gate) => FAILURES.includes(gate.state));
    let panel: ReactNode;
    if (mode === "gate") panel = <div data-grouping="gate">{ledgerGroups(gates)}</div>;
    else if (mode === "failed") {
      panel = (
        <div data-grouping="failed">
          {failures.length === 0 ? (
            <p className="gt-empty" data-activity-state="no-failures">{at("No gate failed or needs attention.")}</p>
          ) : (
            <>
              <div className="gt-box" data-failures={failures.length}>
                <strong>{at("{count} gates failed or need attention", { count: failures.length })}</strong>
                <p>{at("A failed gate stays in the ledger. Fix the cause, then run the check again with the approved CLI.")}</p>
              </div>
              {ledgerGroups(failures)}
            </>
          )}
        </div>
      );
    } else {
      // Sessions in lease order, the one asked for first; then gates naming a session no longer listed; then the rest.
      const listed = [...sessions].sort((a, b) => (a.id === focusSession ? -1 : b.id === focusSession ? 1 : 0));
      const known = new Set(sessions.map((session) => session.id));
      const strays = Array.from(new Set(gates.map((gate) => gate.session_id).filter((id): id is string => id !== null && !known.has(id))));
      const loose = gates.filter((gate) => gate.session_id === null);
      panel = (
        <div data-grouping="session">
          {listed.map((session) => {
            const list = gates.filter((gate) => gate.session_id === session.id);
            return (
              <div key={session.id} className="gt-group" data-session-group={session.id}>
                <div className="gt-head">
                  <h3 className="who">
                    <AgentMark agent={session.agent} size={22} />
                    <span translate="no">{at("{agent} session", { agent: agentLabel(session.agent) })}</span>
                  </h3>
                  <span className="chip" translate="no">{sessionLabel(session)}</span>
                  <span className="gt-sub">
                    {session.state === "active" ? at("since {time}", { time: clock(session.created_at, locale) }) : at("expired {time}", { time: clock(session.expires_at, locale) })}
                    {" · "}
                    {at(session.state === "active" ? "Active" : "Expired")}
                    {session.worktree_available ? null : " · " + at("Worktree missing")}
                  </span>
                  {list.length > 0 ? <span className="gt-meta">{meta(list)}</span> : null}
                </div>
                {list.length > 0 ? <ul className="gt-list">{list.map((gate) => row(gate, "ledger"))}</ul> : <p className="gt-empty">{at("No gate is recorded for this session.")}</p>}
              </div>
            );
          })}
          {strays.map((id) => {
            const list = gates.filter((gate) => gate.session_id === id);
            return (
              <div key={id} className="gt-group" data-session-group={id}>
                <div className="gt-head">
                  <h3>{at("Session not listed")}</h3>
                  <code translate="no">{id}</code>
                  <span className="gt-meta">{meta(list)}</span>
                </div>
                <ul className="gt-list">{list.map((gate) => row(gate, "ledger"))}</ul>
              </div>
            );
          })}
          {loose.length > 0 ? (
            <div className="gt-group" data-session-group="">
              <div className="gt-head">
                <h3>{at("Gates with no recorded session")}</h3>
                <span className="gt-meta">{meta(loose)}</span>
              </div>
              <ul className="gt-list">{loose.map((gate) => row(gate, "ledger"))}</ul>
            </div>
          ) : null}
        </div>
      );
    }
    body = (
      <>
        <div className="gt-sect">
          <h3>{at("{ledgers} ledgers · {sessions} sessions", { ledgers, sessions: sessions.length })}</h3>
          <p>{at("The same gates, by gate or by session.")}</p>
        </div>
        <div className="gt-view">
          <span className="gt-view-label" id={ids + "-view-label"}>
            {at("View")}
          </span>
          <div className="segmented gt-tabs" role="tablist" aria-labelledby={ids + "-view-label"} onKeyDown={onKeys}>
            {VIEWS.map((view, index) => (
              <button
                key={view}
                id={ids + "-view-tab-" + String(index)}
                type="button"
                role="tab"
                aria-selected={mode === view}
                aria-controls={ids + "-view-panel"}
                tabIndex={mode === view ? 0 : -1}
                data-group-by={view}
                onClick={() => setMode(view)}
              >
                {at(VIEW_LABEL[view])}
                {view === "failed" && failures.length > 0 ? <span className="gt-tab-count num">{failures.length}</span> : null}
              </button>
            ))}
          </div>
        </div>
        <div className="gate-sum">
          <span className="big num" data-gate-total>
            {counts.passed} / {gates.length}
          </span>
          <ul className="gate-summary" aria-label={t("Gate summary")}>
            {LEGEND_ORDER.filter((state) => counts[state] > 0).map((state) => (
              <li key={state} data-state={state}>
                <GateStamp state={state} count={counts[state]} />
              </li>
            ))}
          </ul>
          {notes.length > 0 ? <span className="gt-note">{notes.join(" ")}</span> : null}
        </div>
        <div className="gate-bar" aria-hidden="true">
          {LEGEND_ORDER.map((state) => (counts[state] > 0 ? <span key={state} data-state={state} style={{ width: String((counts[state] * 100) / gates.length) + "%" }} /> : null))}
        </div>
        <div id={ids + "-view-panel"} role="tabpanel" aria-labelledby={ids + "-view-tab-" + String(VIEWS.indexOf(mode))} className="gt-panel">
          {panel}
        </div>
        {read.value.truncated ? <p className="muted">{t("Only part of the activity is shown: the answer was cut at its limit.")}</p> : null}
      </>
    );
  }
  return (
    <section className="activity verification" aria-labelledby={ids + "-title"}>
      <ActivityHead feature="gates" title={t("Has the work been verified?")} onCheck={again} busy={read.phase === "loading"}
        lede={t("The evidence gates of this project, gathered by ledger, with the agent session that runs each one when the ledger records it. A ticked box without evidence does not count as passed.")} />
      <ActivityRefreshing read={read} />
      <span id={ids + "-title"} className="visually-hidden">{t("Verification")}</span>
      {body}
    </section>
  );
}

const OVERALL_TEXT: Record<Overall, MessageId> = {
  none: "Not prepared yet",
  checking: "Checking preparation…",
  running: "Preparing…",
  attention: "Needs attention",
  ready: "Prepared",
  "ready-no-map": "Wiki ready",
  stopped: "Stopped",
};

type StepTone = "done" | "attention" | "waiting" | "unavailable";
const TONE_SIGN: Record<StepTone, string> = { done: "✓", attention: "!", waiting: "○", unavailable: "–" };

function ProgressStep({ tone, title, detail, action }: { tone: StepTone; title: string; detail: ReactNode; action: ReactNode }) {
  return (
    <li className="auto-step" data-tone={tone}>
      <span className="prep-sign" aria-hidden="true">{TONE_SIGN[tone]}</span>
      <div className="prep-step-body">
        <p className="prep-step-title">
          <strong>{title}</strong>
        </p>
        <div className="prep-step-detail">{detail}</div>
      </div>
      {action}
    </li>
  );
}

function rulesText(rules: Read<RulesStateDto>, t: Translate): { tone: StepTone; text: string } {
  if (rules.phase === "loading") return { tone: "waiting", text: t("Checking the managed rules…") };
  if (rules.phase === "error") return { tone: "unavailable", text: t("The managed rules could not be checked.") };
  const value = rules.value;
  if (value.error) return { tone: "attention", text: t("The managed rules could not be checked.") };
  if (value.synced) return { tone: "done", text: t("The rules files carry the managed workflow block.") };
  // The lifecycle steps are previewed and written by the existing Rules Sync on Team Workflow.
  return {
    tone: "attention",
    text: value.drift.length === 1
      ? t("1 rules file differs from the managed block. Preview it before applying.")
      : t("{count} rules files differ from the managed block. Preview them before applying.", { count: value.drift.length }),
  };
}

export type AutoTarget = "project-tools" | "team-workflow" | "working" | "verification";

/**
 * Auto Progress: whether OAH's managed workflow is set up to follow the work, read from the real preparation, rules
 * state, leases and gates. It starts nothing; each step routes to the page that shows or changes it.
 */
export function AutoProgressView({ transport, projectId, setup, activityReader, onOpen }: {
  transport: Transport;
  projectId: string;
  setup: ProjectSetup;
  activityReader: ActivityReader;
  onOpen: (target: AutoTarget) => void;
}) {
  const t = useT();
  const at = useActivityText();
  const prep = usePreparation(setup, projectId);
  const overall = overallOf(prep);
  const [activity, again] = useActivitySnapshot(activityReader);
  // The rules check reads the open project; an answer that arrives after another project opened is dropped.
  const [rules, rulesAgain] = useFencedRead<RulesStateDto>(projectId, () => transport.rulesCheck(), () => true);
  const rule = rulesText(rules, t);
  const prepTone: StepTone = overall === "ready" || overall === "ready-no-map" ? "done" : overall === "attention" ? "attention" : "waiting";
  const snapshot = activity.phase === "ready" && activity.value.state === "ready" ? activity.value : null;
  const active = snapshot?.sessions.filter((session) => session.state === "active").length ?? 0;
  const expired = snapshot?.sessions.filter((session) => session.state === "expired").length ?? 0;
  const counts = snapshot ? summary(snapshot.gates) : null;
  const leaseText = activity.phase === "loading"
    ? t("Reading this project's leases…")
    : !snapshot
      ? t("No lease records can be read for this project.")
      : t("{active} active, {expired} expired.", { active, expired });
  const gateText = activity.phase === "loading"
    ? t("Reading this project's evidence gates…")
    : !snapshot || !counts
      ? t("No gate ledger can be read for this project.")
      : snapshot.gates.length === 0
        ? t("No evidence gate is recorded in this project yet.")
        : [
            t("{passed} passed, {failed} failed, {running} running, {pending} not run, {landing} at landing.", counts),
            attentionOf(counts) > 0 ? at("{count} need attention.", { count: attentionOf(counts) }) : "",
            counts.abandoned > 0 ? at("{count} abandoned, not counted as passed.", { count: counts.abandoned }) : "",
          ].filter(Boolean).join(" ");
  return (
    <section className="activity auto-progress" aria-label={t("Auto Progress")}>
      <ActivityHead title={t("Does OAH follow the work?")} onCheck={() => { again(); rulesAgain(); }} busy={activity.phase === "loading"}
        lede={t("With the managed rules applied, agents take a lease, record gates and keep the wiki and map current as they work. OAH never runs project code by itself.")} />
      <ActivityRefreshing read={activity} />
      {rules.phase === "ready" && !rules.value.synced ? (
        <LeadCard icon="spark" tone="warn" label={t("Next step")} data={{ "data-lead": "rules" }}
          title={t("This project follows only part of the work")}
          text={t("The wiki and the Impact Map are prepared when the project opens. Leases and gates follow only once the managed rules are in the rules files; preview the change before it is written.")}>
          <button type="button" className="btn" onClick={() => onOpen("team-workflow")}>
            {t("Preview or Apply Rules")}
          </button>
        </LeadCard>
      ) : null}
      <p className="notice" data-needs-source-cli>
        {rich(t("Automatic leases and gate runs need the source CLI ({command}) with its approved gate tooling on this computer. Without it, the rules are written but nothing follows the work."), {
          command: <code translate="no">oah</code>,
        })}
      </p>
      <ol className="auto-steps">
        <ProgressStep
          tone={prepTone}
          title={t("Wiki and Impact Map")}
          detail={t(OVERALL_TEXT[overall])}
          action={<button type="button" onClick={() => onOpen("project-tools")}>{t("Open Project Tools")}</button>}
        />
        <ProgressStep
          tone={rule.tone}
          title={t("Managed rules")}
          detail={rule.text}
          action={<button type="button" className={rule.tone === "attention" ? "tool-save" : undefined} onClick={() => onOpen("team-workflow")}>{t("Preview or Apply Rules")}</button>}
        />
        <ProgressStep
          tone={activity.phase === "loading" ? "waiting" : snapshot ? (active > 0 ? "done" : "waiting") : "unavailable"}
          title={t("Leases")}
          detail={leaseText}
          action={<button type="button" onClick={() => onOpen("working")}>{t("Open Working")}</button>}
        />
        <ProgressStep
          tone={!counts ? (activity.phase === "loading" ? "waiting" : "unavailable") : counts.failed + attentionOf(counts) > 0 ? "attention" : counts.pending + counts.landing + counts.running > 0 ? "waiting" : snapshot!.gates.length > 0 ? "done" : "waiting"}
          title={t("Evidence gates")}
          detail={gateText}
          action={<button type="button" onClick={() => onOpen("verification")}>{t("Open Verification")}</button>}
        />
      </ol>
      {activity.phase === "error" ? <ErrorLine error={activity.error} onRetry={again} /> : null}
      {snapshot === null && activity.phase === "ready" && activity.value.reason ? (
        <p className="muted">
          {t("Reason reported:")} <code translate="no">{activity.value.reason}</code>
        </p>
      ) : null}
    </section>
  );
}
