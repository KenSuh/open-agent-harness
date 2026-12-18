// 한국어: 플러그인 관리와 플러그인 찾기 — 일곱 에이전트 고정 순서로 고른 에이전트의 실제 플러그인 목록·카탈로그 검색을 보여 주고, 설치·켜기·끄기·업데이트·제거는 확인을 받은 뒤 그 에이전트의 지원 방식으로만 요청하고 목록을 다시 읽는다.
import { useCallback, useEffect, useId, useRef, useState, type FormEvent, type ReactNode } from "react";
import type { AgentId, AgentStatusDto, CustomLabelDto, ErrorDto, SkillCandidatesDto } from "./contract";
import type { PluginScope } from "./discovery";
import { AGENT_LABELS, AGENT_ORDER } from "./agentIdentity";
import { placed } from "./explore";
import { CoreText, useI18n, useT, type Locale, type MessageId } from "./i18n";
import {
  DialKitControlDeck,
  ItemLabelBar,
  UsageTelemetryStrip,
  collectDistinctLabels,
  filterAndSortItems,
  pluginMetaKey,
  useLabelOverrides,
  type UsageFilterMode,
} from "./installedManagement";
import type { PluginAction, PluginApplyDto, PluginDto, PluginListDto, PluginListStatus } from "./pluginContract";
import { offersPlugin, usePluginAvailability, type PluginAvailabilityStore } from "./pluginAvailability";
import { toErrorDto, type Transport } from "./transport/types";

function clock(locale: Locale, at: number): string {
  return new Intl.DateTimeFormat(locale === "ko" ? "ko-KR" : "en-US", { hour: "2-digit", minute: "2-digit", second: "2-digit" }).format(at);
}

/** The agent to start with: the one asked for, else the first installed one in the fixed order, else the first. */
export function firstAgent(agents: readonly AgentStatusDto[], wanted?: AgentId): AgentId {
  if (wanted) return wanted;
  return AGENT_ORDER.find((id) => agents.some((agent) => agent.id === id && agent.installed)) ?? AGENT_ORDER[0]!;
}

/** The seven agents in their fixed order, one pressed. An agent the roster found missing says so in text. */
export function AgentPicker({
  label,
  selected,
  agents,
  disabled,
  onSelect,
}: {
  label: string;
  selected: AgentId;
  agents: readonly AgentStatusDto[];
  disabled?: boolean;
  onSelect: (agent: AgentId) => void;
}) {
  const t = useT();
  return (
    <div className="installed-filters agent-picker" role="group" aria-label={label}>
      {AGENT_ORDER.map((id) => {
        const status = agents.find((agent) => agent.id === id);
        const missing = status !== undefined && !status.installed;
        return (
          <button key={id} type="button" data-agent={id} aria-pressed={selected === id} disabled={disabled} onClick={() => onSelect(id)}>
            <span translate="no">{AGENT_LABELS[id]}</span>
            {missing ? <span className="agent-picker-note"> · {t("not installed")}</span> : null}
          </button>
        );
      })}
    </div>
  );
}

const ACTION_BUTTON: Record<PluginAction, MessageId> = {
  install: "Install…",
  enable: "Turn on…",
  disable: "Turn off…",
  update: "Update…",
  remove: "Remove…",
};

const ACTION_CONFIRM: Record<PluginAction, MessageId> = {
  install: "Install",
  enable: "Turn on",
  disable: "Turn off",
  update: "Update",
  remove: "Remove",
};

const ACTION_QUESTION: Record<PluginAction, MessageId> = {
  install: "Install {name} for {agent}?",
  enable: "Turn on {name} in {agent}?",
  disable: "Turn off {name} in {agent}?",
  update: "Update {name} in {agent}?",
  remove: "Remove {name} from {agent}?",
};

/** Install grants more than a setting change: the agent may run the package's code and hooks, so the grant is spelled out against the source and scope shown in the row. */
const INSTALL_CONSENT: MessageId =
  "By confirming, you allow {agent} to install this plugin from the source and into the scope listed above. {agent} may run its code and hooks when it loads the plugin.";

const OUTCOME: Record<PluginApplyDto["status"], MessageId> = {
  applied: "{agent} applied the change.",
  unchanged: "Nothing changed: {agent} reports it was already that way.",
  unsupported: "{agent} does not support this action through OAH. Nothing was changed.",
  unavailable: "{agent} cannot be asked right now. Nothing was changed.",
  error: "{agent} reported an error. Check the plugin list below.",
};

const KNOWN_SCOPE: Readonly<Record<string, MessageId>> = { user: "User", project: "Project" };

function Scope({ scope }: { scope: string | null }) {
  const t = useT();
  if (scope === null) return <>{t("Not reported")}</>;
  const id = Object.hasOwn(KNOWN_SCOPE, scope) ? KNOWN_SCOPE[scope] : undefined;
  return id ? <>{t(id)}</> : <span translate="no">{scope}</span>;
}

/** Enablement as words beside its mark, never colour alone. */
function Enabled({ enabled }: { enabled: boolean | null }) {
  const t = useT();
  if (enabled === null) return <span className="plugin-state" data-enabled="unknown">{t("Not reported")}</span>;
  return (
    <span className={enabled ? "plugin-state status-ok" : "plugin-state"} data-enabled={enabled ? "on" : "off"}>
      <span aria-hidden="true">{enabled ? "● " : "○ "}</span>
      {enabled ? t("On") : t("Off")}
    </span>
  );
}

