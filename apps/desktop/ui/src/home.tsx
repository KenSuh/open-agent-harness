// 한국어: 시작 화면(Fable A)과 다음 할 일 화면 — 열기·이어서 하기를 먼저 보이고, 다음 할 일 하나와 프로젝트 준비 체크리스트(폴더·에이전트·규칙·위키·영향 지도·MCP 서버) 및 슈퍼바이저 연결을 실제 응답으로 보인다.
import { useEffect, useRef, useState, type ReactNode } from "react";
import type { AgentStatusDto, CliDto, ErrorDto, ProjectDto, RulesStateDto } from "./contract";
import { FeatureArt, type Feature } from "./brand";
import { Icon, type IconName } from "./icons";
import { LeadCard, PageHead, Seal, Track, type SealTone, type TrackStep } from "./page-head";
import { CoreText, rich, useT, type MessageId, type Translate } from "./i18n";
import type { RecentProjectDto } from "./projectActivity";
import { overallOf, projectNameOf, type Preparation, type ProjectSetup } from "./projectSetup";
import { usePreparation } from "./project-setup";
import { StarterSkills } from "./starter-skills";
import { toErrorDto, type Transport } from "./transport/types";
import type { Load } from "./useController";

/** Where a step's action goes; the shell turns it into a page. */
export type HomeTarget = "agents" | "team-workflow" | "wiki" | "impact" | "working" | "verification" | "supervisor" | "project-tools" | "settings" | "next";

type Tone = "done" | "running" | "attention" | "waiting" | "unavailable";
const SEAL: Record<Tone, SealTone> = { done: "ok", running: "run", attention: "warn", waiting: "idle", unavailable: "idle" };
const STEP_ICON: Record<Step["key"], IconName> = { folder: "folder", agents: "bot", rules: "flow", wiki: "book", map: "map", mcp: "plug" };
const TONE_TEXT: Record<Tone, MessageId> = {
  done: "Complete",
  running: "In progress",
  attention: "Needs attention",
  waiting: "Waiting",
  unavailable: "Not available",
};

interface Step {
  readonly key: "folder" | "agents" | "rules" | "wiki" | "map" | "mcp";
  readonly feature: Feature | null;
  readonly title: MessageId;
  readonly tone: Tone;
  readonly detail: ReactNode;
  /** The step's one action; a complete step offers none. */
  readonly action: { readonly label: MessageId; readonly run: () => void } | null;
}

type Read<T> = { phase: "loading" } | { phase: "ready"; value: T } | { phase: "error"; error: ErrorDto };

/** The remembered projects, read again whenever the open project changes; an older answer is dropped. */
function useRecent(transport: Transport, projectId: string | null): Read<RecentProjectDto[]> {
  const [read, setRead] = useState<Read<RecentProjectDto[]>>({ phase: "loading" });
  const ticket = useRef(0);
  useEffect(() => {
    const mine = ++ticket.current;
    transport.projectRecent().then(
      (value) => { if (mine === ticket.current) setRead({ phase: "ready", value }); },
      (raw: unknown) => { if (mine === ticket.current) setRead({ phase: "error", error: toErrorDto(raw) }); },
    );
    return () => { ticket.current += 1; };
  }, [transport, projectId]);
  return read;
}

/** The open project's managed-rules check, read once per project; an answer after a project change is dropped. */
function useRules(transport: Transport, projectId: string | null): Read<RulesStateDto> | null {
  const [read, setRead] = useState<{ projectId: string; read: Read<RulesStateDto> } | null>(null);
  const ticket = useRef(0);
  useEffect(() => {
    if (projectId === null) return;
    const mine = ++ticket.current;
    setRead({ projectId, read: { phase: "loading" } });
    transport.rulesCheck().then(
      (value) => { if (mine === ticket.current) setRead({ projectId, read: { phase: "ready", value } }); },
      (raw: unknown) => { if (mine === ticket.current) setRead({ projectId, read: { phase: "error", error: toErrorDto(raw) } }); },
    );
    return () => { ticket.current += 1; };
  }, [transport, projectId]);
  return read && read.projectId === projectId ? read.read : null;
}

