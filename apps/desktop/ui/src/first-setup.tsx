// 한국어: 첫 설정 2~4단계 화면 — 에이전트와 로그인, 프로젝트 규칙, 준비 결과를 실제 응답과 기존 동작으로 보이고 시안처럼 건너뛰기를 허용한다.
import { useEffect, useState, type ReactNode } from "react";
import { AgentMark } from "./brand";
import type { AgentId, AgentOptionDto, AgentStatusDto, ErrorDto, McpRegisterAction, McpRegistrationDto, ProjectDto, RulesSyncDto, SectionDto, WorkflowDto } from "./contract";
import { CoreText, rich, useI18n, type MessageId, type Translate } from "./i18n";
import { Icon } from "./icons";
import { parseJevReply } from "./jevContract";
import { LeadCard, PageHead, Seal, Track, type SealTone, type TrackStep } from "./page-head";
import { ProjectPreparation, usePreparation } from "./project-setup";
import type { MapRuns } from "./project-impact-map";
import { overallOf, projectNameOf, type ProjectSetup } from "./projectSetup";
import { toErrorDto, type Transport } from "./transport/types";
import type { AgentsLoad } from "./useAgents";
import { stageLabel, stageShortLabel } from "./workflow";

export type SetupStep = "agents" | "rules" | "result";
/** Where a setup step can send the person; each is an existing page. */
export type SetupTarget = "next" | "team-workflow" | "agents" | "wiki" | "impact" | "settings";

type Load<T> = { phase: "loading" } | { phase: "ready"; value: T } | { phase: "error"; error: ErrorDto };

/** The project's stage assignments and rule state, read again whenever `again` changes; an older answer is dropped. */
function useWorkflow(transport: Transport, projectId: string, again: number): Load<WorkflowDto> {
  const key = projectId + ":" + String(again);
  const [state, setState] = useState<{ projectId: string; key: string; load: Load<WorkflowDto> } | null>(null);
  useEffect(() => {
    let live = true;
    // A read again of the same project keeps its last answer on screen until the new one arrives.
    setState((now) => (now && now.projectId === projectId && now.load.phase === "ready" ? now : { projectId, key, load: { phase: "loading" } }));
    transport.sectionsShow({ project_id: projectId, input: {} }).then(
      (value) => { if (live) setState({ projectId, key, load: { phase: "ready", value } }); },
      (raw: unknown) => { if (live) setState({ projectId, key, load: { phase: "error", error: toErrorDto(raw) } }); },
    );
    return () => { live = false; };
  }, [transport, projectId, key]);
  return state && state.projectId === projectId ? state.load : { phase: "loading" };
}

interface AgentState {
  readonly tone: SealTone;
  readonly label: string;
  readonly text: string;
  /** Its stages cannot start until this is resolved. */
  readonly blocked: boolean;
}

/** One agent's state as the last check reported it; nothing is assumed for an agent no check has looked at. */
function agentState(row: AgentStatusDto | undefined, option: AgentOptionDto | undefined, t: Translate): AgentState {
  const installed = row ? row.installed : (option?.installed ?? null);
  const signIn = row?.sign_in ?? option?.sign_in ?? "unknown";
  if (installed === false) {
    return { tone: "fail", label: t("Not installed"), text: t("It is not installed on this computer, so its stages cannot start."), blocked: true };
  }
  if (installed === null) {
    return { tone: "idle", label: t("Not checked yet"), text: t("OAH has not checked this agent on this computer yet."), blocked: false };
  }
  if (signIn === "signed-in") {
    return { tone: "ok", label: t("Signed in"), text: t("Already checked on this computer. No need to sign in again."), blocked: false };
  }
  if (signIn === "signed-out") {
    return { tone: "fail", label: t("Not signed in"), text: t("It is not signed in, so its stages cannot start."), blocked: true };
  }
  const saved = row?.opencode?.saved_connections ?? null;
  if (saved !== null && saved > 0) {
    return {
      tone: "ok",
      label: t("{count} saved connections", { count: saved }),
      text: t("It has {count} saved provider connections. They are saved settings, not a sign-in check.", { count: saved }),
      blocked: false,
    };
  }
  return { tone: "idle", label: t("Sign-in unknown"), text: t("It is installed, but OAH cannot confirm whether it is signed in."), blocked: false };
}