type Pending = { readonly id: string; readonly action: PluginAction; readonly revision: string };
/** A confirmation belongs to the agent and the project whose row opened it; it never shows or applies under another agent or project. */
type BoundPending = Pending & {
  readonly agent: AgentId;
  readonly scope: string | null;
  readonly repository: string | null;
  readonly binding: string;
  /** The answer that showed the row; once it is replaced or withdrawn, the confirmation is gone with it. */
  readonly answer: PluginListDto | null;
};

function PluginConfirm({
  plugin,
  agent,
  action,
  repository,
  busy,
  onConfirm,
  onCancel,
}: {
  plugin: PluginDto;
  agent: AgentId;
  action: PluginAction;
  /** The GitHub repository a link named; core checks the plugin's actual source against it again before installing. */
  repository: string | null;
  busy: boolean;
  onConfirm: () => void;
  onCancel: () => void;
}) {
  const t = useT();
  const cancelRef = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    cancelRef.current?.focus();
  }, []);
  return (
    <div className="plugin-confirm" role="group" aria-label={t("Confirm plugin action")}>
      <p>
        <strong>{placed(t, ACTION_QUESTION[action], { name: plugin.name, agent: AGENT_LABELS[agent] })}</strong>
      </p>
      <p className="muted">{placed(t, action === "install" ? INSTALL_CONSENT : "OAH asks {agent} to make this change with its own plugin command.", { agent: AGENT_LABELS[agent] })}</p>
      {repository !== null && action === "install" ? (
        <p className="muted">{placed(t, "Before installing, OAH checks again that this plugin comes from {repository}.", { repository })}</p>
      ) : null}
      <div className="plugin-actions">
        <button type="button" className={action === "remove" ? "skill-remove" : "tool-save"} disabled={busy} onClick={onConfirm}>
          {busy ? t("Applying…") : t(ACTION_CONFIRM[action])}
        </button>
        <button type="button" ref={cancelRef} disabled={busy} onClick={onCancel}>
          {t("Cancel")}
        </button>
      </div>
    </div>
  );
}

function PluginRow({
  plugin,
  agent,
  catalog,
  pending,
  busy,
  repository = null,
  maxUsage = 1,
  metaKey,
  labels,
  transport,
  onLabelsSaved,
  onOpenManagement,
  onAsk,
  onConfirm,
  onCancel,
}: {
  plugin: PluginDto;
  agent: AgentId;
  /** A catalog result: installation is not known from the row, and only install is offered. */
  catalog: boolean;
  /** Set in a repository-scoped result. */
  repository?: string | null;
  maxUsage?: number;
  metaKey?: string;
  labels?: readonly CustomLabelDto[];
  transport?: Transport;
  onLabelsSaved?: (next: readonly CustomLabelDto[]) => void;
  /** Offered on a catalog row the agent reports as already installed. */
  onOpenManagement?: (agent: AgentId) => void;
  pending: Pending | null;
  busy: boolean;
  onAsk: (pending: Pending) => void;
  onConfirm: () => void;
  onCancel: () => void;
}) {
  const t = useT();
  const nameId = useId();
  // Core accepts a write only with the row's revision, so a row without one offers no action.
  const revision = typeof plugin.revision === "string" && plugin.revision !== "" ? plugin.revision : null;
  // A catalog row the agent reports as installed or configured is managed, not installed again.
  const alreadyInstalled = catalog && plugin.installation === "installed";
  const actions =
    revision === null || (catalog && plugin.installation !== undefined)
      ? []
      : plugin.actions.filter((action) => (catalog ? action === "install" : action !== "install"));
  const asking = pending !== null && pending.id === plugin.id ? pending : null;
  const actionsRef = useRef<HTMLDivElement>(null);
  const askedRef = useRef<PluginAction | null>(null);
  useEffect(() => {
    if (asking) {
      askedRef.current = asking.action;
      return;
    }
    const asked = askedRef.current;
    if (asked === null) return;
    askedRef.current = null;
    // The confirmation held focus. When it closes, focus goes back to the button that opened it, or to the
    // row's first action, instead of falling to the page; focus that has already moved elsewhere is left alone.
    const active = document.activeElement;
    if (active !== null && active !== document.body && active.isConnected) return;
    const box = actionsRef.current;
    const target = box?.querySelector<HTMLButtonElement>(`[data-action="${asked}"]`) ?? box?.querySelector<HTMLButtonElement>("button");
    target?.focus();
  }, [asking]);
  return (
    <li className="agent-card plugin-row" data-plugin={plugin.id}>
      <div className="installed-heading">
        <strong id={nameId} translate="no">
          {plugin.name}
        </strong>
        {plugin.id !== plugin.name ? <code className="muted">{plugin.id}</code> : null}
      </div>
      {plugin.summary || plugin.description ? (
        <p
          className="plugin-description dk-summary"
          title={plugin.summary ?? plugin.description ?? undefined}
          translate="no"
        >
          {plugin.summary ?? plugin.description}
        </p>
      ) : null}
      {!catalog ? (
        <UsageTelemetryStrip nameId={nameId} usage={plugin.usage} maxCount={maxUsage} />
      ) : null}
      {!catalog && transport && onLabelsSaved ? (
        <ItemLabelBar
          metaKey={metaKey ?? pluginMetaKey(agent, plugin)}
          kind="plugin"
          nameId={nameId}
          labels={labels ?? plugin.labels ?? []}
          transport={transport}
          onSaved={onLabelsSaved}
        />
      ) : null}
      <dl className="agent-facts plugin-facts">
        {catalog && !alreadyInstalled ? null : (
          <>
            <dt>{t("Installed")}</dt>
            {plugin.installation === "configured" ? (
              <dd data-installed="configured">{t("Configured; installation not known")}</dd>
            ) : (
              <dd data-installed="">{t("Yes")}</dd>
            )}
            <dt>{t("Enabled")}</dt>
            <dd>
              <Enabled enabled={plugin.enabled} />
            </dd>
          </>
        )}
        <dt>{t("Version")}</dt>
        <dd>{plugin.version ? <span translate="no">{plugin.version}</span> : t("Not reported")}</dd>
        <dt>{t("Source")}</dt>
        <dd>{plugin.source ? <span translate="no">{plugin.source}</span> : t("Not reported")}</dd>
        <dt>{t("Scope")}</dt>
        <dd>
          <Scope scope={plugin.scope} />
        </dd>
      </dl>
      {asking ? (
        <PluginConfirm plugin={plugin} agent={agent} action={asking.action} repository={repository} busy={busy} onConfirm={onConfirm} onCancel={onCancel} />
      ) : alreadyInstalled ? (
        <div className="plugin-actions" data-already-installed="">
          <p className="muted plugin-no-actions">{placed(t, "{agent} already has this plugin installed, so OAH offers no install. Manage it in Plugin Management.", { agent: AGENT_LABELS[agent] })}</p>
          {onOpenManagement ? (
            <button type="button" aria-describedby={nameId} onClick={() => onOpenManagement(agent)}>
              {placed(t, "See {agent} plugins in Plugin Management", { agent: AGENT_LABELS[agent] })}
            </button>
          ) : null}
        </div>
      ) : actions.length > 0 ? (
        <div className="plugin-actions" ref={actionsRef}>
          {actions.map((action) => (
            <button
              key={action}
              type="button"
              data-action={action}
              aria-describedby={nameId}
              className={action === "remove" ? "skill-remove" : undefined}
              disabled={busy}
              onClick={() => {
                if (revision !== null) onAsk({ id: plugin.id, action, revision });
              }}
            >
              {t(ACTION_BUTTON[action])}
            </button>
          ))}
        </div>
      ) : (
        <p className="muted plugin-no-actions">
          {revision === null && plugin.actions.length > 0
            ? placed(t, "{agent} gave no revision for this plugin, so OAH offers no changes to it.", { agent: AGENT_LABELS[agent] })
            : catalog
            ? placed(t, "{agent} offers no install of this plugin through OAH.", { agent: AGENT_LABELS[agent] })
            : placed(t, "{agent} offers no changes to this plugin through OAH.", { agent: AGENT_LABELS[agent] })}
        </p>
      )}
    </li>
  );
}

