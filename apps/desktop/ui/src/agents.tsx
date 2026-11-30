// 한국어: 레일 에이전트 목록(설치됨·접힌 미설치 묶음)과 읽기 전용 에이전트 화면. 설치와 로그인을 따로 보이고 코어 상태만 쓴다. 설치·로그인은 하지 않는다.
import { useId, type ReactNode } from "react";
import type { AgentId, AgentStatus, AgentStatusDto, Capabilities, CapabilityState } from "./contract";
import { CoreText, rich, useI18n, useT, type Locale, type MessageId, type Translate } from "./i18n";
import type { AgentCheck, AgentsLoad } from "./useAgents";

/**
 * What the last check says beyond "installed": the sign-in result, or what stopped the check. The words are always
 * shown; the symbol beside them only repeats them.
 */
const STATUS: Record<AgentStatus, { symbol: string; label: MessageId; tone: string }> = {
  ok: { symbol: "✓", label: "Signed in", tone: "good" },
  "not-signed-in": { symbol: "✕", label: "Not signed in", tone: "bad" },
  "sign-in-unknown": { symbol: "?", label: "Sign-in unknown", tone: "neutral" },
  "too-old": { symbol: "!", label: "Too old", tone: "bad" },
  error: { symbol: "!", label: "Check failed", tone: "bad" },
  missing: { symbol: "–", label: "Not installed", tone: "neutral" },
  "unsupported-shim": { symbol: "!", label: "Unsupported launcher", tone: "bad" },
};

/** The eight facts core keeps per agent (facts.toml), each with what it means for the person. */
const CAPABILITIES: ReadonlyArray<{ key: keyof Capabilities; label: MessageId; meaning: MessageId }> = [
  { key: "detect", label: "Detect install", meaning: "Finds the agent's command or app on this computer and reads its version." },
  { key: "sign_in", label: "Check sign-in", meaning: "Asks the agent's own status command whether it is signed in." },
  { key: "skills_link", label: "Skill links", meaning: "The agent reads a skill from a linked folder, so one copy serves several agents." },
  { key: "native_switch", label: "Native skill switch", meaning: "Turns one skill on or off in the agent's own settings." },
  { key: "model_read", label: "Read model", meaning: "Reads which model the agent is set to use." },
  { key: "model_write", label: "Set model", meaning: "Writes the model choice into the agent's own settings." },
  { key: "hook_prompt", label: "Prompt hook", meaning: "Adds context to a prompt through the agent's own hook." },
  { key: "pack_update", label: "Plugin pack updates", meaning: "Updates the agent's plugin packs, or holds one back." },
];

/** Core's three states (§4.1). Only `verified` is ever acted on; the other two are never shown as working. */
const SUPPORT: Record<CapabilityState, { label: MessageId; meaning: MessageId }> = {
  verified: {
    label: "Verified",
    meaning: "OAH has evidence that this works with this agent, and uses it. Finding the agent on this computer is that evidence for Detect install.",
  },
  unknown: {
    label: "Not verified",
    meaning: "OAH has no such evidence yet. It does not act on it and does not claim that it works.",
  },
  none: { label: "Not supported", meaning: "OAH does not use this with this agent." },
};

/**
 * A capability's state for this agent on this computer. It is core's recorded state, with one addition: an agent
 * this check actually found has shown that detecting it works here, whatever the record says. Nothing else is
 * raised: a sign-in, a model or a hook is never called verified because the agent's command exists.
 */
function stateHere(agent: AgentStatusDto, key: keyof Capabilities): CapabilityState {
  return key === "detect" && agent.installed ? "verified" : agent.capabilities[key];
}

/** OpenCode's saved provider connections in a few words. They are saved settings, never a live sign-in. */
function savedConnections(opencode: NonNullable<AgentStatusDto["opencode"]>, t: Translate): string {
  if (!opencode.checked) return t("Saved connections: on request");
  if (opencode.saved_connections === null) return t("Saved connections could not be read");
  return opencode.saved_connections === 1
    ? t("1 saved connection, not a live sign-in")
    : t("{count} saved connections, not a live sign-in", { count: opencode.saved_connections });
}

/**
 * What this check found on this computer for one capability, from the status core returned and nothing else.
 * `null` means the check does not look at that capability.
 */