interface Needed {
  readonly id: AgentId;
  readonly name: string;
  readonly roles: readonly string[];
  readonly row: AgentStatusDto | undefined;
  readonly state: AgentState;
}

/** The agents the project's stages name, in stage order, each with the stages it has. */
function neededAgents(sections: readonly SectionDto[], options: readonly AgentOptionDto[], rows: readonly AgentStatusDto[], t: Translate, loose: (text: string) => string): Needed[] {
  const out = new Map<AgentId, { roles: string[] }>();
  for (const section of sections) {
    if (section.agent === null) continue;
    const entry = out.get(section.agent) ?? { roles: [] };
    entry.roles.push(stageShortLabel(section.label, t, loose));
    out.set(section.agent, entry);
  }
  return [...out.entries()].map(([id, entry]) => {
    const row = rows.find((agent) => agent.id === id);
    const option = options.find((agent) => agent.id === id);
    return { id, name: row?.name ?? option?.name ?? id, roles: entry.roles, row, state: agentState(row, option, t) };
  });
}

function LoginCode({ row }: { row: AgentStatusDto | undefined }) {
  const { t, locale } = useI18n();
  const hint = row?.login_hint ?? null;
  if (!hint) return null;
  return (
    <span className="code-line">
      {hint.is_command || locale === "en" ? <code translate="no">{hint.text}</code> : <CoreText text={hint.text} />}
      {hint.is_command ? (
        <button type="button" className="btn" onClick={() => void navigator.clipboard?.writeText(hint.text)}>
          <Icon name="copy" />
          {t("Copy")}
        </button>
      ) : null}
    </span>
  );
}

function RecheckButton({ busy, onRecheck }: { busy: boolean; onRecheck: () => void }) {
  const t = useI18n().t;
  return (
    <button type="button" className="btn" data-setup-recheck disabled={busy} onClick={onRecheck}>
      <Icon name="refresh" />
      {busy ? t("Checking…") : t("Check Again")}
    </button>
  );
}

function LoginLine({ row, busy, onRecheck }: { row: AgentStatusDto | undefined; busy: boolean; onRecheck: () => void }) {
  return (
    <>
      <LoginCode row={row} />
      <RecheckButton busy={busy} onRecheck={onRecheck} />
    </>
  );
}

function ErrorLine({ error, onRetry }: { error: ErrorDto; onRetry?: () => void }) {
  const t = useI18n().t;
  return (
    <div className="box box-fail" role="alert">
      <strong translate="no">{error.code}</strong>
      <p><CoreText text={error.message} /></p>
      {error.hint ? <p className="muted"><CoreText text={error.hint} /></p> : null}
      {onRetry ? <div className="actions"><button type="button" className="btn" onClick={onRetry}>{t("Retry")}</button></div> : null}
    </div>
  );
}

interface Props {
  transport: Transport;
  project: ProjectDto;
  step: SetupStep;
  agents: AgentsLoad;
  checking: boolean;
  setup: ProjectSetup;
  runs: MapRuns;
  onRecheck: (ids: AgentId[]) => void;
  onStep: (step: SetupStep) => void;
  onOpen: (target: SetupTarget) => void;
}

/**
 * First setup after a folder pick, steps 2 to 4 of the design: the agents the stages need and their sign-in, the
 * rule files a sync would write with the current stage assignment, then what preparation did. Each step reads what
 * the project has now; a skipped sign-in or rule sync stays visible as left to do, never as done.
 */
