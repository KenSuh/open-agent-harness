// 한국어: 합성 화면 사례 — 테스트와 시각 기준선 하니스가 함께 쓰는 가짜 프로젝트·에이전트·도구 응답 (실제 경로·계정·자격 증명 없음).
import type {
  AgentId,
  AgentMaintenanceReq,
  AgentMaintenanceResult,
  AgentStatusDto,
  Capabilities,
  CapabilityCheckResult,
  ProjectDto,
  ProjectToolDto,
  ProjectToolsDto,
  ProjectWikiDto,
  WikiIndexReply,
  WikiSearchDto,
  WorkflowDto,
} from "../../src/contract";
import { sampleAgents, sampleProjectTools, sampleWiki, sampleWorkflow } from "./fakeTransport";

const CHECKED_AT = "2026-11-30T09:00:00Z";

/** The registry's state when nothing about an agent is certified. */
const NOT_CERTIFIED: Capabilities = {
  detect: "unknown",
  sign_in: "unknown",
  skills_link: "unknown",
  native_switch: "unknown",
  model_write: "unknown",
  model_read: "unknown",
  hook_prompt: "unknown",
  pack_update: "unknown",
};

type SyntheticProject = "web" | "hotfix";

/** Two Git work trees of one made-up shop project; the names are Korean on purpose. */
export const syntheticProjects: Record<SyntheticProject, ProjectDto> = {
  web: { id: "a1b2c3d4e5f60718", root: "~/작업/동네서점-web", kind: "git", config: { state: "current" }, notices: [] },
  hotfix: {
    id: "b2c3d4e5f6071829",
    root: "~/작업/동네서점-web.worktrees/결제-수정",
    kind: "git",
    config: { state: "current" },
    notices: [],
  },
};

type SyntheticAgent = "claude" | "codex" | "gemini" | "copilot" | "opencode" | "antigravity" | "cursor";

/**
 * The seven rows as one machine can report them. Gemini is found while the registry's Detect entry stays
 * unknown, Copilot is absent while its Detect entry is verified, and OpenCode's details are read on request.
 */
export const syntheticAgents: Record<SyntheticAgent, AgentStatusDto> = {
  claude: {
    ...sampleAgents.claudeError,
    status: "ok",
    version: "2.1.332 (Claude Code)",
    source: "/usr/local/bin/claude",
    sign_in: "signed-in",
    problem: null,
    checked_at: CHECKED_AT,
  },
  codex: { ...sampleAgents.codexSignedOut, source: "/usr/local/bin/codex", checked_at: CHECKED_AT },
  gemini: {
    id: "gemini",
    name: "Gemini CLI",
    kind: "cli",
    installed: true,
    status: "sign-in-unknown",
    version: "0.71.1",
    source: "/usr/local/bin/gemini",
    sign_in: "unknown",
    login_hint: { text: "Run gemini; it asks you to sign in on first run", is_command: false },
    install_url: "https://github.com/google-gemini/gemini-cli",
    can_take_section: true,
    capabilities: NOT_CERTIFIED,
    problem: null,
    checked_at: CHECKED_AT,
  },
  copilot: {
    ...sampleAgents.copilotDocs,
    installed: false,
    status: "missing",
    version: null,
    source: null,
    checked_at: CHECKED_AT,
  },
  opencode: {
    id: "opencode",
    name: "OpenCode",
    kind: "cli",
    installed: true,
    status: "sign-in-unknown",
    version: "2.4.2",
    source: "/usr/local/bin/opencode",
    sign_in: "unknown",
    opencode: { checked: false, saved_connections: null, default_model: null },
    login_hint: { text: "Open opencode and run /connect", is_command: false },
    install_url: "https://opencode.ai/docs/",
    can_take_section: true,
    capabilities: { ...NOT_CERTIFIED, detect: "verified" },
    problem: null,
    checked_at: CHECKED_AT,
  },
  antigravity: {
    id: "antigravity",
    name: "Antigravity",
    kind: "cli",
    installed: true,
    status: "sign-in-unknown",
    version: null,
    source: "/usr/local/bin/agy",
    sign_in: "unknown",
    login_hint: { text: "Open agy and sign in in the browser", is_command: false },
    install_url: "https://antigravity.google/docs/install",
    can_take_section: true,
    capabilities: { ...NOT_CERTIFIED, detect: "verified" },
    problem: null,
    checked_at: CHECKED_AT,
  },
  cursor: { ...sampleAgents.cursorMissing, checked_at: CHECKED_AT },
};