function agentsStep(agents: Load<AgentStatusDto[]>, t: Translate, open: (target: HomeTarget) => void): Step {
  const base = { key: "agents" as const, feature: null, title: "Agents" as MessageId };
  if (agents.status === "loading") return { ...base, tone: "running", detail: t("Checking agents…"), action: null };
  if (agents.status === "error") return { ...base, tone: "attention", detail: t("The agent check failed."), action: { label: "Open Agents", run: () => open("agents") } };
  const installed = agents.value.filter((agent) => agent.installed);
  const signed = installed.filter((agent) => agent.sign_in === "signed-in");
  if (installed.length === 0) {
    return { ...base, tone: "attention", detail: t("No supported agent is installed."), action: { label: "Open Agents", run: () => open("agents") } };
  }
  const detail = t("{installed} installed, {signed} with a confirmed sign-in.", { installed: installed.length, signed: signed.length });
  return signed.length > 0
    ? { ...base, tone: "done", detail, action: null }
    : { ...base, tone: "attention", detail, action: { label: "Open Agents", run: () => open("agents") } };
}

function rulesStep(rules: Read<RulesStateDto> | null, t: Translate, open: (target: HomeTarget) => void): Step {
  const base = { key: "rules" as const, feature: null, title: "Workflow rules" as MessageId };
  const action = { label: "Preview or Apply Rules" as MessageId, run: () => open("team-workflow") };
  if (!rules || rules.phase === "loading") return { ...base, tone: "running", detail: t("Checking the managed rules…"), action: null };
  if (rules.phase === "error" || rules.value.error) return { ...base, tone: "attention", detail: t("The managed rules could not be checked."), action };
  if (rules.value.synced) return { ...base, tone: "done", detail: t("The rules files carry the managed workflow block."), action: null };
  return {
    ...base,
    tone: "attention",
    detail: rules.value.drift.length === 1
      ? t("1 rules file differs from the managed block. Preview it before applying.")
      : t("{count} rules files differ from the managed block. Preview them before applying.", { count: rules.value.drift.length }),
    action,
  };
}

function wikiStep(prep: Preparation | undefined, t: Translate, open: (target: HomeTarget) => void, prepare: () => void): Step {
  const base = { key: "wiki" as const, feature: "wiki" as const, title: "Wiki" as MessageId };
  if (!prep) return { ...base, tone: "waiting", detail: t("Not prepared yet"), action: { label: "Prepare This Project", run: prepare } };
  const { wiki } = prep;
  if (wiki.status === "done") return { ...base, tone: "done", detail: t("The wiki is ready."), action: null };
  if (wiki.status === "running") return { ...base, tone: "running", detail: t("Preparing…"), action: null };
  if (wiki.status === "waiting" && wiki.note === "not-prepared") {
    return { ...base, tone: "waiting", detail: t("This project has not been prepared yet. Nothing was written."), action: { label: "Prepare This Project", run: prepare } };
  }
  return { ...base, tone: "attention", detail: t("The wiki step needs a decision."), action: { label: "Open Wiki", run: () => open("wiki") } };
}

function mapStep(prep: Preparation | undefined, t: Translate, open: (target: HomeTarget) => void): Step {
  const base = { key: "map" as const, feature: "impact" as const, title: "Impact Map" as MessageId };
  if (!prep) return { ...base, tone: "waiting", detail: t("Starts after the wiki step."), action: null };
  const { map } = prep;
  if (map.status === "done") return { ...base, tone: "done", detail: t("The Impact Map is current for this checkout."), action: null };
  if (map.status === "running") return { ...base, tone: "running", detail: t("Building or checking the map on this computer…"), action: null };
  if (map.status === "unavailable") {
    return { ...base, tone: "unavailable", detail: map.note === "no-git" ? t("This folder is not a Git repository, so it has no Impact Map. The wiki works without one.") : t("This checkout cannot have an Impact Map yet."), action: null };
  }
  if (map.status === "waiting") return { ...base, tone: "waiting", detail: t("Starts after the wiki step."), action: null };
  return {
    ...base,
    tone: "attention",
    detail: map.note === "stale" || map.note === "unconfirmed" ? t("The stored map is not current for this checkout.") : map.note === "missing" ? t("No Impact Map has been built for this checkout yet. Nothing was built.") : t("The Impact Map run failed."),
    action: { label: "Open Impact Map", run: () => open("impact") },
  };
}