export function FirstSetup({ transport, project, step, agents, checking, setup, runs, onRecheck, onStep, onOpen }: Props) {
  const { t, loose } = useI18n();
  const [again, setAgain] = useState(0);
  const workflow = useWorkflow(transport, project.id, again);
  // Each step reads the assignments and rules as they are now: a change on Team Workflow shows when the person comes back.
  useEffect(() => { setAgain((n) => n + 1); }, [step]);
  const rows = agents.status === "ready" ? agents.value : [];
  const view = workflow.phase === "ready" ? workflow.value : null;
  const needed = view ? neededAgents(view.sections, view.agents, rows, t, loose) : [];
  const blocked = needed.filter((agent) => agent.state.blocked);
  const name = projectNameOf(project);
  const rulesSynced = view ? view.rules.synced && !(view.config_format === "legacy" && view.upgrade_warning) : null;

  const blockedDetail = blocked.length === 1
    ? rich(t("{name} sign-in left"), { name: <span translate="no">{blocked[0]!.name}</span> })
    : t("{count} agents left", { count: blocked.length });
  const steps: TrackStep[] = [
    { key: "project", label: t("Pick a project"), detail: <span translate="no">{name}</span>, state: "done" },
    step === "agents"
      ? { key: "agents", label: t("Agents and sign-in"), detail: t("Check only what is needed"), state: "current" }
      : blocked.length > 0 && step === "result"
        ? { key: "agents", label: t("Agents and sign-in"), detail: blockedDetail, state: "blocked" }
        : { key: "agents", label: t("Agents and sign-in"), detail: t("Check only what is needed"), state: "done" },
    step === "rules"
      ? { key: "rules", label: t("Project rules"), detail: t("Rule files and stage assignment"), state: "current" }
      : step === "agents"
        ? { key: "rules", label: t("Project rules"), detail: t("Rule files and stage assignment"), state: "todo" }
        : rulesSynced
          ? { key: "rules", label: t("Project rules"), detail: t("Synced"), state: "done" }
          : { key: "rules", label: t("Project rules"), detail: t("Not applied"), state: "blocked" },
    { key: "result", label: t("Preparation result"), detail: t("Wiki and Impact Map"), state: step === "result" ? "current" : "todo" },
  ];
  const track = <Track steps={steps} label={t("First setup steps")} />;
  const reload = () => setAgain((n) => n + 1);

  if (step === "agents") {
    return (
      <div className="first-setup" data-setup-step="agents">
        <PageHead title={t("Check the agents this project uses")}
          lede={t("Different agents take implementation and review. Agents already checked are used as they are; only what blocks needs fixing.")} />
        {track}
        <section className="sect" aria-labelledby="setup-need">
          <h2 id="setup-need">{t("Agents this project needs")}</h2>
          {workflow.phase === "loading" ? <p className="muted">{t("Reading the stage assignments…")}</p> : null}
          {workflow.phase === "error" ? <ErrorLine error={workflow.error} onRetry={reload} /> : null}
          {view && needed.length === 0 ? <p className="muted">{t("No stage has an agent yet. Choose them on Team Workflow.")}</p> : null}
          {needed.length > 0 ? (
            <ul className="ledger agents">
              {needed.map((agent) => (
                <li key={agent.id} data-setup-agent={agent.id} data-state={agent.state.tone}>
                  <AgentMark agent={agent.id} size={30} />
                  <div className="what">
                    <strong translate="no">{agent.name}</strong>{" "}
                    <span className="chip">{agent.roles.join(" · ")}</span>
                    <p>{agent.state.text}</p>
                  </div>
                  <div className="side">
                    <Seal tone={agent.state.tone}>{agent.state.label}</Seal>
                    <button type="button" className="more" onClick={() => onOpen("agents")}>
                      {t("Details")}
                      <Icon name="right" size={14} />
                    </button>
                  </div>
                  {agent.state.blocked ? (
                    <div className="sub">
                      <div className="box box-warn">
                        <strong>{agent.row?.installed === false ? t("Install it, then check again") : t("Sign in from a terminal, then check again")}</strong>
                        {agent.row?.login_hint ? <p><LoginCode row={agent.row} /></p> : null}
                        <div className="actions">
                          <RecheckButton busy={checking} onRecheck={() => onRecheck([agent.id])} />
                          <button type="button" className="btn" onClick={() => onOpen("team-workflow")}>
                            {t("Give its stages to another agent")}
                          </button>
                        </div>
                      </div>
                    </div>
                  ) : null}
                </li>
              ))}
            </ul>
          ) : null}
        </section>
        <OtherAgents rows={rows} needed={needed} agents={agents} />
        <div className="actions setup-actions">
          <button type="button" className="btn btn-primary" data-setup-next onClick={() => onStep("rules")}>
            {t("Next: Project Rules")}
          </button>
          {blocked.length > 0 ? (
            <button type="button" className="btn" data-setup-skip onClick={() => onStep("rules")}>
              {blocked.length === 1
                ? rich(t("Sign in to {name} later"), { name: <span translate="no">{blocked[0]!.name}</span> })
                : t("Sign in later")}
            </button>
          ) : null}
          <button type="button" className="more" onClick={() => onOpen("agents")}>
            {t("See all on the Agents page")}
            <Icon name="right" size={14} />
          </button>
        </div>
      </div>
    );
  }

  if (step === "rules") {
    return (
      <div className="first-setup" data-setup-step="rules">
        <PageHead title={t("Apply the project rules?")}
          lede={t("OAH writes rule files so that agents work in the same order, and saves which agent takes each stage. Nothing is saved before you apply.")} />
        {track}
        {workflow.phase === "loading" ? <p className="muted">{t("Reading the rules and stage assignments…")}</p> : null}
        {workflow.phase === "error" ? <ErrorLine error={workflow.error} onRetry={reload} /> : null}
        {view ? <RulesStep transport={transport} projectId={project.id} view={view} rows={rows} onDone={() => onStep("result")} onOpen={onOpen} reload={reload} /> : (
          <div className="actions setup-actions">
            <button type="button" className="btn btn-quiet" data-setup-later onClick={() => onStep("result")}>{t("Later")}</button>
          </div>
        )}
      </div>
    );
  }

  return (
    <ResultStep transport={transport} project={project} track={track} view={view} workflow={workflow} blocked={blocked}
      checking={checking} setup={setup} runs={runs} onRecheck={onRecheck} onStep={onStep} onOpen={onOpen} />
  );
}

