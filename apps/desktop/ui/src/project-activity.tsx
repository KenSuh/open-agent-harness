// 한국어: 프로젝트 활동 화면 — 작업 중(세션별 탭·바뀐 파일과 1차·2차 영향 그림)·검증(게이트별·세션별 증거)·자동 진행(준비·규칙·리스·게이트)을 실제 응답으로만 그린다. 요청은 프로젝트 ID 와 요청 번호에 묶이고 지난 프로젝트의 답은 버린다.
import { useCallback, useEffect, useId, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import type { ErrorDto, RulesStateDto } from "./contract";
import { AGENT_LABELS, isAgentId } from "./agentIdentity";
import { AgentMark, FeatureArt } from "./brand";
import { Icon } from "./icons";
import { LeadCard, PageHead, Seal } from "./page-head";
import { CoreText, rich, useI18n, useT, type Locale, type MessageId, type Translate } from "./i18n";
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

/** After this long a read still in progress says so, and stays cancellable by leaving the page. */
const SLOW_MS = 4000;
/** Nodes a column of the picture draws; the lists below it hold every file. */
const COLUMN = 5;

type Read<T> =
  | { readonly phase: "loading"; readonly slow: boolean }
  | { readonly phase: "ready"; readonly value: T }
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
function useFencedRead<T>(key: string | null, read: () => Promise<T>, accept: (value: T) => boolean): [Read<T>, () => void] {
  const [state, setState] = useState<{ key: string | null; read: Read<T> }>({ key, read: { phase: "loading", slow: false } });
  const ticket = useRef(0);
  const [attempt, setAttempt] = useState(0);
  const readRef = useRef(read);
  readRef.current = read;
  const acceptRef = useRef(accept);
  acceptRef.current = accept;

  useEffect(() => {
    if (key === null) return;
    const mine = ++ticket.current;
    setState({ key, read: { phase: "loading", slow: false } });
    const timer = window.setTimeout(() => {
      if (mine === ticket.current) setState((now) => (now.read.phase === "loading" ? { key, read: { phase: "loading", slow: true } } : now));
    }, SLOW_MS);
    readRef.current().then(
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
  return [state.key === key ? state.read : { phase: "loading", slow: false }, again];
}

/** The project's bounded activity, read when a page that shows it opens and again on Check Again. */
export function useActivitySnapshot(transport: Transport, projectId: string, revision = 0): [Read<ActivitySnapshotDto>, () => void] {
  return useFencedRead<ActivitySnapshotDto>(
    projectId + ":" + String(revision),
    async () => {
      const reply = await transport.projectActivity({ project_id: projectId, input: { kind: "snapshot" } });
      if (reply.kind !== "snapshot") throw badReply();
      return reply;
    },
    (reply) => reply.project_id === projectId,
  );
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

const BINDING_LABEL: Record<ImpactEdgeBinding, MessageId> = {
  pin: "Gate pin",
  exec: "Gate runs it",
  link: "Linked",
  mention: "Mentioned",
};
const confirmedBinding = (binding: ImpactEdgeBinding) => binding === "pin" || binding === "exec";

interface Column {
  readonly key: "changed" | "first" | "second";
  readonly files: readonly string[];
}

/**
 * The session's neighbourhood at a glance: changed files on the left, their first-order neighbours in the middle and,
 * when asked for, second-order ones on the right. Solid lines are gate bindings, dashed ones links and mentions.
 * Decorative: every file and relation is in the lists beside it.
 */
export function RelationGraph({ changed, first, second }: { changed: readonly string[]; first: readonly ImpactEdge[]; second: readonly ImpactEdge[] | null }) {
  const uniq = (list: readonly string[]) => Array.from(new Set(list));
  const columns: Column[] = [
    { key: "changed", files: uniq(changed) },
    { key: "first", files: uniq(first.map((edge) => edge.to)) },
    ...(second ? [{ key: "second" as const, files: uniq(second.map((edge) => edge.to)) }] : []),
  ];
  const width = columns.length === 3 ? 520 : 360;
  const rowHeight = 30;
  const height = 24 + rowHeight * Math.min(COLUMN, Math.max(1, ...columns.map((column) => column.files.length)));
  const at = new Map<string, { x: number; y: number }>();
  columns.forEach((column, index) => {
    const x = 40 + index * ((width - 80) / Math.max(1, columns.length - 1));
    column.files.slice(0, COLUMN).forEach((file, row) => {
      const key = column.key + ":" + file;
      at.set(key, { x, y: 20 + row * rowHeight });
    });
  });
  const lines = [
    ...first.map((edge) => ({ edge, from: at.get("changed:" + edge.from), to: at.get("first:" + edge.to) })),
    ...(second ?? []).map((edge) => ({ edge, from: at.get("first:" + edge.from), to: at.get("second:" + edge.to) })),
  ].filter((line) => line.from && line.to);
  return (
    <svg className="relation-graph" viewBox={`0 0 ${width} ${height}`} aria-hidden="true" focusable="false" data-columns={columns.length}>
      {lines.map(({ edge, from, to }, index) => (
        <line
          key={"l" + String(index)}
          className={confirmedBinding(edge.binding) ? "graph-edge graph-confirmed" : "graph-edge graph-uncertain"}
          x1={from!.x}
          y1={from!.y}
          x2={to!.x}
          y2={to!.y}
        />
      ))}
      {columns.map((column) => (
        <g key={column.key} data-column={column.key}>
          {column.files.slice(0, COLUMN).map((file) => {
            const point = at.get(column.key + ":" + file)!;
            return <circle key={file} className={"graph-node graph-" + column.key} cx={point.x} cy={point.y} r={column.key === "changed" ? 8 : 6} />;
          })}
          {column.files.length > COLUMN ? (
            <text className="graph-more" x={at.get(column.key + ":" + column.files[0]!)!.x} y={height - 4} textAnchor="middle">
              +{column.files.length - COLUMN}
            </text>
          ) : null}
        </g>
      ))}
    </svg>
  );
}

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

/**
 * One session's bounded impact, read only when its tab is visited. Second-order neighbours are read only on request;
 * an answer for another project or session is dropped.
 */
function SessionImpact({ transport, projectId, session, onOpenImpact }: {
  transport: Transport;
  projectId: string;
  session: SessionRow;
  onOpenImpact: () => void;
}) {
  const t = useT();
  const [wantSecond, setWantSecond] = useState(false);
  const fetchImpact = (secondary: boolean) => async () => {
    const reply = await transport.projectActivity({ project_id: projectId, input: { kind: "impact", session_id: session.id, secondary } });
    if (reply.kind !== "impact") throw badReply();
    return reply;
  };
  const accept = (reply: ActivityImpactDto) => reply.project_id === projectId && reply.session_id === session.id;
  const [first, retryFirst] = useFencedRead(projectId + ":" + session.id, fetchImpact(false), accept);
  const [second, retrySecond] = useFencedRead(wantSecond ? projectId + ":" + session.id + ":2" : null, fetchImpact(true), accept);

  if (first.phase === "loading") return <Loading slow={first.slow} text="Reading this session's impact from the stored map…" />;
  if (first.phase === "error") return <ErrorLine error={first.error} onRetry={retryFirst} />;
  const impact = first.value;
  if (impact.state === "unavailable") {
    return (
      <div className="activity-empty" data-impact-state="unavailable">
        <p>{t("This project has no trustworthy Impact Map for this checkout, so no impact is shown.")}</p>
        {impact.reason ? (
          <p className="muted">
            {t("Reason reported:")} <code translate="no">{impact.reason}</code>
          </p>
        ) : null}
        <button type="button" className="tool-save" onClick={onOpenImpact}>
          {t("Open Impact Map")}
        </button>
      </div>
    );
  }
  const secondValue = second.phase === "ready" ? second.value : null;
  const secondEdges = secondValue && secondValue.state !== "unavailable" ? secondValue.second : null;
  return (
    <div className="session-impact" data-impact-state={impact.state}>
      <p className="impact-identity">
        <span className="status-stamp" data-stamp={impact.state === "ready" ? "passed" : "pending"}>
          {t(IMPACT_STATE[impact.state])}
        </span>
        {impact.checkout ? (
          <span className="muted">
            {t("Checkout")} <code translate="no">{impact.checkout.slice(0, 12)}</code>
          </span>
        ) : null}
      </p>
      {impact.state === "stale" ? (
        <p className="notice">
          {t("The map was made for another state of this checkout. Refresh it on the Impact Map page before relying on these relations.")}{" "}
          <button type="button" onClick={onOpenImpact}>
            {t("Open Impact Map")}
          </button>
        </p>
      ) : null}
      {impact.changed.length === 0 ? (
        <p className="muted">{t("No changed or scoped files are recorded for this session.")}</p>
      ) : (
        <>
          <RelationGraph changed={impact.changed} first={impact.first} second={secondEdges} />
          <div className="edge-lists">
            <div className="edge-list">
              <h5>
                {t("Changed or in scope")} <span className="explorer-count">{impact.changed.length}</span>
              </h5>
              <ul>
                {impact.changed.map((path) => (
                  <li key={path}>
                    <FileName path={path} />
                  </li>
                ))}
              </ul>
            </div>
            <EdgeList order="first" title={t("First-order neighbours")} edges={impact.first} empty="The map records no direct neighbours for these files." />
            {secondEdges ? (
              <EdgeList order="second" title={t("Second-order neighbours")} edges={secondEdges} empty="The map records no second-order neighbours." />
            ) : null}
          </div>
        </>
      )}
      {impact.truncated || secondValue?.truncated ? <p className="muted">{t("Only part of the relations is shown: the answer was cut at its limit.")}</p> : null}
      {impact.changed.length > 0 && !wantSecond ? (
        <button type="button" data-second-order onClick={() => setWantSecond(true)}>
          {t("Show second-order impact")}
        </button>
      ) : null}
      {wantSecond && second.phase === "loading" ? <Loading slow={second.slow} text="Reading second-order impact…" /> : null}
      {wantSecond && second.phase === "error" ? <ErrorLine error={second.error} onRetry={retrySecond} /> : null}
      {secondValue?.state === "unavailable" ? (
        <p className="muted" data-second-state="unavailable">{t("Second-order impact is not available for this map.")}</p>
      ) : null}
    </div>
  );
}

function sessionLabel(session: SessionRow): string {
  return session.task || session.id;
}

/** The session in one line under its tab: status, owner, task, expiry, and an overlap the agents recorded. */
function SessionLine({ session, sessions, onPick }: { session: SessionRow; sessions: readonly SessionRow[]; onPick: (id: string) => void }) {
  const { locale, t } = useI18n();
  const overlap = session.overlaps.map((id) => sessions.find((candidate) => candidate.id === id)).find((found) => found !== undefined) ?? null;
  return (
    <p className="session-line" data-session-line={session.id}>
      <Seal tone={session.state === "active" ? "run" : "warn"}>{t(SESSION_STATE[session.state])}</Seal>
      <AgentName agent={session.agent} />
      <span className="muted">·</span>
      <span translate="no">{sessionLabel(session)}</span>
      <span className="muted">
        · {session.state === "expired" ? t("Expired at") : t("Expires")} {formatTime(session.expires_at, locale)}
      </span>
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

/**
 * Working: who is doing what in this project. One tab per lease, with its owner, scope and expiry, the overlap
 * decisions agents recorded, and the bounded impact of the session's files.
 */
export function WorkingView({ transport, projectId, onOpenImpact, onOpenGates }: {
  transport: Transport;
  projectId: string;
  onOpenImpact: () => void;
  onOpenGates: (sessionId: string) => void;
}) {
  const t = useT();
  const prefix = useId();
  const [read, again] = useActivitySnapshot(transport, projectId);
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
        <div className="activity-tabs" role="tablist" aria-label={t("Sessions")} onKeyDown={onKeys}>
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
              <AgentMark agent={item.agent} size={16} />
              <span className="tab-label" translate="no">{sessionLabel(item)}</span>
              <span className="tab-state">
                <span aria-hidden="true">{SESSION_SIGN[item.state]} </span>
                {t(SESSION_STATE[item.state])}
              </span>
            </button>
          ))}
        </div>
        {session ? (
          <section
            id={prefix + "-panel"}
            role="tabpanel"
            aria-labelledby={prefix + "-tab-" + String(ids.indexOf(session.id))}
            className="activity-panel"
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
              </button>
            </div>
            <h4 className="visually-hidden">{t("Impact of this session")}</h4>
            <SessionImpact key={projectId + ":" + session.id} transport={transport} projectId={projectId} session={session} onOpenImpact={onOpenImpact} />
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

const GATE_STATE: Record<GateState, MessageId> = {
  // A pass is what the ledger recorded, not a check run now.
  passed: "Passed (recorded)",
  running: "Check running",
  failed: "Failed",
  pending: "Not run yet",
  landing: "Runs at landing",
  unavailable: "Cannot be read",
};
const GATE_SIGN: Record<GateState, string> = { passed: "✓", failed: "✕", pending: "○", landing: "◷", running: "…", unavailable: "–" };
const BAR_ORDER: readonly GateState[] = ["passed", "running", "failed", "landing", "pending", "unavailable"];
const GATE_ORDER: readonly GateState[] = ["failed", "running", "pending", "landing", "unavailable", "passed"];

function GateStamp({ state }: { state: GateState }) {
  const t = useT();
  return (
    <span className="status-stamp" data-stamp={state}>
      <span aria-hidden="true">{GATE_SIGN[state]} </span>
      {t(GATE_STATE[state])}
    </span>
  );
}

function GateItem({ gate, sessions, showSession }: { gate: GateRow; sessions: readonly SessionRow[]; showSession: boolean }) {
  const t = useT();
  const session = gate.session_id ? sessions.find((candidate) => candidate.id === gate.session_id) : undefined;
  return (
    <li className="gate-row" data-gate={gate.id} data-state={gate.state}>
      <GateStamp state={gate.state} />
      <div className="gate-body">
        <p className="gate-title">
          <strong translate="no">{gate.title || gate.id}</strong> <code translate="no">{gate.id}</code>
        </p>
        {showSession && gate.session_id ? (
          <p className="muted" data-gate-session={gate.session_id}>
            {t("Recorded for session")}{" "}
            {session ? (
              <>
                <AgentName agent={session.agent} /> <span translate="no">{sessionLabel(session)}</span>
              </>
            ) : (
              <code translate="no">{gate.session_id}</code>
            )}
          </p>
        ) : null}
        <details className="quiet-details">
          <summary>{t("Evidence and ledger")}</summary>
          <p>
            {t("Ledger")} <code translate="no">{gate.ledger}</code>
          </p>
          {gate.evidence ? <pre translate="no">{gate.evidence}</pre> : <p className="muted">{t("The ledger records no evidence for this gate.")}</p>}
        </details>
      </div>
    </li>
  );
}

function gateKey(gate: GateRow): string {
  return gate.ledger + "#" + gate.id + "@" + (gate.session_id ?? "");
}

export function summary(gates: readonly GateRow[]): Record<GateState, number> {
  const counts: Record<GateState, number> = { passed: 0, failed: 0, pending: 0, landing: 0, running: 0, unavailable: 0 };
  for (const gate of gates) counts[gate.state] += 1;
  return counts;
}

/**
 * Verification: has the work been verified, and what is left. Every evidence gate of the project, grouped by gate by
 * default or by the session the ledger names. A gate's session is shown only when the ledger records one.
 */
export function VerificationView({ transport, projectId, focusSession }: { transport: Transport; projectId: string; focusSession?: string | null }) {
  const t = useT();
  const ids = useId();
  const [read, again] = useActivitySnapshot(transport, projectId);
  const [mode, setMode] = useState<"gate" | "session">(focusSession ? "session" : "gate");
  useEffect(() => {
    if (focusSession) setMode("session");
  }, [focusSession]);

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
    const { gates, sessions } = read.value;
    const counts = summary(gates);
    const ordered = [...gates].sort((a, b) => GATE_ORDER.indexOf(a.state) - GATE_ORDER.indexOf(b.state));
    const groups: { key: string; title: ReactNode; gates: GateRow[] }[] = [];
    if (mode === "session") {
      const bySession = new Map<string | null, GateRow[]>();
      for (const gate of ordered) bySession.set(gate.session_id, [...(bySession.get(gate.session_id) ?? []), gate]);
      for (const [id, list] of bySession) {
        const session = id ? sessions.find((candidate) => candidate.id === id) : undefined;
        groups.push({
          key: id ?? "",
          title: id === null
            ? t("Not attributed to a session")
            : session
              ? <><AgentName agent={session.agent} /> <span translate="no">{sessionLabel(session)}</span></>
              : <>{t("Session not in the current lease list")} <code translate="no">{id}</code></>,
          gates: list,
        });
      }
      groups.sort((a, b) => (a.key === focusSession ? -1 : b.key === focusSession ? 1 : a.key === "" ? 1 : b.key === "" ? -1 : 0));
    }
    body = (
      <>
        <div className="gate-sum">
          <span className="big num" data-gate-total>{counts.passed} / {gates.length}</span>
          <ul className="gate-summary" aria-label={t("Gate summary")}>
            {GATE_ORDER.map((state) => (
              <li key={state} data-state={state}>
                <GateStamp state={state} /> <span className="explorer-count">{counts[state]}</span>
              </li>
            ))}
          </ul>
        </div>
        <div className="gate-bar" aria-hidden="true">
          {BAR_ORDER.map((state) => (counts[state] > 0 ? <span key={state} data-state={state} style={{ width: String((counts[state] * 100) / gates.length) + "%" }} /> : null))}
        </div>
        {mode === "gate" ? (
          <ul className="gate-list" data-grouping="gate">
            {ordered.map((gate) => (
              <GateItem key={gateKey(gate)} gate={gate} sessions={sessions} showSession />
            ))}
          </ul>
        ) : (
          <div data-grouping="session">
            {groups.map((group) => (
              <section key={group.key} className="gate-group" data-session-group={group.key} aria-label={typeof group.title === "string" ? group.title : undefined}>
                <h4>{group.title}</h4>
                <ul className="gate-list">
                  {group.gates.map((gate) => (
                    <GateItem key={gateKey(gate)} gate={gate} sessions={sessions} showSession={false} />
                  ))}
                </ul>
              </section>
            ))}
          </div>
        )}
        {read.value.truncated ? <p className="muted">{t("Only part of the activity is shown: the answer was cut at its limit.")}</p> : null}
      </>
    );
  }
  return (
    <section className="activity verification" aria-labelledby={ids + "-title"}>
      <ActivityHead feature="gates" title={t("Has the work been verified?")} onCheck={again} busy={read.phase === "loading"}
        lede={t("The evidence gates of this project, gathered by ledger, with the agent session that runs each one when the ledger records it. A ticked box without evidence does not count as passed.")} />
      <span id={ids + "-title"} className="visually-hidden">{t("Verification")}</span>
      <div className="segmented" role="group" aria-label={t("Group evidence")}>
        <button type="button" aria-pressed={mode === "gate"} data-group-by="gate" onClick={() => setMode("gate")}>
          {t("By gate")}
        </button>
        <button type="button" aria-pressed={mode === "session"} data-group-by="session" onClick={() => setMode("session")}>
          {t("By session")}
        </button>
      </div>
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
export function AutoProgressView({ transport, projectId, setup, onOpen }: {
  transport: Transport;
  projectId: string;
  setup: ProjectSetup;
  onOpen: (target: AutoTarget) => void;
}) {
  const t = useT();
  const prep = usePreparation(setup, projectId);
  const overall = overallOf(prep);
  const [activity, again] = useActivitySnapshot(transport, projectId);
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
        : t("{passed} passed, {failed} failed, {running} running, {pending} not run, {landing} at landing.", counts);
  return (
    <section className="activity auto-progress" aria-label={t("Auto Progress")}>
      <ActivityHead title={t("Does OAH follow the work?")} onCheck={() => { again(); rulesAgain(); }} busy={activity.phase === "loading"}
        lede={t("With the managed rules applied, agents take a lease, record gates and keep the wiki and map current as they work. OAH never runs project code by itself.")} />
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
          tone={!counts ? (activity.phase === "loading" ? "waiting" : "unavailable") : counts.failed > 0 ? "attention" : counts.pending + counts.landing + counts.running > 0 ? "waiting" : snapshot!.gates.length > 0 ? "done" : "waiting"}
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