function mcpStep(cli: Load<CliDto | null>, t: Translate, open: (target: HomeTarget) => void): Step {
  const base = { key: "mcp" as const, feature: null, title: "MCP server" as MessageId };
  const cmd = { command: <code translate="no">oah mcp serve</code> };
  if (cli.status === "loading") {
    return { ...base, tone: "running", detail: rich(t("Checking bundled CLI for {command}…"), cmd), action: null };
  }
  if (cli.status === "error") {
    return {
      ...base,
      tone: "attention",
      detail: rich(t("Could not check the bundled CLI for {command}. Open Settings to retry or inspect CLI status."), cmd),
      action: { label: "Open Settings", run: () => open("settings") },
    };
  }
  const value = cli.value;
  if (value && (value.state === "copied" || value.state === "unchanged")) {
    return { ...base, tone: "done", detail: rich(t("Ready to serve {command} and launch the built-in Supervisor."), cmd), action: null };
  }
  if (value === null) {
    return {
      ...base,
      tone: "waiting",
      detail: rich(t("Bundled CLI setup has not run yet. Check Settings to enable {command}."), cmd),
      action: { label: "Open Settings", run: () => open("settings") },
    };
  }
  return {
    ...base,
    tone: "attention",
    detail: rich(t("Set up the bundled CLI in Settings before connecting {command}."), cmd),
    action: { label: "Open Settings", run: () => open("settings") },
  };
}

function StepRow({ step }: { step: Step }) {
  const t = useT();
  return (
    <li className="home-step" data-step={step.key} data-tone={step.tone}>
      {step.feature ? <FeatureArt feature={step.feature} size={30} /> : <span className="glyph"><Icon name={STEP_ICON[step.key]} /></span>}
      <div className="what">
        <strong>{t(step.title)}</strong>
        <p>{step.detail}</p>
      </div>
      <div className="side">
        <Seal tone={SEAL[step.tone]}>{t(TONE_TEXT[step.tone])}</Seal>
        {step.action ? (
          <button type="button" className="btn" onClick={step.action.run}>
            {t(step.action.label)}
          </button>
        ) : null}
      </div>
    </li>
  );
}

function RecentList({ read, current, busy, onOpen, open, onToggle }: {
  read: Read<RecentProjectDto[]>;
  /** Folded until asked for, as in the design: the hero's control and the summary open it. */
  open: boolean;
  onToggle: (open: boolean) => void;
  /** The open project, left out of the list. A remembered ID need not be the project ID, so the registered folder counts too. */
  current: ProjectDto | null;
  busy: boolean;
  onOpen: (id: string) => void;
}) {
  const t = useT();
  let body: ReactNode;
  if (read.phase === "loading") body = <p className="muted" role="status">{t("Reading remembered projects…")}</p>;
  else if (read.phase === "error") {
    body = (
      <p className="status-error" role="alert">
        <span translate="no">{read.error.code}</span>: <CoreText text={read.error.message} />
      </p>
    );
  } else {
    const others = read.value.filter((item) => !current || (item.id !== current.id && item.root !== current.root));
    body = others.length === 0 ? (
      <p className="muted" data-recent-empty>{t("No other remembered project. Projects you open are remembered here.")}</p>
    ) : (
      <ul className="ledger recent-list">
        {others.map((item) => (
          <li key={item.id} data-recent={item.id}>
            <span className="glyph"><Icon name="folder" /></span>
            <div className="what">
              <strong translate="no">{projectNameOf(item)}</strong>
              <code className="path" translate="no" title={item.root}>{item.root}</code>
            </div>
            <div className="side">
              <button type="button" className="btn" disabled={busy} onClick={() => onOpen(item.id)}>
                {t("Open")}
              </button>
            </div>
          </li>
        ))}
      </ul>
    );
  }
  return (
    <details className="sect fold home-recent" id="home-recent" open={open} onToggle={(event) => onToggle(event.currentTarget.open)}>
      <summary>
        <h2 id="home-recent-title">{t("Remembered projects")}</h2>
      </summary>
      {body}
    </details>
  );
}

function useSteps(
  transport: Transport,
  project: ProjectDto | null,
  agents: Load<AgentStatusDto[]>,
  setup: ProjectSetup,
  cli: Load<CliDto | null>,
  open: (target: HomeTarget) => void,
): Step[] | null {
  const t = useT();
  const projectId = project?.id ?? null;
  const rules = useRules(transport, projectId);
  const prep = usePreparation(setup, projectId);
  if (!project) return null;
  const prepare = () => setup.start(project);
  return [
    { key: "folder", feature: "folder", title: "Project folder", tone: "done", detail: rich(t("{name} is open."), { name: <span translate="no">{projectNameOf(project)}</span> }), action: null },
    agentsStep(agents, t, open),
    rulesStep(rules, t, open),
    wikiStep(prep, t, open, prepare),
    mapStep(prep, t, open),
    mcpStep(cli, t, open),
  ];
}