export const syntheticAgentList: AgentStatusDto[] = Object.values(syntheticAgents);

/** OpenCode after its on-request check: four saved connections, no default model reported, sign-in still unknown. */
export const syntheticOpenCodeChecked: AgentStatusDto = {
  ...syntheticAgents.opencode,
  opencode: { checked: true, saved_connections: 4, default_model: null },
};

type Results = Partial<Record<keyof Capabilities, CapabilityCheckResult>>;

const passed = (reason: CapabilityCheckResult["reason"]): CapabilityCheckResult => ({ state: "verified", reason });
const notPassed = (reason: CapabilityCheckResult["reason"]): CapabilityCheckResult => ({ state: "failed", reason });
const unavailable = (reason: CapabilityCheckResult["reason"]): CapabilityCheckResult => ({ state: "unavailable", reason });

/** Rows a check cannot read without running the agent or changing it, for every installed agent. */
const UNVERIFIABLE: Results = {
  native_switch: unavailable("operation-unverifiable"),
  model_write: unavailable("operation-unverifiable"),
  hook_prompt: unavailable("operation-unverifiable"),
  pack_update: unavailable("discovery-unavailable"),
};

/** A missing agent: the install row fails, and every other row has nothing to look at. */
const MISSING: Results = Object.fromEntries(
  (["detect", "sign_in", "skills_link", "native_switch", "model_read", "model_write", "hook_prompt", "pack_update"] as const).map(
    (key) => [key, key === "detect" ? notPassed("not-installed") : unavailable("not-installed")],
  ),
);

/** What an on-demand check of each row reports on the made-up machine, with every disposition represented. */
export const syntheticCapabilityResults: Record<SyntheticAgent, Results> = {
  claude: {
    ...UNVERIFIABLE,
    detect: passed("installed"),
    sign_in: passed("signed-in"),
    skills_link: passed("links-healthy"),
    model_read: passed("settings-verified"),
  },
  codex: {
    ...UNVERIFIABLE,
    detect: passed("installed"),
    sign_in: notPassed("signed-out"),
    skills_link: notPassed("broken-links"),
    model_read: notPassed("invalid-configuration"),
  },
  gemini: {
    ...UNVERIFIABLE,
    detect: passed("installed"),
    // A configured sign-in method is a setting, never a live sign-in.
    sign_in: unavailable("auth-method-configured"),
    skills_link: unavailable("no-links"),
    model_read: unavailable("no-configuration"),
  },
  copilot: MISSING,
  opencode: {
    ...UNVERIFIABLE,
    detect: passed("installed"),
    // Saved provider connections are not provider authentication.
    sign_in: unavailable("saved-connections"),
    skills_link: passed("links-healthy"),
    model_read: notPassed("read-failed"),
  },
  antigravity: {
    ...UNVERIFIABLE,
    detect: passed("installed"),
    sign_in: unavailable("sign-in-unconfirmed"),
    skills_link: unavailable("discovery-unavailable"),
    model_read: unavailable("unsupported"),
  },
  cursor: MISSING,
};

/** Models the made-up agents offer; neutral names, not a recommendation of any real model. */
const MODELS = [{ id: "provider/model-large", recommended: true }, { id: "provider/model-small" }];
const CLAUDE_UPDATE = { id: "synthetic-claude-offer", mode: "exact-version" } as const;

