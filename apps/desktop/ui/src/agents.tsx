// 한국어: 레일 에이전트 목록(설치됨·접힌 미설치 묶음)과 에이전트 화면. 설치와 로그인을 따로 보이고, OAH 지원(코어 기록)과 이 컴퓨터에서 요청해 확인한 결과를 나눠 보인다. 설치·업데이트는 사람이 누를 때만 요청한다.
import { useId, type ReactNode } from "react";
import { AgentMark } from "./brand";
import { Icon, type IconName } from "./icons";
import type {
  AgentId,
  AgentStatus,
  AgentStatusDto,
  Capabilities,
  CapabilityCheckReason,
  CapabilityCheckState,
  CapabilityState,
} from "./contract";
import { CoreText, rich, useI18n, useT, type Locale, type MessageId, type Translate } from "./i18n";
import type { Transport } from "./transport/types";
import type { AgentCheck, AgentsLoad } from "./useAgents";
import { AgentMaintenance } from "./agentMaintenance";
import {
  CAPABILITY_KEYS,
  nextAction,
  rowAnswer,
  runCapabilityChecks,
  useAgentWork,
  type AgentWork,
  type AgentWorkStore,
  type NextAction,
  type RowCheck,
  useAutomaticChecks,
} from "./agentWork";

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

/**
 * What the OAH support column says: core's three states (§4.1), or a passed check on this computer of a capability
 * core has no record for. Only core's `verified` is ever acted on; a check here is never shown as proof that OAH
 * can change anything.
 */
type SupportState = CapabilityState | "confirmed-here";

const SUPPORT: Record<SupportState, { label: MessageId; meaning: MessageId }> = {
  verified: {
    label: "Verified",
    meaning: "OAH has evidence that this works with this agent, and uses it. Finding the agent on this computer is that evidence for Detect install.",
  },
  unknown: {
    label: "Not verified",
    meaning: "OAH has no such evidence yet. It does not act on it and does not claim that it works.",
  },
  none: { label: "Not supported", meaning: "OAH does not use this with this agent." },
  "confirmed-here": {
    label: "Confirmed on this computer",
    meaning: "A read-only check on this computer confirmed a readable file or setting, valid settings, or a listed command.",
  },
};

/**
 * A capability's state for this agent on this computer. It is core's recorded state, with two additions: an agent
 * this check actually found has shown that detecting it works here, whatever the record says; and a capability core
 * has no record for, whose latest check here passed, is confirmed on this computer. Nothing is called verified
 * because the agent's command exists, and a check that read something is never shown as a change that works.
 */
function stateHere(agent: AgentStatusDto, work: AgentWork, key: keyof Capabilities): SupportState {
  if (key === "detect" && agent.installed) return "verified";
  const recorded = agent.capabilities[key];
  if (recorded !== "unknown") return recorded;
  const answer = rowAnswer(agent, work, key);
  return answer?.status === "answered" && answer.result.state === "verified" ? "confirmed-here" : recorded;
}

/** What kind of evidence a passed check is. None of them is a change made and seen to work. */
const PROOF: Partial<Record<CapabilityCheckReason, MessageId>> = {
  "links-healthy": "Local read",
  "settings-verified": "Local read",
  "model-settings-valid": "Valid settings",
  "update-command-found": "Recognised command",
};

