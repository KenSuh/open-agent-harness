// 한국어: 합성 응답만 돌려주는 가짜 전송 계층 — 시각 기준선 하니스와 한국어 화면 테스트가 같은 화면 사례를 쓴다 (실제 경로·계정·자격 증명 없음).
import type { AgentStatusDto, Theme } from "../../src/contract";
import type { LanguageChoice } from "../../src/i18n";
import { createFakeTransport, sampleSettings, type FakeTransport } from "./fakeTransport";
import {
  syntheticAgentList,
  syntheticCapabilityResults,
  syntheticInstalled,
  syntheticMaintenance,
  syntheticOpenCodeChecked,
  syntheticProjects,
  syntheticTools,
  syntheticWikiIndexStatus,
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
}

export function createSyntheticTransport({
  opened,
  map = "mapFound",
  holdMap = false,
  theme = "auto",
  language = "auto",
}: SyntheticCase): FakeTransport {
  const t = createFakeTransport({ project: opened ? syntheticProjects.web : null });
  // The picker answers with the other work tree of the same made-up project.
  t.override.projectOpenDialog = async () => (opened ? syntheticProjects.hotfix : syntheticProjects.web);
  if (holdMap) t.override.startImpactMap = async () => "impact-held";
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
  t.override.projectWikiOverview = async (req) => ({ ...syntheticWikiOverview, project_id: req.project_id });
  t.override.projectWikiSearch = async (req) => ({ ...syntheticWikiSearch, project_id: req.project_id });
  t.override.startWikiIndex = async (req, onEvent) => {
    const data = { ...syntheticWikiIndexStatus, project_id: req.project_id, action: req.input.action };
    queueMicrotask(() => onEvent({ event: "done", data }));
    return "wiki-index";
  };
  return t;
}