function evidence(agent: AgentStatusDto, key: keyof Capabilities, t: Translate): ReactNode {
  switch (key) {
    case "detect":
      if (!agent.installed) return t("Not found");
      return agent.version
        ? rich(t("Found: {version}"), { version: <span translate="no">{agent.version}</span> })
        : t("Found");
    case "sign_in":
      if (!agent.installed) return null;
      if (agent.sign_in === "signed-in") return t("Signed in");
      if (agent.sign_in === "signed-out") return t("Not signed in");
      return agent.opencode ? savedConnections(agent.opencode, t) : t("No live result");
    case "model_read":
      if (!agent.installed || !agent.opencode) return null;
      if (!agent.opencode.checked) return t("On request");
      return agent.opencode.default_model
        ? <code translate="no">{agent.opencode.default_model}</code>
        : t("No default model reported");
    default:
      return null;
  }
}

/** A check time in the reader's own date and time. A value that is not a date is shown as it came. */
function localTime(value: string, locale: Locale): string {
  const at = new Date(value);
  if (Number.isNaN(at.getTime())) return value;
  return new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" }).format(at);
}

function StatusWords({ status, className }: { status: AgentStatus; className: string }) {
  const t = useT();
  const { symbol, label, tone } = STATUS[status];
  return (
    <span className={`${className} mark-${tone}`} data-status={status}>
      <span className="sign-in-mark" aria-hidden="true">
        {symbol}
      </span>
      <span className="status-words">{t(label)}</span>
    </span>
  );
}

function isHttpsUrl(url: string): boolean {
  try {
    const parsed = new URL(url);
    return parsed.protocol === "https:" && parsed.username === "" && parsed.password === "";
  } catch {
    return false;
  }
}

function hasModifier(event: { metaKey: boolean; ctrlKey: boolean; shiftKey: boolean; altKey: boolean }): boolean {
  return event.metaKey || event.ctrlKey || event.shiftKey || event.altKey;
}

/**
 * Official install link (M1-S2 PACKET §9, AC1). Rendered as an ordinary link without `target="_blank"` so activation
 * goes through Tauri's native `on_navigation` policy, which checks the seven canonical catalog URLs, delegates the
 * click to the OS default browser, and cancels webview navigation so OAH stays on the current view. Modified clicks,
 * middle-clicks, and modified Enter are normalized onto the same single-window activation path so the webview does not
 * swallow them as denied popups or downloads.
 */
function InstallUrl({ name, url }: { name: string; url: string }) {
  const t = useT();
  if (!isHttpsUrl(url)) {
    return <span className="install-url" translate="no">{url}</span>;
  }
  return (
    <a
      className="install-url"
      href={url}
      rel="noopener noreferrer"
      translate="no"
      aria-label={t("Install {name} ({url}) — opens in your browser", { name, url })}
      title={t("Open {name} install page in your browser", { name })}
      onClick={(event) => {
        if (hasModifier(event)) {
          event.preventDefault();
          event.currentTarget.click();
        }
      }}
      onAuxClick={(event) => {
        if (event.button === 1) {
          event.preventDefault();
          event.currentTarget.click();
        }
      }}
      onKeyDown={(event) => {
        if (event.key === "Enter" && hasModifier(event)) {
          event.preventDefault();
          event.currentTarget.click();
        }
      }}
    >
      {url}
    </a>
  );
}

export interface RosterProps {
  agents: AgentsLoad;
  checking: boolean;
  /** The agent whose detail is shown; `null` for the whole list. Only meaningful while the Agents page is open. */
  selected: string | null | undefined;
  onOpen: (agent: string | null) => void;
  onReload: () => void;
}