type Read =
  | { readonly status: "loading" }
  | { readonly status: "ready"; readonly value: PluginListDto; readonly readAt: number }
  | { readonly status: "failed"; readonly error: ErrorDto };

type Outcome =
  | { readonly agent: AgentId; readonly name: string; readonly action: PluginAction; readonly kind: "answer"; readonly answer: PluginApplyDto }
  | { readonly agent: AgentId; readonly name: string; readonly action: PluginAction; readonly kind: "failed"; readonly error: ErrorDto };

function ErrorLines({ error, onRetry }: { error: ErrorDto; onRetry?: () => void }) {
  const t = useT();
  return (
    <div className="error-box" role="alert">
      <strong translate="no">{error.code}</strong>
      <p>
        <CoreText text={error.message} />
      </p>
      {error.hint ? (
        <p className="muted">
          <CoreText text={error.hint} />
        </p>
      ) : null}
      {onRetry ? (
        <button type="button" onClick={onRetry}>
          {t("Retry")}
        </button>
      ) : null}
    </div>
  );
}

function OutcomeLine({ outcome }: { outcome: Outcome }) {
  const t = useT();
  const agent = AGENT_LABELS[outcome.agent];
  if (outcome.kind === "failed") {
    return (
      <div className="error-box" data-outcome="failed">
        <p>{placed(t, "{agent} could not be asked to change {name}.", { agent, name: outcome.name })}</p>
        <p>
          <strong translate="no">{outcome.error.code}</strong> <CoreText text={outcome.error.message} />
        </p>
      </div>
    );
  }
  const { status, message } = outcome.answer;
  const bad = status === "error" || status === "unsupported" || status === "unavailable";
  return (
    <div className={bad ? "notice notice-warning plugin-outcome" : "notice plugin-outcome"} data-outcome={status}>
      <p>
        <strong translate="no">{outcome.name}</strong> {placed(t, OUTCOME[status], { agent })}
      </p>
      {message ? (
        <p className="muted">
          <CoreText text={message} />
        </p>
      ) : null}
    </div>
  );
}

/** What a read told about one agent: words for each list status, so empty, unsupported and failed never look alike. */
function ListState({
  agent,
  read,
  catalog,
  onRetry,
  onFind,
}: {
  agent: AgentId;
  read: Read;
  catalog: boolean;
  onRetry: () => void;
  onFind?: () => void;
}) {
  const t = useT();
  const name = AGENT_LABELS[agent];
  if (read.status === "loading") return null;
  if (read.status === "failed") return <ErrorLines error={read.error} onRetry={onRetry} />;
  const { status, message, plugins } = read.value;
  const note = message ? (
    <p className="muted">
      <CoreText text={message} />
    </p>
  ) : null;
  const STATE: Record<Exclude<PluginListStatus, "ready">, MessageId> = catalog
    ? {
        unsupported: "OAH has no verified way to search {agent}'s plugin catalog.",
        unavailable: "{agent}'s plugin catalog cannot be searched right now.",
        error: "Searching {agent}'s plugin catalog failed.",
      }
    : {
        unsupported: "OAH has no verified way to read {agent}'s plugins.",
        unavailable: "{agent}'s plugins cannot be read right now.",
        error: "Reading {agent}'s plugins failed.",
      };
  if (status === "error") {
    return (
      <div className="error-box" role="alert" data-list-state="error">
        <p>{placed(t, STATE.error, { agent: name })}</p>
        {note}
        <button type="button" onClick={onRetry}>
          {t("Retry")}
        </button>
      </div>
    );
  }
  if (status !== "ready") {
    return (
      <div className="notice" data-list-state={status}>
        <p>{placed(t, STATE[status], { agent: name })}</p>
        {note}
      </div>
    );
  }
  if (plugins.length > 0) return note;
  return (
    <div className="empty-state" data-list-state="empty">
      <p className="empty" role="status">
        {catalog ? placed(t, "{agent}'s catalog has no plugins that match.", { agent: name }) : placed(t, "{agent} reports no installed plugins.", { agent: name })}
      </p>
      {note}
      {onFind ? (
        <button type="button" onClick={onFind}>
          {t("Find plugins")}
        </button>
      ) : null}
    </div>
  );
}