function OtherAgents({ rows, needed, agents }: { rows: readonly AgentStatusDto[]; needed: readonly Needed[]; agents: AgentsLoad }) {
  const { t } = useI18n();
  const others = rows.filter((row) => row.installed && !needed.some((agent) => agent.id === row.id));
  if (agents.status === "loading") return <p className="muted">{t("Checking agents…")}</p>;
  if (agents.status === "error") return <ErrorLine error={agents.error} />;
  if (others.length === 0) return null;
  return (
    <section className="sect" aria-labelledby="setup-other">
      <h2 id="setup-other">{t("Other agents found")}</h2>
      <p>{t("They do not need a stage. Assign them on Team Workflow when you need them.")}</p>
      <ul className="ledger agents">
        {others.map((row) => {
          const state = agentState(row, undefined, t);
          return (
            <li key={row.id} data-setup-other={row.id}>
              <AgentMark agent={row.id} size={30} />
              <div className="what">
                <strong translate="no">{row.name}</strong>
                <p>{state.text}</p>
              </div>
              <div className="side">
                <Seal tone={state.tone}>{state.label}</Seal>
              </div>
            </li>
          );
        })}
      </ul>
    </section>
  );
}

const WRITE_LABEL: Partial<Record<string, MessageId>> = {
  create: "Will create",
  update: "Will update",
  append: "Will update",
  "replace-block": "Will update",
  keep: "Kept as it was",
};

