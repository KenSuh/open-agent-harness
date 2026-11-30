// 한국어: 합성 응답만 돌려주는 가짜 전송 계층 — 시각 기준선 하니스와 한국어 화면 테스트가 같은 화면 사례를 쓴다 (실제 경로·계정·자격 증명 없음).
import type { AgentStatusDto, Theme } from "../../src/contract";
import type { LanguageChoice } from "../../src/i18n";
import { createFakeTransport, sampleSettings, type FakeTransport } from "./fakeTransport";
import {
  syntheticAgentList,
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
  t.override.startAgentsProbe = async (req, onEvent) => {
    if (req.opencode_details) agents = agents.map((agent) => (agent.id === "opencode" ? syntheticOpenCodeChecked : agent));
    t.agents = agents;
    queueMicrotask(() => onEvent({ event: "done", data: agents }));
    return "probe";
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