/**
 * One confirmed action at a time: asks the agent, keeps the answer, then calls `after` to re-read.
 * `selection` names what the screen shows (one repository choice, the regular search, or the management list); together
 * with the agent it forms the binding, so one agent's finished action never re-runs another agent's read.
 * A confirmation, the busy mark, the answer and the re-read belong to that binding and never show or run under another.
 * Every finished write is reported to the window's `store`, even one whose selection or page is gone: this is the only
 * place a plugin action is sent, so no screen can write without retiring what was read before.
 */
function usePluginApply(
  transport: Transport,
  store: PluginAvailabilityStore,
  agent: AgentId,
  scope: string | null,
  after: () => void,
  repository: string | null = null,
  selection = "list",
  { answer = null, lapsed }: { answer?: PluginListDto | null; lapsed?: () => void } = {},
) {
  const binding = `${agent}:${selection}`;
  const [stored, setPending] = useState<BoundPending | null>(null);
  const [busyOn, setBusyOn] = useState<string | null>(null);
  const [storedOutcome, setOutcome] = useState<(Outcome & { readonly binding: string }) | null>(null);
  const scopeRef = useRef(scope);
  scopeRef.current = scope;
  const bindingRef = useRef(binding);
  bindingRef.current = binding;
  const afterRef = useRef(after);
  afterRef.current = after;
  // A confirmation or answer from another project, repository choice or search never shows, even for the frame before the effect below clears it.
  const pending = stored !== null && stored.agent === agent && stored.scope === scope && stored.repository === repository && stored.binding === binding && stored.answer === answer ? stored : null;
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);
  const lapsedRef = useRef(lapsed);
  lapsedRef.current = lapsed;
  const withdrawn = stored !== null && stored.binding === binding && stored.answer !== answer;
  useEffect(() => {
    if (!withdrawn) return;
    setPending(null);
    lapsedRef.current?.();
  }, [withdrawn]);
  const outcome = storedOutcome !== null && storedOutcome.binding === binding ? storedOutcome : null;
  const busy = busyOn === binding;
  useEffect(() => {
    setPending(null);
    setOutcome(null);
  }, [scope, binding]);
  const ask = (next: Pending) => {
    setOutcome(null);
    setPending({ ...next, agent, scope, repository, binding, answer });
  };
  const cancel = () => setPending(null);
  const confirm = (plugin: PluginDto) => {
    if (pending === null || busy) return;
    const sent = pending;
    const current = () => scopeRef.current === sent.scope && bindingRef.current === sent.binding;
    setBusyOn(sent.binding);
    // The opaque id and revision go to core exactly as the agent reported them.
    transport.pluginApply({ agent: sent.agent, id: sent.id, action: sent.action, revision: sent.revision, ...(sent.repository !== null ? { repository: sent.repository } : {}) }).then(
      (answer) => {
        if (current()) setOutcome({ agent: sent.agent, name: plugin.name, action: sent.action, kind: "answer", answer, binding: sent.binding });
      },
      (error: unknown) => {
        if (current()) setOutcome({ agent: sent.agent, name: plugin.name, action: sent.action, kind: "failed", error: toErrorDto(error), binding: sent.binding });
      },
    ).finally(() => {
      setBusyOn((now) => (now === sent.binding ? null : now));
      setPending((now) => (now === sent ? null : now));
      store.settled(sent.agent, sent.repository);
      // The page, the project or the repository choice changed while the agent worked: the new selection reads for itself, never a re-read of the old one.
      if (mounted.current && current()) afterRef.current();
    });
  };
  return { pending, busy, outcome, ask, cancel, confirm, clearOutcome: () => setOutcome(null) };
}