/** Where first setup stands: the folder, then agents and rules, then the wiki, map, and MCP result. */
function trackOf(steps: readonly Step[] | null, t: Translate): TrackStep[] {
  const folder: TrackStep["state"] = steps ? "done" : "current";
  const of = (keys: readonly Step["key"][]): TrackStep["state"] => {
    if (!steps) return "todo";
    const picked = steps.filter((step) => keys.includes(step.key));
    if (picked.some((step) => step.tone === "attention")) return "blocked";
    if (picked.every((step) => step.tone === "done" || step.tone === "unavailable")) return "done";
    return "current";
  };
  const check = of(["agents", "rules"]);
  const result = of(["wiki", "map", "mcp"]);
  return [
    { key: "folder", label: t("Pick a folder"), state: folder },
    { key: "check", label: t("Check agents and rules"), state: check },
    { key: "result", label: t("Preparation result"), state: check === "done" || result === "done" || result === "blocked" ? result : "todo" },
  ];
}

/**
 * Start (Fable A). It leads with opening a project and continuing the last one, shows how first setup proceeds, and
 * lists the remembered projects. It starts nothing by itself; opening goes through the native picker or a stored ID.
 */
export function Home({ transport, project, busy, agents, setup, cli, onOpenProject, onOpenRecent, onOpen }: {
  transport: Transport;
  project: ProjectDto | null;
  busy: boolean;
  agents: Load<AgentStatusDto[]>;
  setup: ProjectSetup;
  cli: Load<CliDto | null>;
  onOpenProject: () => void;
  onOpenRecent: (id: string) => void;
  onOpen: (target: HomeTarget) => void;
}) {
  const t = useT();
  const projectId = project?.id ?? null;
  const recent = useRecent(transport, projectId);
  const steps = useSteps(transport, project, agents, setup, cli, onOpen);
  const remembered = recent.phase === "ready" ? recent.value.filter((item) => !project || (item.id !== project.id && item.root !== project.root)) : [];
  const last = project ? null : (remembered[0] ?? null);
  const [recentOpen, setRecentOpen] = useState(false);
  const showRecent = () => {
    setRecentOpen(true);
    requestAnimationFrame(() => document.getElementById("home-recent")?.scrollIntoView?.({ block: "start" }));
  };
  return (
    <div className="home" data-home={project ? "project" : "no-project"}>
      <section className="hero" aria-labelledby="home-hero-title">
        <div>
          <Crumb0 />
          <h2 className="headline" id="home-hero-title">{t("Open a project and OAH tells you what to do next")}</h2>
          <p className="lede">{t("Pick a folder and OAH prepares its wiki and Impact Map on this computer, then shows what is left in one line.")}</p>
          <div className="actions">
            <button type="button" className="btn btn-primary btn-lg" data-home-open disabled={busy} onClick={onOpenProject}>
              <Icon name="folder" />
              {busy ? t("Opening…") : project ? t("Switch Project…") : t("Open Project…")}
            </button>
            {remembered.length > 0 ? (
              <button type="button" className="more" data-home-recent aria-controls="home-recent" aria-expanded={recentOpen} onClick={showRecent}>
                {t("See {count} remembered projects", { count: remembered.length })}
                <Icon name="right" size={14} />
              </button>
            ) : null}
          </div>
        </div>
        <div className="hero-art panel">
          <FeatureArt feature="folder" size={84} />
          <Track steps={trackOf(steps, t)} label={t("First setup")} />
        </div>
      </section>
      {project || last ? (
        <section className="sect" aria-labelledby="home-continue-title">
          <h2 id="home-continue-title">{t("Continue")}</h2>
          {project ? (
            <LeadCard feature="folder" label={t("Continue")} data={{ "data-continue": "open" }}
              title={<span translate="no">{projectNameOf(project)}</span>}
              text={t("This project is open. Its next step and readiness are on Next Step.")}>
              <button type="button" className="btn" data-home-continue onClick={() => onOpen("next")}>
                {t("Open Next Step")}
              </button>
            </LeadCard>
          ) : last ? (
            <LeadCard feature="folder" label={t("Continue")} data={{ "data-continue": last.id }}
              title={<span translate="no">{projectNameOf(last)}</span>}
              text={t("The last project you opened. OAH reads its state again when it opens; nothing is prepared before then.")}
              note={<code translate="no" title={last.root}>{last.root}</code>}>
              <button type="button" className="btn" data-home-continue disabled={busy} onClick={() => onOpenRecent(last.id)}>
                {t("Continue This Project")}
              </button>
            </LeadCard>
          ) : null}
        </section>
      ) : null}
      {project ? null : <StarterSkills transport={transport} />}
      <RecentList read={recent} current={project} busy={busy} onOpen={onOpenRecent} open={recentOpen} onToggle={setRecentOpen} />
    </div>
  );
}