function RosterBody({ agents, checking, selected, onOpen, onReload }: RosterProps) {
  const t = useT();
  const installedTitle = useId();
  if (agents.status === "loading") return <p className="roster-note">{t("Loading agents…")}</p>;
  if (agents.status === "error") {
    return (
      <div className="roster-note roster-error">
        <span>
          {agents.error.code}: {agents.error.message}
        </span>
        <button type="button" onClick={onReload}>
          {t("Reload agents")}
        </button>
      </div>
    );
  }
  if (agents.value.length === 0) {
    return <p className="roster-note">{checking ? t("Checking agents…") : t("No agent check has run yet.")}</p>;
  }
  const installed = agents.value.filter((agent) => agent.installed);
  const missing = agents.value.filter((agent) => !agent.installed);
  return (
    <>
      {installed.length > 0 ? (
        <>
          <p className="roster-heading" id={installedTitle}>
            {t("Installed ({count})", { count: installed.length })}
          </p>
          <ul className="roster-list" aria-labelledby={installedTitle}>
            {installed.map((agent) => (
              <li key={agent.id}>
                <button
                  type="button"
                  className={selected === agent.id ? "rail-item roster-item active" : "rail-item roster-item"}
                  aria-current={selected === agent.id ? "page" : undefined}
                  data-agent={agent.id}
                  onClick={() => onOpen(agent.id)}
                >
                  <span className="roster-name" translate="no">{agent.name}</span>
                  <StatusWords status={agent.status} className="roster-status" />
                </button>
              </li>
            ))}
          </ul>
        </>
      ) : (
        <p className="roster-note">{t("No supported agent is installed.")}</p>
      )}
      {missing.length > 0 ? (
        <details className="not-installed">
          <summary>{t("Not installed ({count})", { count: missing.length })}</summary>
          <ul>
            {missing.map((agent) => (
              <li key={agent.id}>
                <span className="not-installed-name">
                  <span translate="no">{agent.name}</span>
                  {agent.status !== "missing" ? <span className="muted"> · {t(STATUS[agent.status].label)}</span> : null}
                </span>
                <InstallUrl name={agent.name} url={agent.install_url} />
              </li>
            ))}
          </ul>
        </details>
      ) : null}
    </>
  );
}

export function AgentRoster(props: RosterProps) {
  const t = useT();
  const active = props.selected === null;
  return (
    <section className="roster" aria-label={t("Agents")}>
      <button
        type="button"
        className={active ? "rail-item active" : "rail-item"}
        aria-current={active ? "page" : undefined}
        data-page="agents"
        onClick={() => props.onOpen(null)}
      >
        {t("Agents")}{props.checking ? <span className="muted"> · {t("checking")}</span> : null}
      </button>
      <RosterBody {...props} />
    </section>
  );
}

/** The sign-in sentence of the detail. A sign-in is stated only from a live result; nothing else stands in for one. */
function signInText(agent: AgentStatusDto, t: Translate): string {
  if (!agent.installed) return t("Not checked: the agent is not installed.");
  switch (agent.sign_in) {
    case "signed-in":
      return t("Signed in. A live check on this computer confirmed it.");
    case "signed-out":
      return t("Not signed in. A live check on this computer found no sign-in.");
    case "unknown":
      return agent.capabilities.sign_in === "verified"
        ? t("Not confirmed. The live check gave no result this time.")
        : t("OAH cannot check sign-in for {name}. It is installed; whether it is signed in shows when you run it.", { name: agent.name });
  }
}

function savedConnectionsText(opencode: NonNullable<AgentStatusDto["opencode"]>, t: Translate): string {
  if (!opencode.checked) return t("Not read yet. Check OpenCode details reads them.");
  const saved = opencode.saved_connections;
  if (saved === null) return t("Saved provider connections could not be read. Use /connect in OpenCode to check.");
  if (saved === 0) return t("No saved provider connections. OpenCode can also use local models or credentials from the environment.");
  return saved === 1
    ? t("1 saved provider connection. It is a saved setting, not a live sign-in.")
    : t("{count} saved provider connections. They are saved settings, not a live sign-in.", { count: saved });
}