/** Plugin management: the chosen agent's real plugin inventory, its state, and confirmed actions. */
export function PluginManagement({
  transport,
  agents,
  projectId,
  initialAgent,
  pluginChecks,
  onFindPlugins,
}: {
  transport: Transport;
  /** The window's plugin store: actions settled here or on another screen retire the lists read before them. */
  pluginChecks: PluginAvailabilityStore;
  agents: readonly AgentStatusDto[];
  /** The open project; plugin lists can differ per project, so a change reads the list again for the new one. */
  projectId: string | null;
  initialAgent?: AgentId;
  onFindPlugins: (agent: AgentId) => void;
}) {
  const { t, locale } = useI18n();
  // Until the person picks one, the agent follows the roster: the first installed agent once the roster has loaded.
  const [chosen, setAgent] = useState<AgentId | null>(initialAgent ?? null);
  const agent = chosen ?? firstAgent(agents);
  const [reads, setReads] = useState<Partial<Record<AgentId, { stamp: number; read: Read }>>>({});
  const [attempt, setAttempt] = useState(0);
  const [reading, setReading] = useState(false);
  const [usageFilter, setUsageFilter] = useState<UsageFilterMode>("all");
  const [labelFilter, setLabelFilter] = useState<string | null>(null);
  const { beginRead, recordSaved, reconcileRead, labelsFor } = useLabelOverrides<AgentId>();
  const reread = () => setAttempt((n) => n + 1);
  usePluginAvailability(pluginChecks);
  // A settled action of the agent on screen, begun here or elsewhere, drops its list and reads it again.
  const acted = pluginChecks.actedAt(agent);
  const found = reads[agent];
  const read: Read = found !== undefined && pluginChecks.current(agent, found.stamp) ? found.read : { status: "loading" };
  const rootRef = useRef<HTMLDivElement>(null);
  // No re-read of its own after an action: the settled action retires the list, and the effect below reads it again.
  const apply = usePluginApply(transport, pluginChecks, agent, projectId, () => {}, null, "list", {
    answer: read.status === "ready" ? read.value : null,
  });
  const seenAction = useRef(acted);
  useEffect(() => {
    if (seenAction.current === acted) return;
    seenAction.current = acted;
    // The retired rows and any confirmation may have held focus; it goes to the chosen agent instead of the page.
    if (document.activeElement === document.body) rootRef.current?.querySelector<HTMLButtonElement>('.agent-picker [aria-pressed="true"]')?.focus();
  }, [acted]);
  const readScope = useRef(projectId);

  useEffect(() => {
    let current = true;
    const readSeq = beginRead();
    // Lists read under another project are dropped, not shown while the new one loads.
    const moved = readScope.current !== projectId;
    readScope.current = projectId;
    const stamp = pluginChecks.stamp();
    const keep = (next: Read) => setReads((previous) => ({ ...previous, [agent]: { stamp, read: next } }));
    setReading(true);
    setReads((previous) => {
      const earlier = moved ? undefined : previous[agent];
      if (earlier !== undefined && pluginChecks.current(agent, earlier.stamp)) return previous;
      return { ...(moved ? {} : previous), [agent]: { stamp, read: { status: "loading" } } };
    });
    transport.pluginsInstalled({ agent }).then(
      (value) => {
        if (!current) return;
        setReading(false);
        reconcileRead(readSeq, agent);
        keep({ status: "ready", value, readAt: Date.now() });
      },
      (error: unknown) => {
        if (!current) return;
        setReading(false);
        keep({ status: "failed", error: toErrorDto(error) });
      },
    );
    return () => {
      current = false;
    };
  }, [transport, agent, attempt, projectId, pluginChecks, acted, beginRead, reconcileRead]);

  const plugins = read.status === "ready" && read.value.status === "ready" ? read.value.plugins : [];
  const labelsOf = (plugin: PluginDto): readonly CustomLabelDto[] =>
    labelsFor(pluginMetaKey(agent, plugin, projectId), plugin.labels);
  const distinctLabels = collectDistinctLabels(plugins, labelsOf);
  const recentCount = plugins.filter((plugin) => typeof plugin.usage?.last_used_at === "string" && plugin.usage.last_used_at.length > 0).length;
  const unusedCount = plugins.filter((plugin) => plugin.usage !== null && plugin.usage !== undefined && plugin.usage.count === 0).length;
  const visiblePlugins = filterAndSortItems(plugins, {
    usageFilter,
    labelFilter,
    getUsage: (plugin) => plugin.usage,
    getLabels: labelsOf,
    getName: (plugin) => plugin.name,
  });
  const maxUsage = plugins.reduce((max, plugin) => Math.max(max, plugin.usage?.count ?? 0), 1);
  const name = AGENT_LABELS[agent];
  const choose = (next: AgentId) => {
    if (next === agent) return;
    apply.cancel();
    apply.clearOutcome();
    setUsageFilter("all");
    setLabelFilter(null);
    setAgent(next);
  };

  return (
    <div className="installed plugins" data-agent={agent} ref={rootRef}>
      <div className="installed-controls">
        <p className="muted">{t("Plugins that each agent manages itself, read from the agent. Choose an agent.")}</p>
        <div className="plugin-actions">
          <button type="button" onClick={() => onFindPlugins(agent)}>
            {t("Find plugins")}
          </button>
          <button type="button" onClick={reread} disabled={reading || apply.busy}>
            {t("Read again")}
          </button>
        </div>
      </div>
      <AgentPicker label={t("Show plugins of one agent")} selected={agent} agents={agents} disabled={apply.busy} onSelect={choose} />
      <div className="apply-status" role="status" aria-live="polite" aria-atomic="true">
        {reading ? <p className="muted">{placed(t, "Reading {agent} plugins…", { agent: name })}</p> : null}
        {!reading && read.status === "ready" ? (
          <p className="muted" data-read-at="">
            {placed(t, "{agent} plugin list read at {time}.", { agent: name, time: clock(locale, read.readAt) })}
          </p>
        ) : null}
      </div>
      {apply.outcome && apply.outcome.agent === agent ? <OutcomeLine outcome={apply.outcome} /> : null}
      <ListState agent={agent} read={read} catalog={false} onRetry={reread} onFind={() => onFindPlugins(agent)} />
      {plugins.length > 0 ? (
        <DialKitControlDeck
          usageFilter={usageFilter}
          onUsageFilter={setUsageFilter}
          usageAriaLabel={t("Filter plugins by usage")}
          totalCount={plugins.length}
          recentCount={recentCount}
          unusedCount={unusedCount}
          distinctLabels={distinctLabels}
          labelFilter={labelFilter}
          onLabelFilter={setLabelFilter}
        />
      ) : null}
      {plugins.length > 0 && visiblePlugins.length === 0 ? (
        <div className="dk-filtered-empty">
          <p className="empty" role="status">
            {t("No plugins match the selected usage or label filter.")}
          </p>
          <button
            type="button"
            onClick={() => {
              setUsageFilter("all");
              setLabelFilter(null);
            }}
          >
            {t("Reset filters")}
          </button>
        </div>
      ) : null}
      {visiblePlugins.length > 0 ? (
        <ul className="installed-list" aria-label={t("Installed plugins of {agent}", { agent: name })}>
          {visiblePlugins.map((plugin) => {
            const key = pluginMetaKey(agent, plugin, projectId);
            return (
              <PluginRow
                key={plugin.id}
                plugin={plugin}
                agent={agent}
                catalog={false}
                maxUsage={maxUsage}
                metaKey={key}
                labels={labelsOf(plugin)}
                transport={transport}
                onLabelsSaved={(next) => recordSaved(key, next, agent)}
                pending={apply.pending}
                busy={apply.busy}
                onAsk={apply.ask}
                onConfirm={() => apply.confirm(plugin)}
                onCancel={apply.cancel}
              />
            );
          })}
        </ul>
      ) : null}
    </div>
  );
}

