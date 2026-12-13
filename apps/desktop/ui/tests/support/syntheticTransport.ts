// 한국어: 합성 응답만 돌려주는 가짜 전송 계층 — 시각 기준선 하니스와 한국어 화면 테스트가 같은 화면 사례를 쓴다 (실제 경로·계정·자격 증명 없음).
import type { AgentStatusDto, Theme } from "../../src/contract";
import type { LanguageChoice } from "../../src/i18n";
import { sampleImpactQuery } from "./explorerSamples";
import { syntheticActivity, syntheticRecent, type SyntheticActivity } from "./syntheticActivity";
import { createFakeTransport, sampleJevReply, sampleSettings, type FakeTransport } from "./fakeTransport";
import type { JevDeviceReply, JevReply } from "../../src/jevContract";
import {
  syntheticAgentList,
  syntheticCatalog,
  syntheticPlugins,
  syntheticTrending,
  syntheticCapabilityResults,
  syntheticInstalled,
  syntheticMaintenance,
  syntheticOpenCodeChecked,
  syntheticProjects,
  syntheticRepository,
  syntheticRepositoryCatalog,
  syntheticRepositoryListing,
  syntheticTools,
  syntheticWikiIndexStatus,
  syntheticWikiChoice,
  syntheticWikiOverview,
  syntheticWikiSearch,
  syntheticWorkflow,
} from "./synthetic";

export type SyntheticMap = keyof typeof syntheticTools;

export interface SyntheticCase {
  /** Whether a project is open when the app starts. */
  opened: boolean;
  /** Which Impact Map card core reports. */
  map?: SyntheticMap;
  /** Keeps an Impact Map run going instead of answering it. */
  holdMap?: boolean;
  theme?: Theme;
  language?: LanguageChoice;
  /** How GitHub's ranking answers; `loading` never answers. */
  ranking?: "live" | "stale" | "unavailable" | "loading";
  /** How the exact-repository plugin checks of the pasted example repository answer; `hold` never answers, `fail` refuses Codex's. */
  pluginChecks?: "answer" | "hold" | "fail";
  /** What the wiki overview finds: a wiki in use, or two folders to choose between. */
  wiki?: "ready" | "choose";
  /** How a started document integration goes: it finishes, or holds at the agent step. */
  wikiImport?: "finish" | "hold";
  /** How the stored map answers an explorer query: from the current map, or as a map another OAH version made. */
  impactQuery?: "fresh" | "tool-changed";
  /** What the project activity read finds: leases and gates, nothing yet, or no ledger it can read. */
  activity?: SyntheticActivity;
  /** How a graph window launch answers: it opens, or native refuses it. */
  graphOpen?: "open" | "fail";
  /** An app update the startup check offers. */
  update?: "available";
  /** What the 'oah' command status read answers: core found a verified CLI that the shell does not find yet. */
  cliPath?: "needs-shell-setup";
  /** This device's Jev approvals for the open project: two features approved and in use, with a stored key. */
  jev?: "approved";
  /** Bridge on Gemini on this device: on, and the read-only Chrome status answers ready (sign-in confirmed). */
  bridge?: "connected";
}

/** 102 made-up documents of the synthetic project, in two folders. */
export const syntheticImportPaths = Array.from({ length: 102 }, (_, index) => `${index % 3 ? "docs" : "notes"}/topic-${String(index + 1).padStart(3, "0")}.md`);