function CapabilityTable({ agent }: { agent: AgentStatusDto }) {
  const t = useT();
  return (
    <>
      <table className="capabilities">
        <caption className="visually-hidden">{t("What OAH can do with {name}", { name: agent.name })}</caption>
        <thead>
          <tr>
            <th scope="col">{t("Capability")}</th>
            <th scope="col">{t("OAH support")}</th>
            <th scope="col">{t("On this computer")}</th>
          </tr>
        </thead>
        <tbody>
          {CAPABILITIES.map(({ key, label, meaning }) => {
            const state = stateHere(agent, key);
            const found = evidence(agent, key, t);
            return (
              <tr key={key} data-capability={key} data-state={state} data-recorded={agent.capabilities[key]}>
                <th scope="row">
                  <span className="capability-name">{t(label)}</span>
                  <span className="capability-meaning">{t(meaning)}</span>
                </th>
                <td className={`capability-${state}`}>{t(SUPPORT[state].label)}</td>
                <td className="capability-evidence">
                  {found ?? (
                    <>
                      <span aria-hidden="true">—</span>
                      <span className="visually-hidden">{t("Not part of this check")}</span>
                    </>
                  )}
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
      <dl className="capability-legend">
        {(["verified", "unknown", "none"] as const).map((state) => (
          <div key={state}>
            <dt className={`capability-${state}`}>{t(SUPPORT[state].label)}</dt>
            <dd>{t(SUPPORT[state].meaning)}</dd>
          </div>
        ))}
        <div>
          <dt aria-hidden="true">—</dt>
          <dd>{t("This check does not look at it. Nothing is assumed.")}</dd>
        </div>
      </dl>
    </>
  );
}

function AgentDetail({ agent, single, checking, onCheckOpenCode, onViewSkills }: {
  agent: AgentStatusDto;
  /** Whether this is the only agent on the page; then its capability table starts open. */
  single: boolean;
  checking: boolean;
  onCheckOpenCode: () => void;
  onViewSkills: (id: AgentId) => void;
}) {
  const { locale, t } = useI18n();
  const installTitle = useId();
  const signInTitle = useId();
  const verified = CAPABILITIES.filter(({ key }) => stateHere(agent, key) === "verified").length;
  return (
    <article className="agent-card" aria-labelledby={`agent-${agent.id}`} data-agent={agent.id}>
      <header className="agent-card-head">
        <h2 id={`agent-${agent.id}`} translate="no">{agent.name}</h2>
        <span className="agent-chips">
          <span className="chip agent-install" data-installed={agent.installed ? "yes" : "no"}>
            {agent.installed ? t("Installed") : t("Not installed")}
          </span>
          {agent.status !== "missing" ? <StatusWords status={agent.status} className={`agent-status status-${agent.status}`} /> : null}
        </span>
      </header>
      <div className="agent-fact-groups">
        <section aria-labelledby={installTitle}>
          <h3 id={installTitle}>{t("Installation")}</h3>
          <dl className="agent-facts">
            <dt>{t("Status")}</dt>
            <dd>{agent.installed ? t("Found on this computer.") : t("Not found on this computer.")}</dd>
            <dt>{t("Version")}</dt>
            <dd translate="no">{agent.version ?? (agent.installed ? t("Not reported") : "—")}</dd>
            <dt>{t("Found at")}</dt>
            <dd translate="no">{agent.source ?? "—"}</dd>
            <dt>{t("Kind")}</dt>
            <dd>{agent.kind === "ide" ? t("App (IDE)") : t("Command-line tool")}</dd>
            <dt>{t("Checked")}</dt>
            <dd>
              <time dateTime={agent.checked_at} title={agent.checked_at}>{localTime(agent.checked_at, locale)}</time>
            </dd>
            {agent.installed ? null : (
              <>
                <dt>{t("Install page")}</dt>
                <dd>
                  <InstallUrl name={agent.name} url={agent.install_url} />
                </dd>
              </>
            )}
          </dl>
        </section>
        <section aria-labelledby={signInTitle}>
          <h3 id={signInTitle}>{t("Sign-in")}</h3>
          <dl className="agent-facts">
            <dt>{t("Status")}</dt>
            <dd data-fact="sign-in">{signInText(agent, t)}</dd>
            <dt>{t("How to sign in")}</dt>
            <dd>{agent.login_hint.is_command ? <code translate="no">{agent.login_hint.text}</code> : <CoreText text={agent.login_hint.text} />}</dd>
            {agent.opencode ? (
              <>
                <dt>{t("Saved connections")}</dt>
                <dd data-fact="saved-connections">{savedConnectionsText(agent.opencode, t)}</dd>
              </>
            ) : null}
            {agent.opencode?.checked ? (
              <>
                <dt>{t("Default model")}</dt>
                <dd>
                  {agent.opencode.default_model
                    ? <code translate="no">{agent.opencode.default_model}</code>
                    : t("OpenCode did not report a default model.")}
                </dd>
              </>
            ) : null}
          </dl>
          {agent.opencode ? (
            <div className="agent-check">
              <button type="button" onClick={onCheckOpenCode} disabled={checking} aria-describedby="opencode-check-help">
                {t("Check OpenCode details")}
              </button>
              <p id="opencode-check-help" className="muted">{t("This check may start OpenCode’s background service.")}</p>
            </div>
          ) : null}
        </section>
      </div>
      <dl className="agent-facts">
        <dt>{t("Can take a section")}</dt>
        <dd>{agent.can_take_section ? t("Yes") : t("No (skills and rules only)")}</dd>
        {agent.installed && agent.id === "opencode" ? (
          <>
            <dt>{t("Skills")}</dt>
            <dd>
              <button type="button" className="link-button" aria-label={t("View {name} installed skills", { name: agent.name })}
                onClick={() => onViewSkills(agent.id)}>
                {t("View installed skills")}
              </button>
            </dd>
          </>
        ) : null}
      </dl>
      {agent.problem ? (
        <div className="agent-problem">
          <strong translate="no">{agent.problem.code}</strong>
          <p>{agent.problem.message}</p>
          {agent.problem.hint ? <p className="muted">{agent.problem.hint}</p> : null}
        </div>
      ) : null}
      <details className="capability-details" open={single}>
        <summary>
          {t("What OAH can do with {name}: {verified} of {total} verified", {
            name: agent.name,
            verified,
            total: CAPABILITIES.length,
          })}
        </summary>
        <CapabilityTable agent={agent} />
      </details>
    </article>
  );
}

function CheckBar({ check, onCancel }: { check: AgentCheck; onCancel: (id: string) => void }) {
  const t = useT();
  const progress = check.progress;
  const text = !progress
    ? t("Checking agents…")
    : progress.total === null
      ? t("Checking agents ({phase}) {done}", { phase: progress.phase, done: progress.done })
      : t("Checking agents ({phase}) {done} / {total}", { phase: progress.phase, done: progress.done, total: progress.total });
  return (
    <div className="task-bar" role="status" aria-label={t("Agent check")}>
      <span>{text}</span>
      <button type="button" disabled={check.id === null} onClick={() => check.id && onCancel(check.id)}>
        {t("Cancel check")}
      </button>
    </div>
  );
}

export interface AgentsViewProps {
  agents: AgentsLoad;
  check: AgentCheck | null;
  checking: boolean;
  selected: string | null;
  onRescan: () => void;
  onCheckOpenCode: () => void;
  onCancel: (id: string) => void;
  onShowAll: () => void;
  onReload: () => void;
  onViewSkills: (id: AgentId) => void;
}

export function AgentsView({ agents, check, checking, selected, onRescan, onCheckOpenCode, onCancel, onShowAll, onReload, onViewSkills }: AgentsViewProps) {
  const t = useT();
  const ownCheckRunning = check?.state === "running";
  const list = agents.status === "ready" ? agents.value : [];
  const shown = selected === null ? list : list.filter((agent) => agent.id === selected);
  return (
    <section className="page agents-page" aria-labelledby="page-title">
      <div className="agents-head">
        <h1 id="page-title">{t("Agents")}</h1>
        <button type="button" onClick={onRescan} disabled={ownCheckRunning}>
          {t("↻ Rescan agents")}
        </button>
      </div>
      <p className="muted">
        {t("OAH checks installation and sign-in separately. It finds each agent on this computer, and asks an agent whether it is signed in only where OAH has a verified way to ask. An agent can be installed while its sign-in stays unknown. OpenCode details are read on request.")}
      </p>
      {check && ownCheckRunning ? <CheckBar check={check} onCancel={onCancel} /> : null}
      {agents.status === "loading" ? <p className="agents-note">{t("Loading agents…")}</p> : null}
      {agents.status === "error" ? (
        <div className="agent-problem">
          <strong translate="no">{agents.error.code}</strong>
          <p>{agents.error.message}</p>
          {agents.error.hint ? <p className="muted">{agents.error.hint}</p> : null}
          <button type="button" onClick={onReload}>
            {t("Reload agents")}
          </button>
        </div>
      ) : null}
      {agents.status === "ready" && list.length === 0 ? (
        <p className="agents-note">{checking ? t("Checking agents…") : t("No agent check has run yet. Use Rescan agents.")}</p>
      ) : null}
      {selected !== null && agents.status === "ready" && list.length > 0 ? (
        <button type="button" className="link-button" data-all-agents onClick={onShowAll}>
          {t("← All agents")}
        </button>
      ) : null}
      {selected !== null && agents.status === "ready" && list.length > 0 && shown.length === 0 ? (
        <p className="agents-note">{t("This agent has not been checked.")}</p>
      ) : null}
      {shown.map((agent) => (
        <AgentDetail key={agent.id} agent={agent} single={selected !== null} checking={ownCheckRunning}
          onCheckOpenCode={onCheckOpenCode} onViewSkills={onViewSkills} />
      ))}
    </section>
  );
}