/** What the app has seen each provider do, in words: nothing is claimed before the provider answered. */
function ProviderCapabilities({ agent, search }: { agent: AgentId; search: Read | undefined }) {
  const t = useT();
  const name = AGENT_LABELS[agent];
  let searchText: ReactNode;
  if (search === undefined || search.status === "loading") {
    searchText = placed(t, "Not checked yet. Search to see whether OAH can search {agent}'s catalog.", { agent: name });
  } else if (search.status === "failed") {
    searchText = t("The last search failed before the agent answered.");
  } else {
    const STATUS: Record<PluginListStatus, MessageId> = {
      ready: "Supported: results come from {agent}'s own catalog.",
      unsupported: "Not supported: OAH has no verified way to search it.",
      unavailable: "Unavailable now: {agent} could not be asked.",
      error: "The agent answered with an error.",
    };
    searchText = placed(t, STATUS[search.value.status], { agent: name });
  }
  const offered = search?.status === "ready" ? search.value.plugins.filter((plugin) => plugin.actions.includes("install")).length : null;
  return (
    <dl className="agent-facts provider-capabilities" aria-label={t("What OAH can do with {agent} plugins", { agent: name })}>
      <dt>{t("Catalog search")}</dt>
      <dd data-capability="search">{searchText}</dd>
      <dt>{t("Install from OAH")}</dt>
      <dd data-capability="install">
        {offered === null
          ? t("Shown per result after a search.")
          : offered > 0
            ? placed(t, "Offered for {count} of these results, each after a confirmation.", { count: offered })
            : t("Not offered for these results.")}
      </dd>
      <dt>{t("Management")}</dt>
      <dd>{placed(t, "Turning plugins on or off, updating and removing them happen in Plugin Management, as {agent} allows.", { agent: name })}</dd>
    </dl>
  );
}