/** The crumb of Start: no project in it, only the page. */
function Crumb0() {
  const t = useT();
  return <p className="crumb" aria-hidden="true">{t("Home")}</p>;
}

/**
 * Next Step: the open project's readiness & setup checklist (folder, agents, managed rules, Wiki, Impact Map, and
 * MCP `oah mcp serve` readiness), single next recommended action, and direct handoff to Supervisor once ready.
 */
export function NextStep({ transport, project, agents, setup, cli, onOpen }: {
  transport: Transport;
  project: ProjectDto;
  agents: Load<AgentStatusDto[]>;
  setup: ProjectSetup;
  cli: Load<CliDto | null>;
  onOpen: (target: HomeTarget) => void;
}) {
  const t = useT();
  const steps = useSteps(transport, project, agents, setup, cli, onOpen)!;
  const prep = usePreparation(setup, project.id);
  const next = steps.find((step) => step.action !== null && (step.tone === "attention" || step.tone === "waiting")) ?? null;
  const overall = overallOf(prep);
  const allDone = next === null && steps.every((step) => step.tone === "done" || step.tone === "unavailable");
  const left = steps.filter((step) => step.tone !== "done" && step.tone !== "unavailable").length;
  const mcpCmd = { command: <code translate="no">oah mcp serve</code> };
  return (
    <div className="home next-step" data-home="project" data-prep={overall}>
      <PageHead
        feature="folder"
        title={allDone ? t("This project is ready") : left === 1 ? t("One step is left before this project is ready") : t("{count} steps are left before this project is ready", { count: left })}
        lede={rich(t("Project readiness checklist for agents, rules, Wiki, Impact Map, and MCP ({command}). Once ready, open Supervisor for live automation."), mcpCmd)}
      />
      <div className="home-next" data-next={next?.key ?? (allDone ? "supervisor" : "wait")}>
        {next ? (
          <LeadCard feature={next.feature ?? "folder"} tone="warn" label={t("Next step")} title={t(next.title)} text={next.detail}>
            <button type="button" className="btn" data-home-next onClick={next.action!.run}>
              {t(next.action!.label)}
            </button>
          </LeadCard>
        ) : allDone ? (
          <LeadCard icon="bot" label={t("Next step")} title={t("This project is ready")} text={t("Setup is complete. Open Supervisor to follow live workers, leases, and evidence gates.")}>
            <button type="button" className="btn" data-home-next onClick={() => onOpen("supervisor")}>
              {t("Open Supervisor")}
            </button>
          </LeadCard>
        ) : (
          <LeadCard feature="folder" label={t("Next step")} title={t("OAH is still checking this project.")} />
        )}
      </div>
      <section className="sect home-readiness" aria-labelledby="home-readiness-title">
        <h2 id="home-readiness-title">{t("Project readiness")}</h2>
        <p>{rich(t("Agents, managed rules, Wiki, Impact Map, and MCP ({command}) readiness for this project."), mcpCmd)}</p>
        <Track steps={trackOf(steps, t)} label={t("First setup")} />
        <ol className="ledger home-steps">
          {steps.map((step) => (
            <StepRow key={step.key} step={step} />
          ))}
        </ol>
      </section>
      <section className="sect" aria-labelledby="home-supervisor-title" data-next-supervisor-handoff="">
        <h2 id="home-supervisor-title">{t("Live automation")}</h2>
        <ul className="ledger home-progress">
          <li data-handoff="supervisor">
            <span className="glyph"><Icon name="bot" /></span>
            <div className="what">
              <strong>{t("Supervisor")}</strong>
              <p>
                {allDone
                  ? rich(t("Built-in auto-start Supervisor follows active workers, leases, and evidence gates via {command}."), mcpCmd)
                  : rich(t("Once setup is complete, Supervisor coordinates live workers, leases, and evidence gates via {command}."), mcpCmd)}
              </p>
            </div>
            <div className="side">
              <button type="button" className="more" data-open-supervisor="" onClick={() => onOpen("supervisor")}>
                {t("Open Supervisor")}
                <Icon name="right" size={14} />
              </button>
            </div>
          </li>
        </ul>
      </section>
    </div>
  );
}