/** `agent_maintenance` on the made-up machine: Claude Code has an update, Gemini CLI has no supported installer, and the two missing agents install. */
export function syntheticMaintenance(req: AgentMaintenanceReq): AgentMaintenanceResult {
  const id = req.agent as SyntheticAgent;
  switch (req.action) {
    case "check-update":
      if (id === "claude") return { state: "available", current_version: "2.1.332", available_version: "2.1.340", update_offer: CLAUDE_UPDATE };
      if (id === "gemini") return { state: "unavailable", reason: "manager-unavailable" };
      if (id === "antigravity") return { state: "unavailable", reason: "distribution-unverified" };
      if (id === "copilot" || id === "cursor") return { state: "unavailable", reason: "not-installed" };
      return { state: "up-to-date", current_version: syntheticAgents[id].version ?? undefined };
    case "install":
      return id === "gemini" ? { state: "unavailable", reason: "manager-unavailable" } : { state: "done" };
    case "update":
      return id === "claude" && req.update_offer === CLAUDE_UPDATE.id
        ? { state: "done" } : { state: "unavailable", reason: "update-offer-stale" };
    case "list-models":
      if (id === "gemini" || id === "antigravity") return { state: "unavailable", reason: "models-unavailable" };
      return { state: "ready", models: MODELS, current_model: id === "claude" ? "provider/model-small" : undefined };
    case "use-model":
      if (id === "opencode") return { state: "unavailable", reason: "model-write-unavailable" };
      return { state: "done", current_model: req.model };
  }
}

/** The agent as a fresh check reports it after an install: found, with a version. */
export function syntheticInstalled(id: AgentId): AgentStatusDto {
  const agent = syntheticAgents[id as SyntheticAgent];
  return { ...agent, installed: true, status: "sign-in-unknown", version: "1.0.0", source: "/usr/local/bin/" + id, checked_at: "2026-11-30T09:05:00Z" };
}

/** Team Workflow with Gemini installed and its sign-in unknown, so "Research and build" can be chosen. */
export const syntheticWorkflow: WorkflowDto = {
  ...sampleWorkflow.legacy,
  agents: sampleWorkflow.legacy.agents.map((agent) =>
    agent.id === "gemini" || agent.id === "opencode" || agent.id === "antigravity"
      ? { ...agent, installed: true, sign_in: "unknown", disabled_reason: null }
      : agent,
  ),
  presets: sampleWorkflow.legacy.presets.map((preset) => ({ ...preset, disabled_reason: null })),
};

const [wikiCard, , jevCard] = sampleProjectTools.tools as [ProjectToolDto, ProjectToolDto, ProjectToolDto];

function tools(impact: ProjectToolDto): ProjectToolsDto {
  return { project_id: syntheticProjects.web.id, tools: [wikiCard, impact, jevCard] };
}

/** The three cards with core's own wording: no map built yet, and a map file that was found but not checked. */
export const syntheticTools = {
  noMap: tools({
    id: "impact-map",
    name: "Impact Map",
    state: "ready",
    status: "Git tracks files here. No Impact Map has been built for this checkout.",
    reason: null,
    next_step: "Use Build Impact Map to create the map for this checkout.",
    paths: [],
    notes: [],
  }),
  mapFound: tools({
    id: "impact-map",
    name: "Impact Map",
    state: "map-found",
    status: "An Impact Map file exists for this checkout. OAH has not checked whether it is current.",
    reason: null,
    next_step: "Use Refresh Impact Map to bring it up to date, or Check Graphify to verify the attached graph.",
    paths: [{ label: "Map file", path: "impact/a1b2c3d4e5f60718/map.json", base: "state-dir" }],
    notes: [],
  }),
};

/** A wiki folder already in use, with Korean note names and text. */
export const syntheticWikiOverview: ProjectWikiDto = {
  ...sampleWiki.overviewReady,
  default_dir: "docs/wiki",
  configured: { dir: "docs/wiki", explicit: true },
  candidates: [{ dir: "docs/wiki", standard: true, obsidian: false, index: true, log: true }],
  target: { ...sampleWiki.overviewReady.target, dir: "docs/wiki" },
};

export const syntheticWikiSearch: WikiSearchDto = {
  project_id: syntheticProjects.web.id,
  dir: "docs/wiki",
  hits: [
    {
      file: "결정/2026-출시-계획.md",
      line: 12,
      heading: "출시 계획",
      context: "출시는 3월 첫째 주로 옮긴다. 결제 모듈 점검이 먼저다.",
    },
    { file: "index.md", line: 4, heading: null, context: "- [[2026-출시-계획]] 출시 계획" },
  ],
  truncated: false,
  files_searched: 42,
  skipped: [],
  skipped_total: 0,
};

/** The local wiki index before anything was built on this machine. */
export const syntheticWikiIndexStatus: WikiIndexReply = {
  project_id: syntheticProjects.web.id,
  action: "status",
  ok: true,
  state: "not_built",
  mode: "none",
};