/** OpenCode's provider connections in a few words. Provider credentials and environment connections are not a live sign-in. */
function providerConnections(opencode: NonNullable<AgentStatusDto["opencode"]>, t: Translate): string {
  if (opencode.saved_connections !== null) {
    if (opencode.saved_connections === 0) return t("No provider connections");
    return opencode.saved_connections === 1
      ? t("1 provider connection, not a live sign-in")
      : t("{count} provider connections, not a live sign-in", { count: opencode.saved_connections });
  }
  if (!opencode.checked) return t("Provider connections: check on request");
  return t("Provider connections could not be read");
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
      if (agent.id === "gemini") {
        if (agent.sign_in === "signed-in") return t("Business / Workspace signed in");
        if (agent.sign_in === "signed-out") return t("Signed out");
        return t("Unverifiable");
      }
      if (agent.sign_in === "signed-in") return t("Signed in");
      if (agent.sign_in === "signed-out") return t("Not signed in");
      return agent.opencode ? providerConnections(agent.opencode, t) : t("No live result");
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

/** An on-demand check's outcome in words; the tone only repeats them. An unavailable route is not a failure of this computer. */
const CHECK_STATE: Record<CapabilityCheckState, { label: MessageId; tone: string }> = {
  verified: { label: "Check passed", tone: "good" },
  failed: { label: "Check did not pass", tone: "bad" },
  unavailable: { label: "Cannot be checked here", tone: "neutral" },
};

/** Core's reason for a check result. Settings and link reasons speak only of what the check read. */
const CHECK_REASON: Record<CapabilityCheckReason, MessageId> = {
  installed: "The agent was found on this computer.",
  "not-installed": "The agent was not found on this computer.",
  "detection-failed": "Looking for the agent did not finish.",
  "signed-in": "The agent's own status check reports a sign-in.",
  "workspace-signed-in": "A Google Workspace or Business session is confirmed for Gemini CLI.",
  "signed-out": "The agent's own status check reports no sign-in.",
  "sign-in-failed": "The sign-in check did not finish.",
  "sign-in-unconfirmed": "The agent gave no clear answer about its sign-in.",
  "sign-in-unverifiable": "Sign-in could not be verified as a Google Workspace or Business session (for example, a personal consumer account or API key only).",
  "auth-method-configured": "A sign-in method is set in the agent's settings. That alone is not a live sign-in.",
  "saved-connections": "Provider connections were found. Provider credentials or environment connections are not a live sign-in.",
  "no-saved-connections": "No provider connections were found.",
  "links-healthy": "The checked links contain a skill file.",
  "broken-links": "Some linked skills are missing their skill file.",
  "no-links": "No skill links were found to check.",
  "settings-verified": "The settings that were checked could be read and are valid.",
  "model-settings-valid": "OAH checked the settings needed to prepare a model change.",
  "model-settings-access-unverified": "OAH could not verify that the settings file's access protection can be preserved.",
  "update-command-found": "This version lists a plug-in update command.",
  "pack-check-failed": "The agent did not finish checking the plug-in command.",
  "no-configuration": "The setting for this feature was not found.",
  "invalid-configuration": "The agent's settings file could not be understood.",
  "read-failed": "The agent's files could not be read.",
  "discovery-unavailable": "This agent offers no safe way to read this.",
  "operation-unverifiable": "This cannot be checked without changing the agent or running it.",
  unsupported: "OAH does not support this with this agent.",
};

const TASK_BUSY = "OAH_TASK_BUSY";

function checkReasonText(reason: CapabilityCheckReason, t: Translate, agent?: AgentStatusDto, failedSignIn = false): string {
  if (reason === "saved-connections" && agent?.opencode && agent.opencode.saved_connections !== null && agent.opencode.saved_connections > 0) {
    return agent.opencode.saved_connections === 1
      ? t("1 provider connection was found. Provider credentials or environment connections are not a live sign-in.")
      : t("{count} provider connections were found. Provider credentials or environment connections are not a live sign-in.", {
        count: agent.opencode.saved_connections,
      });
  }
  // OpenCode's sign-in row reads its provider connections: a failed check of it means they could not be read, whatever
  // the reason code, as its badge says.
  if ((reason === "sign-in-failed" || failedSignIn) && agent?.opencode) {
    return t("Provider connections could not be read.");
  }
  const message = CHECK_REASON[reason];
  return message ? t(message) : "";
}

/** One row's check in words, or `null` when no check has looked at it. A passed check also says what kind of evidence it is. */
function rowCheckText(check: RowCheck, t: Translate, agent?: AgentStatusDto, row?: keyof Capabilities): {
  tone: string; text: ReactNode; state?: string; reason?: string; proof?: string;
} {
  switch (check.status) {
    case "running":
      return { tone: "neutral", text: t("Checking…") };
    case "answered": {
      const { label, tone } = CHECK_STATE[check.result.state];
      const reason = checkReasonText(check.result.reason, t, agent, row === "sign_in" && check.result.state === "failed");
      const proof = check.result.state === "verified" ? PROOF[check.result.reason] : undefined;
      const words = [`${t(label)}.`, reason];
      if (proof) words.push(`${t(proof)}.`);
      return {
        tone,
        text: words.filter(Boolean).join(" "),
        state: check.result.state,
        reason: check.result.reason,
        proof: proof ? check.result.reason : undefined,
      };
    }
    case "no-result":
      return { tone: "neutral", text: t("The check finished without a result for this row.") };
    case "cancelled":
      return { tone: "neutral", text: t("The check was cancelled.") };
    case "error":
      return check.error.code === TASK_BUSY
        ? { tone: "neutral", text: t("Another agent check is running. Try again when it ends.") }
        : { tone: "bad", text: rich(t("The check did not finish ({code})."), { code: <span translate="no">{check.error.code}</span> }) };
  }
}

/** What the card's live region says after a check run: the row's own words for one row, a count for several. */
function announcement(agent: AgentStatusDto, work: AgentWork, t: Translate): string {
  const run = work.lastRun;
  if (!run) return "";
  const label = (key: keyof Capabilities) => t(CAPABILITIES.find((row) => row.key === key)!.label);
  if (!run.done) {
    return run.keys.length === 1
      ? t("Checking {capability} for {name}…", { capability: label(run.keys[0]!), name: agent.name })
      : t("Checking {count} capabilities of {name}…", { count: run.keys.length, name: agent.name });
  }
  const checks = run.keys.map((key) => rowAnswer(agent, work, key));
  if (run.keys.length === 1) {
    const check = checks[0];
    if (!check) return "";
    const said = rowCheckText(check, t, agent, run.keys[0]).text;
    return `${label(run.keys[0]!)}: ${typeof said === "string" ? said : t("The check did not finish.")}`;
  }
  const count = (state: string) => checks.filter((check) => check?.status === "answered" && check.result.state === state).length;
  const answered = count("verified") + count("failed") + count("unavailable");
  return t("Checks finished for {name}: {passed} passed, {failed} did not pass, {unavailable} cannot be checked here, {other} without a result.", {
    name: agent.name,
    passed: count("verified"),
    failed: count("failed"),
    unavailable: count("unavailable"),
    other: run.keys.length - answered,
  });
}

/** A check time in the reader's own date and time. A value that is not a date is shown as it came. */
function localTime(value: string, locale: Locale): string {
  const at = new Date(value);
  if (Number.isNaN(at.getTime())) return value;
  return new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" }).format(at);
}

function statusBadge(
  status: AgentStatus,
  opencode: AgentStatusDto["opencode"] | undefined,
  signInReason: CapabilityCheckReason | undefined,
  t: Translate,
  agentId?: AgentId,
): { symbol: string; label: string; tone: string } {
  if (agentId === "gemini") {
    if (status === "ok" || signInReason === "workspace-signed-in") {
      return { symbol: "✓", label: t("Business / Workspace signed in"), tone: "good" };
    }
    if (status === "not-signed-in") {
      return { symbol: "✕", label: t("Signed out"), tone: "bad" };
    }
    if (status === "sign-in-unknown") {
      return { symbol: "?", label: t("Unverifiable"), tone: "neutral" };
    }
  }
  if (status === "sign-in-unknown" && opencode) {
    if (signInReason === "no-saved-connections") {
      return { symbol: "–", label: t("No provider connections"), tone: "neutral" };
    }
    if (signInReason === "sign-in-failed") {
      return { symbol: "!", label: t("Provider connection check failed"), tone: "bad" };
    }
    if (opencode.saved_connections !== null) {
      if (opencode.saved_connections === 0) {
        return { symbol: "–", label: t("No provider connections"), tone: "neutral" };
      }
      return {
        symbol: "•",
        label: opencode.saved_connections === 1
          ? t("1 provider connection")
          : t("{count} provider connections", { count: opencode.saved_connections }),
        tone: "neutral",
      };
    }
    if (opencode.checked) {
      return { symbol: "!", label: t("Provider connection check failed"), tone: "bad" };
    }
    if (signInReason === "saved-connections") {
      return { symbol: "•", label: t("Provider connections found"), tone: "neutral" };
    }
    return { symbol: "?", label: t("Provider connections: check needed"), tone: "neutral" };
  }
  const { symbol, label, tone } = STATUS[status];
  return { symbol, label: t(label), tone };
}

/** The short words the sidebar shows; the full label stays the row's accessible name and tooltip. */
function shortStatus(
  status: AgentStatus,
  opencode: AgentStatusDto["opencode"] | undefined,
  signInReason: CapabilityCheckReason | undefined,
  t: Translate,
  agentId?: AgentId,
): string {
  if (agentId === "gemini") {
    if (status === "ok" || signInReason === "workspace-signed-in") return t("Workspace");
    if (status === "not-signed-in") return t("Signed out");
    if (status === "sign-in-unknown") return t("Unverifiable");
  }
  if (status === "sign-in-unknown" && opencode) {
    if (signInReason === "no-saved-connections") return t("No connections");
    if (signInReason === "sign-in-failed") return t("Check failed");
    if (opencode.saved_connections !== null) {
      return opencode.saved_connections === 0 ? t("No connections") : t("{count} connections", { count: opencode.saved_connections });
    }
    if (opencode.checked) return t("Check failed");
    if (signInReason === "saved-connections") return t("Connections found");
    return t("Check needed");
  }
  if (status === "sign-in-unknown") return t("Unknown");
  if (status === "unsupported-shim") return t("Unsupported");
  return t(STATUS[status].label);
}

const TONE_ICON: Readonly<Record<string, IconName>> = { good: "check", bad: "x", neutral: "ring" };

/** A sidebar row's state: a small icon and short words, with the full label read out and shown on hover. */
function RosterStatus({ status, opencode, signInReason, agentId }: {
  status: AgentStatus;
  opencode?: AgentStatusDto["opencode"];
  signInReason?: CapabilityCheckReason;
  agentId?: AgentId;
}) {
  const t = useT();
  const { label, tone } = statusBadge(status, opencode, signInReason, t, agentId);
  return (
    <span className={`roster-status mark-${tone}`} data-status={status} title={label}>
      <span className="sign-in-mark" aria-hidden="true"><Icon name={TONE_ICON[tone] ?? "ring"} size={13} /></span>
      <span className="status-short" aria-hidden="true">{shortStatus(status, opencode, signInReason, t, agentId)}</span>
      <span className="status-words visually-hidden">{label}</span>
    </span>
  );
}

function StatusWords({
  status,
  opencode,
  signInReason,
  agentId,
  className,
}: {
  status: AgentStatus;
  opencode?: AgentStatusDto["opencode"];
  signInReason?: CapabilityCheckReason;
  agentId?: AgentId;
  className: string;
}) {
  const t = useT();
  const { symbol, label, tone } = statusBadge(status, opencode, signInReason, t, agentId);
  return (
    <span className={`${className} mark-${tone}`} data-status={status}>
      <span className="sign-in-mark" aria-hidden="true">
        {symbol}
      </span>
      <span className="status-words">{label}</span>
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
      aria-label={t("Official download page for {name} ({url}) — opens in your browser", { name, url })}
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
      {t("Official download page")} <span className="install-host">({host(url)})</span>
    </a>
  );
}

/** The site of a link, without the scheme, a leading www. or the path, so a narrow column does not wrap a raw URL. */
function host(url: string): string {
  return new URL(url).hostname.replace(/^www\./, "");
}

export interface RosterProps {
  agents: AgentsLoad;
  checking: boolean;
  /** The agent whose detail is shown; `null` for the whole list. Only meaningful while the Agents page is open. */
  selected: string | null | undefined;
  store: AgentWorkStore;
  onOpen: (agent: string | null) => void;
  onReload: () => void;
}

function RosterInstalledRow({
  agent,
  selected,
  store,
  onOpen,
}: {
  agent: AgentStatusDto;
  selected: string | null | undefined;
  store: AgentWorkStore;
  onOpen: (agent: string | null) => void;
}) {
  const work = useAgentWork(store, agent.id);
  const signInCheck = rowAnswer(agent, work, "sign_in");
  const signInReason = signInReasonOf(agent, signInCheck);
  return (
    <li>
      <button
        type="button"
        className={selected === agent.id ? "rail-item roster-item active" : "rail-item roster-item"}
        aria-current={selected === agent.id ? "page" : undefined}
        data-agent={agent.id}
        onClick={() => onOpen(agent.id)}
      >
        <AgentMark agent={agent.id} size={20} />
        <span className="roster-name" translate="no">{agent.name}</span>
        <RosterStatus status={agent.status} opencode={agent.opencode} signInReason={signInReason} agentId={agent.id} />
      </button>
    </li>
  );
}

function RosterBody({ agents, checking, selected, store, onOpen, onReload }: RosterProps) {
  const t = useT();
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
          <ul className="roster-list" aria-label={t("Installed ({count})", { count: installed.length })}>
            {installed.map((agent) => (
              <RosterInstalledRow key={agent.id} agent={agent} selected={selected} store={store} onOpen={onOpen} />
            ))}
          </ul>
        </>
      ) : (
        <p className="roster-note">{t("No supported agent is installed.")}</p>
      )}
      {/* The group opens by itself when its agent is the one shown, so the current row can be seen. */}
      {missing.length > 0 ? (
        <details className="not-installed" open={missing.some((agent) => agent.id === selected) ? true : undefined}>
          <summary>{t("Not installed ({count})", { count: missing.length })}</summary>
          <ul>
            {missing.map((agent) => (
              <li key={agent.id}>
                <button
                  type="button"
                  className={selected === agent.id ? "rail-item roster-item not-installed-name active" : "rail-item roster-item not-installed-name"}
                  aria-current={selected === agent.id ? "page" : undefined}
                  data-agent={agent.id}
                  onClick={() => onOpen(agent.id)}
                >
                  <AgentMark agent={agent.id} />
                  <span className="roster-name" translate="no">{agent.name}</span>
                  {agent.status !== "missing" ? <span className="roster-status">{t(STATUS[agent.status].label)}</span> : null}
                </button>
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
  const { t, locale } = useI18n();
  const rows = props.agents.status === "ready" ? props.agents.value : [];
  const active = props.selected === null;
  return (
    <section className="roster" aria-label={t("Agents")}>
      <p className="rail-group-title" aria-hidden="true">{t("Agents")}</p>
      <button
        type="button"
        className={active ? "rail-item active" : "rail-item"}
        aria-current={active ? "page" : undefined}
        data-page="agents"
        onClick={() => props.onOpen(null)}
      >
        <Icon name="bot" />
        {locale === "ko" ? t("All agents") : t("Agents")}
        {rows.length > 0 ? <span className="rail-count num">{t("{installed} / {total} installed", { installed: rows.filter((agent) => agent.installed).length, total: rows.length })}</span> : null}
        {props.checking ? <span className="muted"> · {t("checking")}</span> : null}
      </button>
      <RosterBody {...props} />
    </section>
  );
}

/** The sign-in sentence of the detail. A sign-in is stated only from a live result; nothing else stands in for one. */
function signInText(agent: AgentStatusDto, t: Translate): string {
  if (!agent.installed) return t("Not checked: the agent is not installed.");
  if (agent.id === "gemini") {
    switch (agent.sign_in) {
      case "signed-in":
        return t("Business / Workspace signed in. A Google Workspace or Business session was confirmed on this computer.");
      case "signed-out":
        return t("Signed out. No active Gemini CLI credentials were found on this computer.");
      case "unknown":
        return t("Unverifiable. Personal consumer accounts or API keys cannot be confirmed as a Google Workspace / Business session.");
    }
  }
  switch (agent.sign_in) {
    case "signed-in":
      return t("Signed in. A live check on this computer confirmed it.");
    case "signed-out":
      return t("Not signed in. A live check on this computer found no sign-in.");
    case "unknown":
      if (agent.opencode) {
        const connections = agent.opencode.saved_connections;
        if (connections !== null) {
          if (connections === 0) {
            return t("No provider connections found. OpenCode has no live sign-in check, and can also use local models.");
          }
          return connections === 1
            ? t("1 provider connection reported. Provider credentials, environment connections, or a default model are not a live sign-in.")
            : t("{count} provider connections reported. Provider credentials, environment connections, or a default model are not a live sign-in.", {
              count: connections,
            });
        }
        if (!agent.opencode.checked) {
          return t("Provider connections have not been checked yet. OpenCode has no live sign-in check.");
        }
        return t("Provider connections could not be read. Check OpenCode or run /connect in OpenCode.");
      }
      return agent.capabilities.sign_in === "verified"
        ? t("Not confirmed. The live check gave no result this time.")
        : t("No sign-in confirmation for {name} yet.", { name: agent.name });
  }
}

/** The sign-in check's reason; for OpenCode, any failed check of it reads as a provider-connection read that failed. */
function signInReasonOf(agent: AgentStatusDto, check: RowCheck | null): CapabilityCheckReason | undefined {
  if (check?.status !== "answered") return undefined;
  return agent.opencode && check.result.state === "failed" ? "sign-in-failed" : check.result.reason;
}

function providerConnectionsText(
  opencode: NonNullable<AgentStatusDto["opencode"]>,
  signInReason: CapabilityCheckReason | undefined,
  t: Translate,
): string {
  if (signInReason === "no-saved-connections") {
    return t("No provider connections found. Use /connect in OpenCode to add a provider, or use a local model.");
  }
  if (signInReason === "sign-in-failed") {
    return t("Provider connections could not be read. Use /connect in OpenCode to check.");
  }
  const connections = opencode.saved_connections;
  if (connections !== null) {
    if (connections === 0) return t("No provider connections found. Use /connect in OpenCode to add a provider, or use a local model.");
    return connections === 1
      ? t("1 provider connection. Provider credentials or environment connections are not a live sign-in.")
      : t("{count} provider connections. Provider credentials or environment connections are not a live sign-in.", {
        count: connections,
      });
  }
  if (opencode.checked) return t("Provider connections could not be read. Use /connect in OpenCode to check.");
  if (signInReason === "saved-connections") {
    return t("Provider connections were found. Provider credentials or environment connections are not a live sign-in.");
  }
  return t("Not checked yet. Choose Check provider connections to read them.");
}

function openCodeCheckMatches(opencode: NonNullable<AgentStatusDto["opencode"]>, reason: CapabilityCheckReason): boolean {
  if (opencode.saved_connections === null) return opencode.checked && reason === "sign-in-failed";
  if (opencode.saved_connections === 0) return reason === "no-saved-connections";
  return reason === "saved-connections";
}

function signInSummary(agent: AgentStatusDto, signInCheck: RowCheck | null, t: Translate): ReactNode {
  if (!signInCheck) return signInText(agent, t);
  if (signInCheck.status === "answered" && agent.opencode && openCodeCheckMatches(agent.opencode, signInCheck.result.reason)) {
    return signInText(agent, t);
  }
  return rowCheckText(signInCheck, t, agent, "sign_in").text;
}

/** One row's check control and its answer, beside the row. The answer never changes the OAH support column. */
function RowCheckCell({ agent, check, capability, label, busy, onCheck }: {
  agent: AgentStatusDto;
  check: RowCheck | null;
  capability: keyof Capabilities;
  label: string;
  busy: boolean;
  onCheck: () => void;
}) {
  const t = useT();
  const said = check ? rowCheckText(check, t, agent, capability) : null;
  return (
    <div className="capability-check">
      {said ? (
        <span className={`capability-result mark-${said.tone}`} data-result={said.state ?? check?.status} data-reason={said.reason}
          data-proof={said.proof}>
          {said.text}
        </span>
      ) : null}
      <button type="button" className="capability-check-button" aria-disabled={busy ? "true" : undefined}
        aria-label={t("Check {capability} for {name} on this computer", { capability: label, name: agent.name })}
        onClick={() => {
          if (!busy) onCheck();
        }}>
        {check?.status === "answered" || check?.status === "no-result" ? t("Check again") : t("Check")}
      </button>
    </div>
  );
}

function CapabilityTable({ agent, store, transport, primary, onChecked }: {
  agent: AgentStatusDto;
  store: AgentWorkStore;
  transport: Transport;
  /** Whether Check all is the selected card's one prominent action. */
  primary: boolean;
  onChecked: () => void;
}) {
  const t = useT();
  const work = useAgentWork(store, agent.id);
  const busy = work.checkRun !== null;
  const check = (keys: (keyof Capabilities)[]) => void runCapabilityChecks(store, transport, agent.id, keys, onChecked);
  return (
    <>
      <div className="capability-actions">
        <button type="button" className={primary ? "agent-primary" : undefined} aria-disabled={busy ? "true" : undefined}
          data-action="check-all" onClick={() => {
            if (!busy) check([...CAPABILITY_KEYS]);
          }}>
          {t("Check all {count} on this computer", { count: CAPABILITY_KEYS.length })}
        </button>
        <p className="muted">{t("Checks read this computer only. They do not run hooks, change settings or send prompts to a model.")}</p>
        <p className="visually-hidden" role="status" data-announce={agent.id}>{announcement(agent, work, t)}</p>
      </div>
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
            const state = stateHere(agent, work, key);
            const found = evidence(agent, key, t);
            const answer = rowAnswer(agent, work, key);
            return (
              <tr key={key} data-capability={key} data-state={state} data-recorded={agent.capabilities[key]}>
                <th scope="row">
                  <span className="capability-name">{t(label)}</span>
                  <span className="capability-meaning">{t(meaning)}</span>
                </th>
                <td className={`capability-${state}`}>{t(SUPPORT[state].label)}</td>
                <td className="capability-here">
                  {answer === null && <span className="capability-evidence">
                    {found ?? (
                      <>
                        <span aria-hidden="true">—</span>
                        <span className="visually-hidden">{t("Not part of this check")}</span>
                      </>
                    )}
                  </span>}
                  <RowCheckCell agent={agent} check={answer} capability={key} label={t(key === "sign_in" ? "Sign-in" : label)} busy={busy} onCheck={() => check([key])} />
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
      <dl className="capability-legend">
        {(["verified", "confirmed-here", "unknown", "none"] as const).map((state) => (
          <div key={state}>
            <dt className={`capability-${state}`}>{t(SUPPORT[state].label)}</dt>
            <dd>{t(SUPPORT[state].meaning)}</dd>
          </div>
        ))}
        <div>
          <dt aria-hidden="true">—</dt>
          <dd>{t("The agent scan does not look at it. Nothing is assumed; Check looks at it on request.")}</dd>
        </div>
      </dl>
    </>
  );
}

function AgentDetail({ agent, single, checking, store, transport, onCheckOpenCode, onViewSkills, onChecked }: {
  agent: AgentStatusDto;
  /** Whether this is the only agent on the page; then its capability table starts open and it has install and update. */
  single: boolean;
  checking: boolean;
  store: AgentWorkStore;
  transport: Transport;
  onCheckOpenCode: () => void;
  onViewSkills: (id: AgentId) => void;
  onChecked: () => void;
}) {
  const { locale, t } = useI18n();
  const installTitle = useId();
  const signInTitle = useId();
  const openCodeHelpId = useId();
  const work = useAgentWork(store, agent.id);
  const signInCheck = rowAnswer(agent, work, "sign_in");
  const signInReason = signInReasonOf(agent, signInCheck);
  // A selected card puts one action forward; a card among all agents puts none forward.
  const next: NextAction | null = single ? nextAction(agent, work) : null;
  const verified = CAPABILITIES.filter(({ key }) => stateHere(agent, work, key) === "verified").length;
  const confirmedHere = CAPABILITIES.filter(({ key }) => stateHere(agent, work, key) === "confirmed-here").length;
  return (
    <article className="agent-card" aria-labelledby={`agent-${agent.id}`} data-agent={agent.id}>
      <header className="agent-card-head">
        <h2 id={`agent-${agent.id}`} translate="no"><AgentMark agent={agent.id} size={28} />{agent.name}</h2>
        <span className="agent-chips">
          <span className="chip agent-install" data-installed={agent.installed ? "yes" : "no"}>
            {agent.installed ? t("Installed") : t("Not installed")}
          </span>
          {agent.status !== "missing" ? (
            <StatusWords status={agent.status} opencode={agent.opencode} signInReason={signInReason} agentId={agent.id} className={`agent-status status-${agent.status}`} />
          ) : null}
        </span>
      </header>
      {single && next ? <AgentMaintenance agent={agent} store={store} transport={transport} next={next} onChecked={onChecked} /> : null}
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
            <dd data-fact="sign-in">{signInSummary(agent, signInCheck, t)}</dd>
            <dt>{t("How to sign in")}</dt>
            <dd>{agent.login_hint.is_command ? <code translate="no">{agent.login_hint.text}</code> : <CoreText text={agent.login_hint.text} />}</dd>
            {agent.opencode ? (
              <>
                <dt>{t("Provider connections")}</dt>
                <dd data-fact="saved-connections">{providerConnectionsText(agent.opencode, signInReason, t)}</dd>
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
              <button type="button" onClick={onCheckOpenCode} disabled={checking} aria-describedby={openCodeHelpId}>
                {agent.opencode.checked ? t("Check provider connections again") : t("Check provider connections")}
              </button>
              <p id={openCodeHelpId} className="muted">{t("This check may start OpenCode’s background service.")}</p>
            </div>
          ) : single && agent.installed ? (
            <button type="button" disabled={work.checkRun !== null}
              onClick={() => void runCapabilityChecks(store, transport, agent.id, ["sign_in"], onChecked)}>
              {t("Check sign-in on this computer")}
            </button>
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
        <summary data-verified={verified} data-confirmed-here={confirmedHere}>
          {confirmedHere > 0
            ? t("What OAH can do with {name}: {verified} of {total} verified, {local} more confirmed on this computer", {
              name: agent.name,
              verified,
              total: CAPABILITIES.length,
              local: confirmedHere,
            })
            : t("What OAH can do with {name}: {verified} of {total} verified", {
              name: agent.name,
              verified,
              total: CAPABILITIES.length,
            })}
        </summary>
        <CapabilityTable agent={agent} store={store} transport={transport} primary={next === "check-all"} onChecked={onChecked} />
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
  /** The window's store of capability checks and install, update and model answers, per agent. */
  store: AgentWorkStore;
  transport: Transport;
}

export function AgentsView({
  agents, check, checking, selected, onRescan, onCheckOpenCode, onCancel, onShowAll, onReload, onViewSkills, store, transport,
}: AgentsViewProps) {
  const t = useT();
  const ownCheckRunning = check?.state === "running";
  // Checks that only read this computer run by themselves for an agent on screen whose installation the window has no
  // answers for: after the first scan of an app start, after a scan finds another version or place, and after an
  // install or update. A result already listed is kept.
  useAutomaticChecks(store, transport, agents, selected, checking, onReload);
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
      {selected === null ? (
        <p className="muted">{t("Choose an agent to check its capabilities, manage its installation, or choose a model.")}</p>
      ) : null}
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
        <AgentDetail key={agent.id} agent={agent} single={selected !== null} checking={ownCheckRunning} store={store} transport={transport}
          onCheckOpenCode={onCheckOpenCode} onViewSkills={onViewSkills} onChecked={onReload} />
      ))}
    </section>
  );
}