/** Plugin discovery: search one agent's own catalog, see where each result comes from, install only after confirming. */
export function PluginDiscovery({
  transport,
  agents,
  projectId,
  initialAgent,
  onOpenManagement,
  pluginChecks,
  scope = null,
  onClearScope,
  onBackToSkills,
}: {
  transport: Transport;
  agents: readonly AgentStatusDto[];
  /** The open project; results found and confirmations opened under one project are never reused under another. */
  projectId: string | null;
  initialAgent?: AgentId;
  onOpenManagement: (agent: AgentId) => void;
  /** The window's exact-repository checks: a verified choice opens with the answer that verified it, and a read again updates that choice. */
  pluginChecks: PluginAvailabilityStore;
  /** One explicit click on an agent of a plugin repository: the result is scoped to that agent and exact repository. */
  scope?: PluginScope | null;
  onClearScope?: () => void;
  onBackToSkills?: () => void;
}) {
  const t = useT();
  const [chosen, setAgent] = useState<AgentId | null>(initialAgent ?? null);
  const agent = scope?.agent ?? chosen ?? firstAgent(agents);
  const repository = scope?.repository ?? null;
  const [input, setInput] = useState("");
  const [searches, setSearches] = useState<Partial<Record<AgentId, { query: string; scope: string | null; stamp: number; read: Read }>>>({});
  // The repository choice on screen and the project it was opened or last read under; the answer itself lives in pluginChecks.
  const [opened, setOpened] = useState<{ id: number; project: string | null } | null>(null);
  usePluginAvailability(pluginChecks);
  const [openProblem, setOpenProblem] = useState<ErrorDto | null>(null);
  const scopeRef = useRef(projectId);
  scopeRef.current = projectId;
  // The latest search of each agent; an older answer for the same agent is dropped, another agent's never is.
  const tokens = useRef<Partial<Record<AgentId, number>>>({});
  const handledScope = useRef<number | null>(null);
  const headingRef = useRef<HTMLHeadingElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const inputId = useId();
  const hintId = useId();
  const scopeId = useId();
  const name = AGENT_LABELS[agent];

  const search = (target: AgentId, query: string) => {
    const token = (tokens.current[target] ?? 0) + 1;
    tokens.current[target] = token;
    const scope = projectId;
    const stamp = pluginChecks.stamp();
    // An answer is kept only while it is still the latest search of its agent and the project has not changed.
    const live = () => tokens.current[target] === token && scopeRef.current === scope;
    setSearches((previous) => ({ ...previous, [target]: { query, scope, stamp, read: { status: "loading" } } }));
    transport.pluginsDiscover({ agent: target, query }).then(
      (value) => {
        if (live()) setSearches((previous) => ({ ...previous, [target]: { query, scope, stamp, read: { status: "ready", value, readAt: Date.now() } } }));
      },
      (error: unknown) => {
        if (live()) setSearches((previous) => ({ ...previous, [target]: { query, scope, stamp, read: { status: "failed", error: toErrorDto(error) } } }));
      },
    );
  };
  /**
   * Reads one agent again for one exact repository choice under the open project; it runs on "Read again" and after an
   * install, never by itself. The answer replaces the choice's earlier one, so a choice it no longer supports is not offered again.
   */
  const readScoped = useCallback(
    (click: number, target: AgentId, listing: SkillCandidatesDto) => {
      setOpenProblem(null);
      setOpened({ id: click, project: projectId });
      pluginChecks.check(transport, listing, projectId, target);
    },
    [pluginChecks, transport, projectId],
  );
  useEffect(() => {
    setSearches({});
  }, [projectId]);
  useEffect(() => {
    if (scope === null) {
      handledScope.current = null;
      setOpened(null);
      return;
    }
    // Identity guard: only a new explicit click opens. A changed project or transport re-runs this effect but never reads again.
    if (handledScope.current === scope.id) return;
    handledScope.current = scope.id;
    setOpenProblem(null);
    setOpened({ id: scope.id, project: projectId });
    // A verified choice opens with the very answer that verified it; only a choice with no answer at all is read here.
    if (pluginChecks.get(scope.listing, projectId, scope.agent) === undefined) pluginChecks.check(transport, scope.listing, projectId, scope.agent);
    headingRef.current?.focus();
  }, [scope, projectId, pluginChecks, transport]);
  const found = searches[agent];
  // A search begun before an action of its agent settled no longer counts, even when its answer arrives afterwards.
  const current = found !== undefined && found.scope === projectId && pluginChecks.current(agent, found.stamp) ? found : undefined;
  // The answer of the choice on screen. Until the effect above records the opening, the choice belongs to the open project;
  // the stale notice is only for a choice opened or read under an earlier project.
  const openedProject = scope !== null && opened !== null && opened.id === scope.id ? opened.project : projectId;
  const scopedStale = openedProject !== projectId;
  const check = scope !== null ? pluginChecks.get(scope.listing, openedProject, scope.agent) : undefined;
  const scopedRead: Read =
    check === undefined || check.status === "checking"
      ? { status: "loading" }
      : check.status === "failed"
        ? { status: "failed", error: check.error }
        : { status: "ready", value: check.value, readAt: check.readAt };
  const bindingKey = scope !== null ? `scope:${scope.id}` : "search";
  const apply = usePluginApply(
    transport,
    pluginChecks,
    agent,
    projectId,
    () => {
      if (scope !== null) readScoped(scope.id, scope.agent, scope.listing);
      // The action just retired this search; the one on screen runs again.
      else if (found && found.scope === projectId) search(agent, found.query);
    },
    repository,
    bindingKey,
    {
      answer: scope !== null ? (check?.status === "answered" ? check.value : null) : current?.read.status === "ready" ? current.read.value : null,
      // The confirmation held focus; when its row is withdrawn, focus goes to the result heading or the search field instead of the page.
      lapsed: () => {
        if (document.activeElement === document.body) (headingRef.current ?? inputRef.current)?.focus();
      },
    },
  );
  const onSubmit = (event: FormEvent) => {
    event.preventDefault();
    // A restarted search can change the results, so no confirmation from the old results stays open.
    apply.cancel();
    apply.clearOutcome();
    search(agent, input.trim());
  };
  const choose = (next: AgentId) => {
    if (next === agent) return;
    apply.cancel();
    apply.clearOutcome();
    setAgent(next);
  };
  const installed = apply.outcome?.agent === agent && apply.outcome.kind === "answer" && apply.outcome.action === "install" &&
    (apply.outcome.answer.status === "applied" || apply.outcome.answer.status === "unchanged");

  if (scope !== null) {
    const read: Read | undefined = scopedStale ? undefined : scopedRead;
    const reading = read?.status === "loading";
    const results = read?.status === "ready" && read.value.status === "ready" ? read.value.plugins : [];
    // An install is offered only for an ordinary row with a revision; an installed row goes to Plugin Management. The plugin
    // choices use the same rule, so a choice offered there always leads to one of these rows.
    const usable = results.some(offersPlugin);
    const reread = () => {
      apply.cancel();
      apply.clearOutcome();
      readScoped(scope.id, scope.agent, scope.listing);
    };
    const openRepository = () => {
      setOpenProblem(null);
      transport.openGithubRepository({ full_name: scope.repository }).catch((error: unknown) => setOpenProblem(toErrorDto(error)));
    };
    const noOffer = read !== undefined && !reading && !usable;
    return (
      <div className="plugin-discovery plugin-scoped" data-agent={agent} data-repository={scope.repository}>
        <section className="plugin-scope" data-scope="" aria-labelledby={scopeId}>
          <h2 id={scopeId} tabIndex={-1} ref={headingRef}>
            {placed(t, "Plugin results for {repository} in {agent}", { repository: scope.repository, agent: name })}
          </h2>
          <p className="muted">{placed(t, "Only what {agent} reports for this exact GitHub repository is shown. This is not a regular catalog search.", { agent: name })}</p>
          <div className="plugin-actions">
            <button type="button" data-scope-back="skills" disabled={apply.busy} onClick={onBackToSkills}>
              {t("Back to skill choices")}
            </button>
            <button type="button" data-scope-back="search" disabled={apply.busy} onClick={() => {
              apply.cancel();
              apply.clearOutcome();
              setAgent(scope.agent);
              onClearScope?.();
            }}>
              {t("Regular plugin search")}
            </button>
            <button type="button" disabled={reading || apply.busy} onClick={reread}>
              {t("Read again")}
            </button>
          </div>
        </section>
        <div className="apply-status" role="status" aria-live="polite" aria-atomic="true">
          {reading ? <p className="muted">{placed(t, "Reading {agent} for {repository}…", { agent: name, repository: scope.repository })}</p> : null}
          {!reading && read?.status === "ready" && read.value.status === "ready" ? (
            <p className="muted" data-result-count="">
              {placed(t, "{count} results for {repository} from {agent}.", { count: results.length, repository: scope.repository, agent: name })}
            </p>
          ) : null}
        </div>
        {apply.outcome && apply.outcome.agent === agent ? <OutcomeLine outcome={apply.outcome} /> : null}
        {installed ? (
          <button type="button" className="link-button" onClick={() => onOpenManagement(agent)}>
            {placed(t, "See {agent} plugins in Plugin Management", { agent: name })}
          </button>
        ) : null}
        {read === undefined ? (
          <div className="notice" data-scope-stale="">
            <p>{t("The open project changed, so this result is no longer current. Read again to see it for this project.")}</p>
          </div>
        ) : (
          <ListState agent={agent} read={read} catalog onRetry={reread} />
        )}
        {results.length > 0 ? (
          <ul className="installed-list" aria-label={t("Plugins of {agent} for the repository {repository}", { agent: name, repository: scope.repository })}>
            {results.map((plugin) => (
              <PluginRow
                key={plugin.id}
                plugin={plugin}
                agent={agent}
                catalog
                repository={scope.repository}
                onOpenManagement={onOpenManagement}
                pending={apply.pending}
                busy={apply.busy}
                onAsk={apply.ask}
                onConfirm={() => apply.confirm(plugin)}
                onCancel={apply.cancel}
              />
            ))}
          </ul>
        ) : null}
        {noOffer ? (
          <div className="notice" data-scope-guidance="">
            <p>
              {placed(t, "Check the installation instructions for {repository} in {agent} or on GitHub, then read again.", {
                agent: name,
                repository: scope.repository,
              })}
            </p>
            <button type="button" onClick={openRepository}>
              {t("Open {repository} on GitHub", { repository: scope.repository })}
            </button>
          </div>
        ) : null}
        {openProblem ? <ErrorLines error={openProblem} /> : null}
      </div>
    );
  }

  const results = current?.read.status === "ready" && current.read.value.status === "ready" ? current.read.value.plugins : [];
  const searching = current?.read.status === "loading";
  return (
    <div className="plugin-discovery" data-agent={agent}>
      <AgentPicker label={t("Search the plugins of one agent")} selected={agent} agents={agents} disabled={apply.busy} onSelect={choose} />
      <ProviderCapabilities agent={agent} search={current?.read} />
      <form className="review-form" aria-label={t("Search {agent} plugins", { agent: name })} onSubmit={onSubmit} noValidate>
        <label htmlFor={inputId}>{placed(t, "Search {agent}'s plugin catalog", { agent: name })}</label>
        <div className="review-form-row">
          <input
            ref={inputRef}
            id={inputId}
            type="search"
            value={input}
            placeholder={t("Plugin name or keyword")}
            autoComplete="off"
            autoCapitalize="off"
            spellCheck={false}
            aria-describedby={hintId}
            onChange={(event) => setInput(event.target.value)}
          />
          <button type="submit" disabled={searching || apply.busy}>
            {searching ? t("Searching…") : t("Search")}
          </button>
        </div>
        <p id={hintId} className="muted">
          {t("Searching only reads the agent's catalog. Installing needs a separate confirmation.")}
        </p>
      </form>
      <div className="apply-status" role="status" aria-live="polite" aria-atomic="true">
        {searching ? <p className="muted">{placed(t, "Searching {agent}'s catalog…", { agent: name })}</p> : null}
        {!searching && current?.read.status === "ready" && current.read.value.status === "ready" ? (
          <p className="muted" data-result-count="">
            {placed(t, "{count} results from {agent}'s catalog.", { count: results.length, agent: name })}
          </p>
        ) : null}
      </div>
      {apply.outcome && apply.outcome.agent === agent ? <OutcomeLine outcome={apply.outcome} /> : null}
      {installed ? (
        <button type="button" className="link-button" onClick={() => onOpenManagement(agent)}>
          {placed(t, "See {agent} plugins in Plugin Management", { agent: name })}
        </button>
      ) : null}
      {current ? (
        <ListState
          agent={agent}
          read={current.read}
          catalog
          onRetry={() => {
            apply.cancel();
            search(agent, current.query);
          }}
        />
      ) : (
        <p className="empty">{placed(t, "Search {agent}'s catalog to see plugins. Nothing to show yet.", { agent: name })}</p>
      )}
      {results.length > 0 ? (
        <ul className="installed-list" aria-label={t("Plugins found in {agent}'s catalog", { agent: name })}>
          {results.map((plugin) => (
            <PluginRow
              key={plugin.id}
              plugin={plugin}
              agent={agent}
              catalog
              pending={apply.pending}
              busy={apply.busy}
              onAsk={apply.ask}
              onConfirm={() => apply.confirm(plugin)}
              onCancel={apply.cancel}
            />
          ))}
        </ul>
      ) : null}
    </div>
  );
}