const MCP_ACTION_LABEL: Record<McpRegisterAction, MessageId> = {
  created: "Created",
  updated: "Updated",
  already_configured: "Already configured",
  failed: "Failed",
};

const MCP_ACTION_TONE: Record<McpRegisterAction, SealTone> = {
  created: "ok",
  updated: "ok",
  already_configured: "idle",
  failed: "fail",
};

function RulesStep({ transport, projectId, view, rows, onDone, onOpen, reload }: {
  transport: Transport;
  projectId: string;
  view: WorkflowDto;
  rows: readonly AgentStatusDto[];
  onDone: () => void;
  onOpen: (target: SetupTarget) => void;
  reload: () => void;
}) {
  const { t, loose } = useI18n();
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState<ErrorDto | null>(null);
  const [mcpResult, setMcpResult] = useState<McpRegistrationDto | null>(null);
  const [registerMcp, setRegisterMcp] = useState(true);
  const upgrade = view.config_format === "legacy" && view.upgrade_warning && view.config_sha256 ? view.config_sha256 : null;
  const synced = view.rules.synced && upgrade === null;
  const apply = () => {
    setBusy(true);
    setFailed(null);
    const input = upgrade
      ? { approve_upgrade: upgrade, register_mcp: registerMcp }
      : { register_mcp: registerMcp };
    transport.rulesSync({ project_id: projectId, input }).then(
      (result: RulesSyncDto) => {
        if (result.synced) {
          if (result.mcp && !result.mcp.ok) {
            setMcpResult(result.mcp);
            reload();
          } else if (synced) {
            setMcpResult(result.mcp ?? null);
          } else {
            onDone();
          }
        } else {
          setMcpResult(null);
          setFailed(result.error ?? { code: "OAH_RULES_NOT_SYNCED", message: t("The rules were not synced."), hint: null });
          reload();
        }
      },
      (raw: unknown) => {
        const error = toErrorDto(raw);
        setMcpResult(null);
        setFailed(error.code === "OAH_CONFIG_BACKUP_CONFLICT"
          ? { code: error.code, message: t("A different backup already exists at {backup}. Move it to a different name and try again.", { backup: ".oah/config.toml.v0.4.bak" }), hint: null }
          : error);
        reload();
      },
    ).finally(() => setBusy(false));
  };
  return (
    <>
      <section className="sect" aria-labelledby="setup-writes">
        <div className="sect-head">
          <h2 id="setup-writes">{synced ? t("The rules are already in place") : t("What applying writes")}</h2>
        </div>
        {view.rules.error ? <ErrorLine error={view.rules.error} /> : null}
        <ul className="ledger" data-setup-writes={view.rules.writes.length}>
          {synced ? (
            <li data-setup-write="synced">
              <span className="glyph"><Icon name="doc" /></span>
              <div className="what">
                <strong>{t("Rule files")}</strong>
                <p>{t("The rule files already match the OAH rules. Nothing is written.")}</p>
              </div>
              <div className="side"><Seal tone="ok">{t("Synced")}</Seal></div>
            </li>
          ) : view.rules.writes.map((write) => (
            <li key={write.path} data-setup-write={write.path}>
              <span className="glyph"><Icon name={write.path.endsWith(".toml") ? "gear" : "doc"} /></span>
              <div className="what">
                <strong translate="no">{write.path}</strong>
                <p>{write.path.endsWith(".toml")
                  ? t("Saves which agent takes each stage.")
                  : write.action === "create"
                    ? t("Agents read this file. OAH creates it.")
                    : t("Agents read this file. Only the block OAH manages changes.")}</p>
              </div>
              <div className="side"><Seal tone="idle">{WRITE_LABEL[write.action] ? t(WRITE_LABEL[write.action]!) : write.action}</Seal></div>
            </li>
          ))}
        </ul>
        {view.rules.drift.length > 0 ? (
          <details className="quiet-details setup-drift">
            <summary>{t("Why the rules are not in sync")}</summary>
            <ul>
              {view.rules.drift.map((line) => (
                <li key={line.path + ":" + line.message}><span translate="no">{line.code}</span>: <CoreText text={line.message} /></li>
              ))}
            </ul>
          </details>
        ) : null}
        {upgrade && view.upgrade_warning ? (
          <div className="box box-warn" data-setup-upgrade>
            <strong>{t("Applying also upgrades the settings file")}</strong>
            <p><CoreText text={view.upgrade_warning} /></p>
          </div>
        ) : null}
      </section>
      <section className="sect" aria-labelledby="setup-stages">
        <h2 id="setup-stages">{t("Stage assignment")}</h2>
        <p>{t("The agent that takes each stage now. Change it on Team Workflow.")}</p>
        <div className="table-wrap">
          <table>
            <thead>
              <tr><th scope="col">{t("Stage")}</th><th scope="col">{t("Agent")}</th><th scope="col">{t("Status")}</th></tr>
            </thead>
            <tbody>
              {view.sections.map((section) => {
                const option = view.agents.find((agent) => agent.id === section.agent);
                const row = rows.find((agent) => agent.id === section.agent);
                const state = section.agent ? agentState(row, option, t) : null;
                return (
                  <tr key={section.id} data-setup-stage={section.id}>
                    <th scope="row">{stageLabel(section.label, t, loose)}</th>
                    <td>
                      {section.agent ? (
                        <span className="who"><AgentMark agent={section.agent} size={20} /><span translate="no">{row?.name ?? option?.name ?? section.agent}</span></span>
                      ) : <span className="muted">{t("Not assigned")}</span>}
                    </td>
                    <td>{state ? <Seal tone={state.tone}>{state.label}</Seal> : <Seal tone="warn">{t("Not assigned")}</Seal>}</td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      </section>
      {failed ? <ErrorLine error={failed} /> : null}
      {mcpResult ? (
        <div
          className={mcpResult.ok ? "box" : "box box-warn"}
          role={mcpResult.ok ? "status" : "alert"}
          data-setup-mcp-result={mcpResult.ok ? "ok" : "partial"}
        >
          <strong>
            {mcpResult.ok
              ? rich(t("{name} registration complete"), { name: <span translate="no">MCP</span> })
              : rich(t("{name} registration could not finish for every agent"), { name: <span translate="no">MCP</span> })}
          </strong>
          {mcpResult.error ? <p><CoreText text={mcpResult.error} /></p> : null}
          {mcpResult.targets.length > 0 ? (
            <ul>
              {mcpResult.targets.map((item) => (
                <li key={item.target} data-setup-mcp-target={item.target} data-setup-mcp-action={item.action}>
                  <strong translate="no">{item.label}</strong>
                  {item.path ? <> <code translate="no">{item.path}</code></> : null}{" "}
                  <Seal tone={MCP_ACTION_TONE[item.action]}>{t(MCP_ACTION_LABEL[item.action])}</Seal>
                  {item.error ? <p><CoreText text={item.error} /></p> : null}
                </li>
              ))}
            </ul>
          ) : null}
        </div>
      ) : null}
      <label className="setup-mcp-toggle">
        <input
          type="checkbox"
          data-setup-mcp
          checked={registerMcp}
          onChange={(event) => setRegisterMcp(event.target.checked)}
        />{" "}
        {rich(t("Register {command} in detected agent configs"), { command: <code translate="no">oah mcp serve</code> })}
      </label>
      <div className="actions setup-actions">
        {synced ? (
          <>
            {registerMcp ? (
              <button
                type="button"
                className={mcpResult && !mcpResult.ok ? "btn btn-primary" : "btn"}
                data-setup-mcp-retry
                disabled={busy}
                onClick={apply}
              >
                {busy
                  ? t("Registering…")
                  : mcpResult && !mcpResult.ok
                    ? rich(t("Retry {name} registration"), { name: <span translate="no">MCP</span> })
                    : rich(t("Register {name}"), { name: <span translate="no">MCP</span> })}
              </button>
            ) : null}
            <button
              type="button"
              className={mcpResult && !mcpResult.ok ? "btn" : "btn btn-primary"}
              data-setup-next
              onClick={onDone}
            >
              {t("Next: Preparation Result")}
            </button>
          </>
        ) : (
          <button type="button" className="btn btn-primary" data-setup-apply disabled={busy} onClick={apply}>
            {busy ? t("Applying…") : upgrade ? t("Upgrade settings and apply") : t("Apply Rules")}
          </button>
        )}
        <button type="button" className="btn" onClick={() => onOpen("team-workflow")}>{t("Change Assignments")}</button>
        {synced ? null : <button type="button" className="btn btn-quiet" data-setup-later onClick={onDone}>{t("Later")}</button>}
      </div>
    </>
  );
}

type JevRow = { on: boolean; scopes: number } | null;

/** The project's automatic Jev state, read only; no answer, or one for another project, shows no row. */
function useJevRow(transport: Transport, projectId: string): JevRow {
  const [row, setRow] = useState<{ projectId: string; value: JevRow } | null>(null);
  useEffect(() => {
    let live = true;
    transport.projectJevAction({ project_id: projectId, input: { kind: "status" } }).then((raw) => {
      const reply = parseJevReply(raw);
      if (!live || !reply || reply.action !== "status" || reply.project_id !== projectId || reply.auto_enabled === undefined) return;
      setRow({ projectId, value: { on: reply.auto_enabled, scopes: reply.active_scopes?.length ?? 0 } });
    }, () => undefined);
    return () => { live = false; };
  }, [transport, projectId]);
  return row && row.projectId === projectId ? row.value : null;
}

function ResultStep({ transport, project, track, view, workflow, blocked, checking, setup, runs, onRecheck, onStep, onOpen }: {
  transport: Transport;
  project: ProjectDto;
  track: ReactNode;
  view: WorkflowDto | null;
  workflow: Load<WorkflowDto>;
  blocked: readonly Needed[];
  checking: boolean;
  setup: ProjectSetup;
  runs: MapRuns;
  onRecheck: (ids: AgentId[]) => void;
  onStep: (step: SetupStep) => void;
  onOpen: (target: SetupTarget) => void;
}) {
  const { t } = useI18n();
  const prep = usePreparation(setup, project.id);
  const overall = overallOf(prep);
  const jev = useJevRow(transport, project.id);
  const rulesSynced = view ? view.rules.synced && !(view.config_format === "legacy" && view.upgrade_warning) : null;
  const prepLeft = overall === "attention" || overall === "none" || overall === "stopped" ? 1 : 0;
  const left = blocked.length + (rulesSynced === false ? 1 : 0) + prepLeft;
  const running = overall === "running" || overall === "checking";
  // "Done" is said only when the preparation really finished; a project not prepared yet says so first.
  const prepared = overall === "ready" || overall === "ready-no-map";
  const leftTitle = left === 1 ? t("One thing is left") : t("{count} things are left", { count: left });
  const title = running
    ? t("Preparing this project…")
    : overall === "none"
      ? t("This project is not prepared yet")
      : !prepared
        ? leftTitle
        : left === 0 ? t("Preparation is done") : left === 1 ? t("Preparation is done. One thing is left") : leftTitle;
  const lede = running
    ? t("OAH is preparing the wiki and the Impact Map on this computer.")
    : overall === "none"
      ? t("The wiki and the Impact Map are not prepared on this computer yet. Prepare them below; nothing is written before you start.")
      : overall === "stopped"
        ? t("Preparation stopped before it finished. What is left is below.")
        : overall === "attention"
          ? t("The wiki or the Impact Map needs attention. What is left is below.")
          : t("OAH prepared the wiki and the Impact Map on this computer. What is left is below.");
  const first = blocked[0];
  let lead: ReactNode = null;
  if (first) {
    lead = (
      <LeadCard icon="key" tone="warn" label={t("Next step")} data={{ "data-setup-lead": "sign-in" }}
        title={first.row?.installed === false
          ? rich(t("Install {name}"), { name: <span translate="no">{first.name}</span> })
          : rich(t("Sign in to {name}"), { name: <span translate="no">{first.name}</span> })}
        text={rich(t("The stages it has wait until then: {roles}."), { roles: first.roles.join(" · ") })}>
        <LoginLine row={first.row} busy={checking} onRecheck={() => onRecheck([first.id])} />
      </LeadCard>
    );
  } else if (rulesSynced === false) {
    lead = (
      <LeadCard icon="doc" tone="warn" label={t("Next step")} data={{ "data-setup-lead": "rules" }}
        title={t("Apply the project rules")} text={t("Agents follow the same order once the rule files are written. Nothing was written yet.")}>
        <button type="button" className="btn" onClick={() => onStep("rules")}>{t("Preview or Apply Rules")}</button>
      </LeadCard>
    );
  }
  return (
    <div className="first-setup" data-setup-step="result">
      <PageHead title={title} lede={lede} />
      {track}
      {lead}
      <section className="sect" aria-labelledby="setup-prepared">
        <h2 id="setup-prepared">{t("What was prepared")}</h2>
        <ProjectPreparation look="ledger" setup={setup} runs={runs} transport={transport} projectId={project.id} wikiOpen={false}
          onPrepare={() => setup.start(project)} onOpenWiki={() => onOpen("wiki")} onOpenMap={() => onOpen("impact")}>
          <li data-step="rules" data-status={rulesSynced === null ? "waiting" : rulesSynced ? "done" : "attention"}>
            <span className="glyph"><Icon name="doc" /></span>
            <div className="what">
              <strong>{t("Project rules")}</strong>
              <p>{workflow.phase === "error"
                ? t("OAH could not read the rule state.")
                : rulesSynced === null ? t("Reading the rule state…")
                : rulesSynced ? t("The rule files match the OAH rules.") : t("Not applied yet. Nothing was written.")}</p>
            </div>
            <div className="side">
              {rulesSynced === null ? <Seal tone="idle">{t("Unknown")}</Seal> : rulesSynced ? <Seal tone="ok">{t("Synced")}</Seal> : <Seal tone="warn">{t("Not applied")}</Seal>}
              {rulesSynced === false ? (
                <button type="button" className="more" onClick={() => onStep("rules")}>{t("Preview or Apply Rules")}<Icon name="right" size={14} /></button>
              ) : null}
            </div>
          </li>
          {jev ? (
            <li data-step="jev" data-status={jev.on ? "done" : "waiting"}>
              <span className="glyph"><Icon name="spark" /></span>
              <div className="what">
                <strong translate="no">Jev</strong>
                <p>{jev.on
                  ? t("Automatic Jev is on, and {count} features are in use in this project.", { count: jev.scopes })
                  : t("Automatic Jev is off. Turn it on in Settings to use it in opened projects.")}</p>
              </div>
              <div className="side">
                {jev.on ? <Seal tone="ok">{t("Automatic")}</Seal> : <Seal tone="idle">{t("Off")}</Seal>}
                <button type="button" className="more" onClick={() => onOpen("settings")}>{t("Settings")}<Icon name="right" size={14} /></button>
              </div>
            </li>
          ) : null}
        </ProjectPreparation>
      </section>
      <div className="actions setup-actions">
        <button type="button" className="btn btn-primary" data-setup-done onClick={() => onOpen("next")}>{t("See Next Step")}</button>
        <button type="button" className="btn" onClick={() => onOpen("wiki")}>{t("Bring existing documents into the wiki")}</button>
      </div>
    </div>
  );
}