export function createSyntheticTransport({
  opened,
  map = "mapFound",
  holdMap = false,
  theme = "auto",
  language = "auto",
  ranking = "live",
  pluginChecks = "answer",
  wiki = "ready",
  wikiImport = "finish",
  impactQuery = "fresh",
  activity = "busy",
  graphOpen = "open",
  update,
  cliPath,
  jev,
  bridge,
}: SyntheticCase): FakeTransport {
  const t = createFakeTransport({ project: opened ? syntheticProjects.web : null });
  t.recent = syntheticRecent;
  t.recentProjects = { "recent-web": syntheticProjects.web, "recent-hotfix": syntheticProjects.hotfix };
  t.override.projectActivity = async (req) => syntheticActivity(activity, req);
  // The picker answers with the other work tree of the same made-up project.
  t.override.projectOpenDialog = async () => (opened ? syntheticProjects.hotfix : syntheticProjects.web);
  if (holdMap) t.override.startImpactMap = async () => "impact-held";
  if (update === "available") t.override.checkAppUpdate = async () => ({ version: "1.3.0" });
  if (bridge === "connected") {
    t.bridge = { enabled: true, checkout: null };
    t.bridgeSetupPhase = "ready";
  }
  if (cliPath === "needs-shell-setup") t.cliPath = { state: "needs-shell-setup", path: "~/.local/bin/oah" };
  if (jev === "approved") {
    t.override.projectJevAction = async (req) =>
      req.input.kind === "status"
        ? ({
          ...sampleJevReply(req.project_id, "status"),
          consent: "enabled",
          scopes: [{ scope: "impact", state: "granted" }, { scope: "skills", state: "granted" }],
          active_scopes: ["impact", "skills"],
        } as JevReply)
        : sampleJevReply(req.project_id, req.input.kind, req.input);
    t.override.deviceJevAction = async (input) => {
      const { project_id: _unused, ...reply } = sampleJevReply("", input.kind);
      return { ...reply, action: input.kind, ...(input.kind === "key-state" ? { key_state: { device: "present", environment: false } } : {}) } as JevDeviceReply;
    };
  }
  if (graphOpen === "fail") {
    t.override.graphOpen = async () => {
      throw { code: "OAH_GRAPH_WINDOW_FAILED", message: "The graph window could not be created.", hint: "Try again, or restart OAH." };
    };
  }
  let agents: AgentStatusDto[] = syntheticAgentList;
  t.agents = agents;
  const ui = { theme, quick_start_dismissed: opened, language };
  t.override.settingsGet = async () => ({ ...sampleSettings, ui });
  const installed = new Set<string>();
  let probes = 0;
  t.override.startAgentsProbe = async (req, onEvent) => {
    if (req.opencode_details) agents = agents.map((agent) => (agent.id === "opencode" ? syntheticOpenCodeChecked : agent));
    // A probe of one agent after its install finds it.
    agents = agents.map((agent) => (installed.has(agent.id) && !agent.installed && req.agents?.includes(agent.id) ? syntheticInstalled(agent.id) : agent));
    const checks = req.capability_checks;
    if (checks) {
      agents = agents.map((agent) => {
        if (!req.agents?.includes(agent.id)) return agent;
        const table = syntheticCapabilityResults[agent.id];
        const results = Object.fromEntries(checks.flatMap((key) => (table[key] ? [[key, table[key]]] : [])));
        return { ...agent, capability_results: { ...agent.capability_results, ...results } };
      });
    }
    // Like core, a probe of named agents gives them a new check time.
    if (req.agents) {
      const at = new Date(Date.parse("2026-11-30T09:10:00Z") + ++probes * 60_000).toISOString();
      agents = agents.map((agent) => (req.agents!.includes(agent.id) ? { ...agent, checked_at: at } : agent));
    }
    t.agents = agents;
    const data = req.agents ? agents.filter((agent) => req.agents!.includes(agent.id)) : agents;
    queueMicrotask(() => onEvent({ event: "done", data }));
    return "probe";
  };
  t.override.agentMaintenance = async (req) => {
    const answer = syntheticMaintenance(req);
    if ((req.action === "install" || req.action === "update") && answer.state === "done") installed.add(req.agent);
    return answer;
  };
  t.override.sectionsShow = async () => syntheticWorkflow;
  t.override.workflowStatus = async () => syntheticWorkflow.banner;
  t.override.rulesCheck = async () => syntheticWorkflow.rules;
  t.override.projectToolsStatus = async (req) => ({ ...syntheticTools[map], project_id: req.project_id });
  t.override.projectWikiOverview = async (req) => ({ ...(wiki === "choose" ? syntheticWikiChoice : syntheticWikiOverview), project_id: req.project_id });
  t.override.projectWikiSearch = async (req) => ({ ...syntheticWikiSearch, project_id: req.project_id });
  // The fake transport's explorer answers are already synthetic: a small Korean wiki and a map with more rows than one page.
  if (impactQuery === "tool-changed") {
    t.override.projectImpactQuery = async (req) => {
      const fresh = sampleImpactQuery(req.project_id, req.input);
      const query = fresh.query!;
      return {
        ...fresh,
        state: "stale",
        query: {
          ...query,
          known: false,
          total: 0,
          matched: 0,
          rows: [],
          counts: { pin: 0, exec: 0, link: 0, mention: 0 },
          layers: {},
          coverage: { ...query.coverage, map: "stale", map_reason: "tool-changed" },
        },
      };
    };
  }
  // Document integration: a complete list of 102 names, two runnable agents with Jev ready, and a run that reports real phases.
  t.override.projectWikiImport = async (req) => {
    if (req.input.action === "scan") {
      const folder = req.input.folder ?? null;
      const paths = folder ? syntheticImportPaths.filter((path) => path.startsWith(`${folder}/`)) : syntheticImportPaths;
      return { project_id: req.project_id, action: "scan", folder, paths, truncated: false, batch_limit: 24, needs_selection: paths.length > 24 };
    }
    if (req.input.action === "options") {
      return { project_id: req.project_id, action: "options", agents: [{ id: "claude", name: "Claude Code" }, { id: "codex", name: "Codex" }], jev: "ready" };
    }
    throw { code: "UI_SYNTHETIC", message: "Not part of the synthetic integration.", hint: null };
  };
  t.override.startProjectWikiImport = async (req, onEvent) => {
    const total = req.input.paths.length;
    queueMicrotask(() => {
      onEvent({ event: "progress", data: { phase: "wiki-read", done: total, total } });
      onEvent({ event: "progress", data: { phase: "wiki-agent", done: Math.min(37, total), total } });
      if (wikiImport === "hold") return;
      onEvent({ event: "progress", data: { phase: "wiki-write", done: 2, total: 2 } });
      onEvent({
        event: "done",
        data: { project_id: req.project_id, documents: total, notes: ["docs/wiki/imported/docs.md", "docs/wiki/imported/notes.md"], saved: ["docs/wiki/imported/docs.md"], reused: ["docs/wiki/imported/notes.md"], index_path: "docs/wiki/index.md", jev: "used", changed: true },
      });
    });
    return "wiki-import";
  };
  t.override.startWikiIndex = async (req, onEvent) => {
    const data = { ...syntheticWikiIndexStatus, project_id: req.project_id, action: req.input.action };
    queueMicrotask(() => onEvent({ event: "done", data }));
    return "wiki-index";
  };
  // An applied turn-on or turn-off shows on the next read, like a real agent's list.
  const plugins = { ...syntheticPlugins };
  t.override.pluginsInstalled = async (req) => plugins[req.agent];
  // The example repository lists one skill folder and plugin manifests at once; other repositories are left to the test.
  t.override.startSkillDiscovery = async (req, onEvent) => {
    if (req.repo === syntheticRepository) queueMicrotask(() => onEvent({ event: "done", data: syntheticRepositoryListing }));
    return "discovery";
  };
  t.override.pluginsDiscover = async (req) => {
    if (!req.repository) return syntheticCatalog(req.agent);
    if (pluginChecks === "hold") return new Promise(() => undefined);
    if (pluginChecks === "fail" && req.agent === "codex") throw { code: "E_PLUGIN_READ", message: "Codex did not answer in time.", hint: null };
    return syntheticRepositoryCatalog(req.agent);
  };
  t.override.pluginApply = async (req) => {
    if (req.action === "enable" || req.action === "disable") {
      const list = plugins[req.agent];
      plugins[req.agent] = {
        ...list,
        plugins: list.plugins.map((plugin) =>
          plugin.id === req.id
            ? { ...plugin, enabled: req.action === "enable", actions: plugin.actions.map((action) => (action === req.action ? (req.action === "enable" ? "disable" : "enable") : action)) }
            : plugin,
        ),
      };
    }
    return { status: "applied", message: null };
  };
  t.override.githubTrending = ranking === "loading" ? () => new Promise(() => undefined) : async () => syntheticTrending[ranking];
  return t;
}
