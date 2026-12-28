import type {
  AgentMaintenanceReq,
  AgentStatusDto,
  AgentsChangedDto,
  AgentsProbeReq,
  AppInfoDto,
  ApplyProjectSkillDto,
  ApplyProjectSkillReq,
  ApplyUserSkillReq,
  CliPathStatusDto,
  DiscoverSkillsReq,
  ErrorDto,
  ItemMetaDto,
  NoticeDto,
  ProjectDto,
  ProjectToolsApplyReq,
  ProjectToolsDto,
  ProjectToolsEdit,
  ProjectToolsPlanDto,
  ProjectToolsPlanReq,
  ProjectToolsSettingsDto,
  ProjectWikiDto,
  RecordItemUsageReq,
  SetItemLabelsReq,
  SkillPluginMetaListDto,
  ToolSettingValue,
  RefreshDto,
  ReviewResultDto,
  RulesSyncReq,
  SettingsDto,
  SkillCandidatesDto,
  SkillDestinationDto,
  SkillDestinationsReq,
  SettingsEdit,
  StagesSetDto,
  StagesSetReq,
  StartReviewReq,
  PresetApplyReq,
  TaskEvent,
  TaskSnapshotDto,
  WikiActionReq,
  WikiApplyDto,
  WikiApplyReq,
  WikiPlanDto,
  WikiSearchDto,
  WikiSearchReq,
  WikiNoteReq,
  ImpactQueryReq,
  WikiIndexInput,
  WikiIndexReply,
  WikiImportInput,
  WikiImportReply,
  WikiImportRow,
  WikiImportRunDto,
  WikiImportRunReq,
  WorkflowDto,
  WorkflowProjectReq,
} from "../../src/contract";
import type { StarterEngine } from "../../src/starterSkills";
import type {
  BridgeOpenMacosSettingsReq,
  BridgeSetReq,
  BridgeSettingsDto,
  BridgeSetupPhase,
  BridgeSetupReq,
  BridgeWorkerAccessDto,
  BridgeWorkerAccessReq,
} from "../../src/bridgeContract";
import type { JevAction, JevActionReq, JevDeviceInput, JevDeviceReply, JevReply, JevScope, JevScopeName } from "../../src/jevContract";
import type { GraphOpenReq, ScanChanged, Transport } from "../../src/transport/types";
import type { OpenRecentReq, ProjectActivityReq, RecentProjectDto, ReleaseLeaseReq } from "../../src/projectActivity";
import type { GithubTrendingDto, GithubTrendingReq, PluginApplyReq, PluginListDto } from "../../src/pluginContract";
import type { SupervisorEvent, SupervisorStatusDto } from "../../src/supervisorContract";
import appInfo from "../../../../../crates/oah-core/tests/dto_samples/app/app_info.json";
import settings from "../../../../../crates/oah-core/tests/dto_samples/app/settings.json";
import project from "../../../../../crates/oah-core/tests/dto_samples/project/git_legacy.json";
import claudeError from "../../../../../crates/oah-core/tests/dto_samples/agents/status-claude-error.json";
import codexSignedOut from "../../../../../crates/oah-core/tests/dto_samples/agents/status-codex-signed-out.json";
import copilotDocs from "../../../../../crates/oah-core/tests/dto_samples/agents/status-copilot-docs.json";
import cursorMissing from "../../../../../crates/oah-core/tests/dto_samples/agents/status-cursor-missing.json";
import agentsChanged from "../../../../../crates/oah-core/tests/dto_samples/agents/agents-changed.json";
import probeRequest from "../../../../../crates/oah-core/tests/dto_samples/agents/probe-request.json";
import workflowLegacy from "../../../../../crates/oah-core/tests/dto_samples/workflow/sections_show_legacy.json";
import stagesUpgraded from "../../../../../crates/oah-core/tests/dto_samples/workflow/stages_set_upgraded.json";
import projectTools from "../../../../../crates/oah-core/tests/dto_samples/workflow/project_tools_status.json";
import wikiOverviewChoose from "../../../../../crates/oah-core/tests/dto_samples/wiki/overview_choose.json";
import wikiOverviewNone from "../../../../../crates/oah-core/tests/dto_samples/wiki/overview_none.json";
import wikiOverviewReady from "../../../../../crates/oah-core/tests/dto_samples/wiki/overview_ready.json";
import wikiPlanSetup from "../../../../../crates/oah-core/tests/dto_samples/wiki/plan_setup_adopt.json";
import wikiPlanCopy from "../../../../../crates/oah-core/tests/dto_samples/wiki/plan_copy.json";
import wikiApplyDone from "../../../../../crates/oah-core/tests/dto_samples/wiki/apply_done.json";
import wikiApplyStopped from "../../../../../crates/oah-core/tests/dto_samples/wiki/apply_stopped.json";
import wikiApplySettingsStale from "../../../../../crates/oah-core/tests/dto_samples/wiki/apply_settings_stale.json";
import wikiSearch from "../../../../../crates/oah-core/tests/dto_samples/wiki/search.json";
import { sampleImpactQuery, sampleWikiNote } from "./explorerSamples";

/** The shared Team Workflow samples (crates/oah-core/tests/dto_samples/workflow), byte-compared by core's own test. */
export const sampleWorkflow = {
  legacy: workflowLegacy as WorkflowDto,
  upgraded: stagesUpgraded as StagesSetDto,
};

/** The shared core samples (crates/oah-core/tests/dto_samples/agents), byte-compared by core's own test. */
export const sampleAgents = {
  claudeError: claudeError as AgentStatusDto,
  codexSignedOut: codexSignedOut as AgentStatusDto,
  copilotDocs: copilotDocs as AgentStatusDto,
  cursorMissing: cursorMissing as AgentStatusDto,
  changed: agentsChanged as AgentsChangedDto,
  probeRequest: probeRequest as AgentsProbeReq,
};

/** The shared project tool cards (same folder), byte-compared by core's own test. */
export const sampleProjectTools = projectTools as ProjectToolsDto;

/** The shared Project Wiki samples (crates/oah-core/tests/dto_samples/wiki), byte-compared by core's own test. */
export const sampleWiki = {
  overviewChoose: wikiOverviewChoose as ProjectWikiDto,
  overviewNone: wikiOverviewNone as ProjectWikiDto,
  overviewReady: wikiOverviewReady as ProjectWikiDto,
  planSetup: wikiPlanSetup as WikiPlanDto,
  planCopy: wikiPlanCopy as WikiPlanDto,
  applyDone: wikiApplyDone as WikiApplyDto,
  applyStopped: wikiApplyStopped as WikiApplyDto,
  applySettingsStale: wikiApplySettingsStale as WikiApplyDto,
  search: wikiSearch as WikiSearchDto,
};

/** Synthetic candidate documents of the fake project: three Markdown and text files, a quick complete scan. */
export const sampleImportPaths = ["README.md", "docs/design.md", "notes/meeting.txt"];

/** A local preview row for one path: its file name as the title and its first folder as the topic. */
export function sampleImportRow(path: string, topic?: string): WikiImportRow {
  const parts = path.split("/");
  return {
    path,
    title: parts[parts.length - 1]!.replace(/\.[^.]+$/, ""),
    topic: topic ?? (parts.length > 1 ? parts[0]! : "Project"),
    summary: `Summary of ${path}.`,
  };
}

/** What a synthetic core answers for one import step; the plan ID names the paths and the draft it was made from. */
export function sampleImportReply(project_id: string, input: WikiImportInput): WikiImportReply {
  switch (input.action) {
    case "scan":
      return {
        project_id,
        action: "scan",
        folder: input.folder ?? null,
        paths: sampleImportPaths.filter((path) => !input.folder || path.startsWith(`${input.folder}/`)),
        truncated: false,
        batch_limit: 24,
        needs_selection: false,
      };
    case "plan":
      return {
        project_id,
        action: "plan",
        plan_id: `import:${JSON.stringify([input.paths, input.draft ?? null])}`,
        note_path: "docs/wiki/source-documents-1.md",
        index_path: "docs/wiki/index.md",
        rows: input.paths.map((path) => sampleImportRow(path)),
        already_imported: false,
      };
    case "options":
      return { project_id, action: "options", agents: [{ id: "claude", name: "Claude Code" }], jev: "off" };
    case "agent-request":
      return { project_id, action: "agent-request", agent: input.agent, prompt: `Organize ${input.paths.length} excerpts. Reply with JSON.` };
    case "apply":
      return { project_id, action: "apply", note_path: "docs/wiki/source-documents-1.md", index_path: "docs/wiki/index.md", count: input.paths.length, changed: true };
  }
}

/** The saved settings the fake plans from: a current-format file that gives only the wiki folder. */
export const sampleToolSettings: ProjectToolsSettingsDto = {
  wiki: { dir: { value: "docs/wiki", explicit: true } },
  impact: {
    wiki_dirs: { value: ["docs/wiki"], explicit: false },
    graph_file: { value: "graphify-out/graph.json", explicit: false },
    rerank: { value: false, explicit: false },
  },
  jev: { enabled: { value: false, explicit: false }, provider: { value: "", explicit: false } },
  managed: {
    wiki_index: {
      managed: { value: false, explicit: false },
      exclude: { value: [], explicit: false },
      embedding_model: { value: "", explicit: false },
    },
    graphify: { managed: { value: false, explicit: false } },
  },
};

const SETTING_ACCESSORS: Record<ProjectToolsEdit["kind"], [string, (s: ProjectToolsSettingsDto) => { value: ToolSettingValue; explicit: boolean }]> = {
  "wiki-dir": ["wiki.dir", (s) => s.wiki.dir],
  "impact-wiki-dirs": ["impact.wiki_dirs", (s) => s.impact.wiki_dirs],
  "impact-graph-file": ["impact.graph_file", (s) => s.impact.graph_file],
  "impact-rerank": ["impact.rerank", (s) => s.impact.rerank],
  "jev-enabled": ["rerank.enabled", (s) => s.jev.enabled],
  "wiki-index-managed": ["project_tools.wiki_index.managed", (s) => s.managed.wiki_index.managed],
  "wiki-index-exclude": ["project_tools.wiki_index.exclude", (s) => s.managed.wiki_index.exclude],
  "wiki-index-embedding-model": ["project_tools.wiki_index.embedding_model", (s) => s.managed.wiki_index.embedding_model],
  "graphify-managed": ["project_tools.graphify.managed", (s) => s.managed.graphify.managed],
};

/** Like core's plan for a current-format file: one before/after row per edit, an ID that names the edits. */
export function samplePlan(projectId: string, edits: ProjectToolsEdit[], extra: Partial<ProjectToolsPlanDto> = {}): ProjectToolsPlanDto {
  return {
    project_id: projectId,
    plan_id: `plan:${JSON.stringify(edits)}`,
    config_path: ".oah/config.toml",
    settings: sampleToolSettings,
    optional: [],
    changes: edits.map((edit) => {
      const [key, read] = SETTING_ACCESSORS[edit.kind];
      const now = read(sampleToolSettings);
      return { key, before: now.explicit ? now.value : null, after: edit.value };
    }),
    kept: [],
    upgrade: null,
    backup: null,
    notices: [],
    ...extra,
  };
}

/** Synthetic previews of the four features, worded as core words them. No real field list or limit is implied. */
export const sampleJevScopes: Record<JevScopeName, JevScope> = {
  impact: {
    scope: "impact", title: "Impact row order", sends: ["One request per run with at most 20 rows."],
    labels: ["project-relative path", "line", "binding", "kind/layer"], never: ["file contents", "the query", "row details"], bounds: { requests: 1 },
  },
  skills: { scope: "skills", title: "Skill ordering", sends: ["The request text and up to 20 candidate skill names."], bounds: { candidates: 20 } },
  difficulty: { scope: "difficulty", title: "Difficulty advice", sends: ["The Intent and request text, cut to 4000 characters."], bounds: { characters: 4000 } },
  model: { scope: "model", title: "Model choice", sends: ["The request text and the candidate model names."], bounds: { candidates: 8 } },
};

/** The features a fake preview token covers: `v1:<a,b>:fake-token`. */
const tokenScopes = (token: string) => (token.split(":")[1] ?? "").split(",").filter(Boolean) as JevScopeName[];

/**
 * What core answers for each Jev action by default: an official destination, nothing approved, no stored key. A
 * prepare answers for the features it names (Impact alone when it names none); an enable saves what its token covers.
 */
export function sampleJevReply(project_id: string, kind: JevAction, input?: JevActionReq["input"]): JevReply {
  const destination = { kind: "official" as const, url: "https://api.typesafe.ai/v1/systemone", model: "example-model" };
  const base = { project_id, ok: true };
  switch (kind) {
    case "status":
      return { ...base, action: "status", status: "ok", destination, consent: "none", scopes: [] };
    case "key-state":
      return { ...base, action: "key-state", status: "ok", key_state: { environment: false, device: "missing" } };
    case "prepare": {
      const asked: readonly JevScopeName[] = input?.kind === "prepare" && input.scopes ? input.scopes : ["impact"];
      return {
        ...base, action: "prepare", status: "ready", destination, token: "v1:" + asked.join(",") + ":fake-token",
        scopes: asked.map((name) => sampleJevScopes[name]),
      };
    }
    case "enable": {
      const saved = input?.kind === "enable" ? tokenScopes(input.token) : ["impact" as const];
      return { ...base, action: "enable", status: "enabled", scopes: saved.map((scope) => ({ scope, state: "granted" as const })) };
    }
    case "disable":
      return { ...base, action: "disable", status: "disabled" };
    case "store-key":
      return { ...base, action: "store-key", status: "added" };
    case "delete-key":
      return { ...base, action: "delete-key", status: "removed" };
    case "prepare-test":
      return { ...base, action: "prepare-test", status: "ready", destination, token: "v1:probe:fake-token", requests: 1, timeout_seconds: 10 };
    case "test":
      return { ...base, action: "test", status: "ok", source: "device" };
    case "auto-status":
    case "auto-disable":
      return { ...base, action: kind, status: "ok", auto_enabled: false };
    case "auto-enable":
      return { ...base, action: kind, status: "ok", auto_enabled: true };
  }
}

export const sampleAppInfo = appInfo as AppInfoDto;
export const sampleProject = project as ProjectDto;
export const sampleSettings = settings as SettingsDto;

export interface Deferred<T> {
  promise: Promise<T>;
  resolve(value: T): void;
  reject(error: unknown): void;
}

export function deferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

export interface FakeTransport extends Transport {
  calls: string[];
  /** What `project_recent` answers without an override, newest first. */
  recent: RecentProjectDto[];
  /** The project each remembered ID opens as; an ID without one is refused like core refuses an unknown entry. */
  recentProjects: Record<string, ProjectDto>;
  /** Every `project_open_recent` request, in order. */
  openRecentRequests: OpenRecentReq[];
  /** Every `project_activity` request, in order. Without an override each one answers that no activity source is set up. */
  activityRequests: ProjectActivityReq[];
  /** Every `project_release_lease` request, in order. */
  releaseLeaseRequests: ReleaseLeaseReq[];
  settingsEdits: SettingsEdit[][];
  /** Replace a handler to control timing or failure of one command. */
  override: Partial<Transport>;
  emitRefresh(event: TaskEvent<RefreshDto>): void;
  emitNotice(notice: NoticeDto): void;
  emitScan(change: ScanChanged): void;
  /** What the session cache holds; `agents_list` answers with it. */
  agents: AgentStatusDto[];
  /** Every `start_agents_probe` request, in order. */
  probeRequests: AgentsProbeReq[];
  /** Every `agent_maintenance` request, in order. Without an override each one answers `unavailable`. */
  maintenanceRequests: AgentMaintenanceReq[];
  /** Sends an event to the channel of the newest agents probe start. */
  emitProbe(event: TaskEvent<AgentStatusDto[]>): void;
  emitAgentsChanged(change: AgentsChangedDto): void;
  /** Whether an agents-changed subscription is live. */
  agentsSubscribed(): boolean;
  workflowRequests: WorkflowProjectReq<StagesSetReq | PresetApplyReq | RulesSyncReq>[];
  /** Every `start_review` request, in order. */
  reviewRequests: StartReviewReq[];
  /** Every `project_tools_plan` and `project_tools_apply` request, in order. */
  toolsPlanRequests: WorkflowProjectReq<ProjectToolsPlanReq>[];
  toolsApplyRequests: WorkflowProjectReq<ProjectToolsApplyReq>[];
  /** Every `project_jev_action` request, in order (a store-key request holds the fake key the test typed). */
  jevRequests: JevActionReq[];
  deviceJevRequests: JevDeviceInput[];
  /** Every `bridge_get` and `bridge_set` call, in order, with the `req` the production transport would send. */
  bridgeRequests: ({ command: "bridge_get"; req: Record<string, never> } | { command: "bridge_set"; req: BridgeSetReq })[];
  /** The device-wide Bridge on Gemini setting the fake core holds; a new device is off with no checkout. */
  bridge: BridgeSettingsDto;
  /** Every `bridge_setup` call, in order, with the `req` the production transport would send. */
  bridgeSetupRequests: BridgeSetupReq[];
  /**
   * The phase the fake core answers to `bridge_setup` without an override: `off` while the setting is off, otherwise
   * this value (`ready` by default). Nothing reaches Chrome or Gemini.
   */
  bridgeSetupPhase: BridgeSetupPhase;
  /** Optional `macos_adhoc_signed` flag returned by `bridgeSetup` when no override is set. */
  bridgeSetupMacosAdhocSigned?: boolean;
  /** Every `bridge_open_macos_settings` call, in order, with the allowlisted pane requested. */
  bridgeMacosSettingsRequests: BridgeOpenMacosSettingsReq[];
  /** Count of `app_restart` calls received. */
  appRestartRequests: number;
  /** Every `bridge_worker_access` call, in order, with the `req` the production transport would send. */
  bridgeWorkerAccessRequests: BridgeWorkerAccessReq[];
  /** Project IDs whose OAH-launched agents may use the bridge; none is allowed until an `allow` arrives. */
  bridgeWorkerAllowed: Set<string>;
  /** Every `cli_path_status` and `cli_path_install` call, in order, with the `req` the production transport would send. */
  cliPathRequests: { command: "cli_path_status" | "cli_path_install"; req: Record<string, never> }[];
  /**
   * What the fake core answers to `cli_path_status` without an override; a new device has no registration. An install
   * without an override registers `/opt/oah-fixtures/test/.local/bin/oah` from `not-installed` and answers any other state as it is.
   */
  cliPath: CliPathStatusDto;
  /** Every `starter_skills_status` and `install_starter_skills` call, in order, with the `req` the production transport would send. */
  starterRequests: ({ command: "starter_skills_status"; req: Record<string, never> } | { command: "install_starter_skills"; req: { engine: StarterEngine } })[];
  /** What the fake core's user skills folders hold; a new device has none of the four. An install fills the missing ones and keeps `occupied` as it is. */
  starterGroups: { engine: StarterEngine; skills: { name: string; status: "missing" | "present" | "occupied" }[] }[];
  /** Every `graph_open` request, in order, with the fields the production transport would send. */
  graphOpenRequests: GraphOpenReq[];
  wikiIndexRequests: WorkflowProjectReq<WikiIndexInput>[];
  /** Sends one event to the n-th (default: latest) local wiki index task channel. */
  emitWikiIndex(event: TaskEvent<WikiIndexReply>, index?: number): void;
  /** Every `apply_project_skill` request, in order. */
  applyRequests: ApplyProjectSkillReq[];
  /** Every `project_wiki_plan`, `start_project_wiki_apply` and `project_wiki_search` request, in order. */
  wikiPlanRequests: WorkflowProjectReq<WikiActionReq>[];
  wikiApplyRequests: WorkflowProjectReq<WikiApplyReq>[];
  wikiSearchRequests: WorkflowProjectReq<WikiSearchReq>[];
  /** Every `project_wiki_note` and `project_impact_query` request, in order. */
  wikiNoteRequests: WorkflowProjectReq<WikiNoteReq>[];
  impactQueryRequests: WorkflowProjectReq<ImpactQueryReq>[];
  /** Every `project_wiki_import` request, in order. */
  wikiImportRequests: WorkflowProjectReq<WikiImportInput>[];
  /** Every `start_project_wiki_import` request, in order. */
  wikiImportRunRequests: WorkflowProjectReq<WikiImportRunReq>[];
  /** Sends an event to the channel of the integration start at `index` (default: the newest). */
  emitWikiImportRun(event: TaskEvent<WikiImportRunDto>, index?: number): void;
  /** Sends an event to the channel of the wiki apply start at `index` (default: the newest). */
  emitWikiApply(event: TaskEvent<WikiApplyDto>, index?: number): void;
  /** Sends an event to the channel of the review start at `index` (default: the newest). */
  emitReview(event: TaskEvent<ReviewResultDto>, index?: number): void;
  /** Every `start_skill_discovery` request, in order. */
  discoveryRequests: DiscoverSkillsReq[];
  /** Sends an event to the channel of the discovery start at `index` (default: the newest). */
  emitDiscovery(event: TaskEvent<SkillCandidatesDto>, index?: number): void;
  /** Every `skill_destinations` request, in order. */
  destinationRequests: SkillDestinationsReq[];
  /** Every `apply_user_skill` request, in order. */
  userApplyRequests: ApplyUserSkillReq[];
  /** Persisted custom labels and usage telemetry held by the fake core, keyed by canonical item key. */
  skillPluginMeta: Map<string, ItemMetaDto>;
  /** Every `skill_plugin_meta_set_labels` request, in order. */
  skillPluginMetaLabelRequests: SetItemLabelsReq[];
  /** Every `skill_plugin_meta_record_usage` request, in order. */
  skillPluginMetaUsageRequests: RecordItemUsageReq[];
  /** Every `plugin_apply` request, in order. Without an override each one answers `unavailable`. */
  pluginApplyRequests: PluginApplyReq[];
  /** Every `github_trending` request, in order. */
  trendingRequests: GithubTrendingReq[];
  /** Every repository `open_github_repository` was asked to open, in order. */
  openedRepositories: string[];
  /** Current Supervisor status returned by `supervisorStatus` without an override. */
  supervisorState: SupervisorStatusDto;
  emitSupervisorEvent(event: SupervisorEvent): void;
  emitSupervisorChanged(): void;
}

/** An empty but successful plugin read: the agent answered and reports no plugins. */
export const emptyPlugins: PluginListDto = { status: "ready", message: null, plugins: [] };

/** What the fake answers for the GitHub ranking unless a test says otherwise: a live, empty list. */
export const emptyTrending: GithubTrendingDto = { status: "live", fetched_at_ms: Date.UTC(2026, 11, 2, 1, 0, 0), next_refresh_at_ms: null, message: null, repositories: [] };

const SKILL_FOLDERS = { claude: ".claude/skills", codex: ".agents/skills" } as const;

/** The review a skill folder holds after the writes the fake answered, if any. */
export type Holding = (scope: "project" | "user", engine: "claude" | "codex", project: string | null) => ReviewResultDto | undefined;

/**
 * What core's `skill_destinations` answers for a review the fake has seen finish: user Claude Code and Codex, then the
 * open project's, each refused the way core refuses it, and each folder as `holding` says (empty by default).
 */
export function sampleDestinations(result: ReviewResultDto | undefined, project: ProjectDto | null, holding: Holding = () => undefined): SkillDestinationDto[] {
  const name = result?.record.frontmatter.name ?? "";
  /** A destination that can take a review: empty, this review, an older review of its source, or another source. */
  const place = (scope: "project" | "user", engine: "claude" | "codex", path: string): SkillDestinationDto => {
    const row: SkillDestinationDto = { scope, engine, ...(scope === "project" && project ? { project: project.id } : {}), path, state: "vacant" };
    const held = holding(scope, engine, project?.id ?? null);
    if (!held || !result) return row;
    if (held.record.id === result.record.id) return { ...row, state: "installed", installed_review_id: held.record.id };
    const same = held.record.source.locator === result.record.source.locator && held.record.source.path === result.record.source.path;
    if (same) return { ...row, state: "update", installed_review_id: held.record.id };
    return {
      ...row,
      state: "occupied",
      installed_review_id: held.record.id,
      reason: {
        code: "OAH_SKILL_SOURCE_MISMATCH",
        message: "The new review must match the original GitHub source.",
        hint: "Refresh Installed, then review the skill from its source again.",
      },
    };
  };
  const refusal = (engine: "claude" | "codex"): ErrorDto | null => {
    if (!result) {
      return {
        code: "OAH_SKILL_REVIEW_MISSING",
        message: "The named review could not be found. Review the skill again.",
        hint: "Review the skill again under the current project policy.",
      };
    }
    if (result.gate.result === "block") {
      const detail = (result.gate.reasons ?? []).map((reason) => reason.detail).join(". ");
      return { code: "OAH_SKILL_INSTALL_BLOCKED", message: detail, hint: "Review the skill again under the current project policy." };
    }
    if (result.gate.compatible !== undefined && !result.gate.compatible.includes(engine)) {
      return {
        code: "OAH_SKILL_TARGET_INCOMPATIBLE",
        message: `This skill is incompatible with ${engine}`,
        hint: null,
      };
    }
    return null;
  };
  const rows: SkillDestinationDto[] = [];
  for (const engine of ["claude", "codex"] as const) {
    const reason = refusal(engine);
    rows.push(reason ? { scope: "user", engine, state: "unavailable", reason } : place("user", engine, `~/${SKILL_FOLDERS[engine]}/${name}`));
  }
  for (const engine of ["claude", "codex"] as const) {
    if (!project) {
      rows.push({
        scope: "project",
        engine,
        state: "unavailable",
        reason: { code: "OAH_PROJECT_NOT_OPEN", message: "Open a project to apply a reviewed skill.", hint: "Open a project folder first." },
      });
      continue;
    }
    const reason = refusal(engine);
    rows.push(
      reason
        ? { scope: "project", engine, project: project.id, state: "unavailable", reason }
        : place("project", engine, `${project.root}/${SKILL_FOLDERS[engine]}/${name}`),
    );
  }
  return rows;
}

export function createFakeTransport(initial: { project?: ProjectDto | null; tasks?: TaskSnapshotDto[] } = {}): FakeTransport {
  let current: SettingsDto = {
    ...sampleSettings,
    ui: { theme: "auto", quick_start_dismissed: false },
  };
  // Like core: start_refresh while a refresh runs joins it and returns the same id.
  let runningRefresh: string | null =
    initial.tasks?.find((task) => task.kind === "refresh" && task.state === "running")?.id ?? null;
  let refreshSink: ((event: TaskEvent<RefreshDto>) => void) | null = null;
  let noticeSink: ((notice: NoticeDto) => void) | null = null;
  let scanSink: ((change: ScanChanged) => void) | null = null;
  let probeSink: ((event: TaskEvent<AgentStatusDto[]>) => void) | null = null;
  let agentsSink: ((change: AgentsChangedDto) => void) | null = null;
  const supervisorEventSinks = new Set<(event: SupervisorEvent) => void>();
  const supervisorChangedSinks = new Set<() => void>();
  const reviewSinks: Array<(event: TaskEvent<ReviewResultDto>) => void> = [];
  const discoverySinks: Array<(event: TaskEvent<SkillCandidatesDto>) => void> = [];
  // What the destinations probe reads, like core: the reviews that finished and the project that is open.
  const reviewed = new Map<string, ReviewResultDto>();
  let openProject: ProjectDto | null = initial.project ?? null;
  // What each skill folder holds after the writes the fake answered, like core's receipts.
  const holds = new Map<string, ReviewResultDto>();
  const slot = (scope: "project" | "user", project: string | null, engine: string, name: string) => JSON.stringify([scope, project, engine, name]);
  /** Notes a write's answer on the side, so the answer reaches the app exactly as before. */
  const noteWrite = (
    scope: "project" | "user",
    project: string | null,
    req: { engine: "claude" | "codex"; review_id: string },
    answer: ApplyProjectSkillDto | Promise<ApplyProjectSkillDto>,
  ) => {
    void Promise.resolve(answer).then(
      (result) => {
        const written = reviewed.get(req.review_id);
        const name = written?.record.frontmatter.name;
        if (written && name && result.review_id === req.review_id) holds.set(slot(scope, project, req.engine, name), written);
      },
      () => undefined,
    );
  };
  const wikiSinks: Array<(event: TaskEvent<WikiApplyDto>) => void> = [];
  const importRunSinks: Array<(event: TaskEvent<WikiImportRunDto>) => void> = [];
  let probeCount = 0;
  const wikiIndexSinks: ((event: TaskEvent<WikiIndexReply>) => void)[] = [];
  const fake: FakeTransport = {
    calls: [],
    settingsEdits: [],
    override: {},
    recent: [],
    recentProjects: {},
    openRecentRequests: [],
    activityRequests: [],
    releaseLeaseRequests: [],
    async projectRecent() {
      fake.calls.push("project_recent");
      return fake.override.projectRecent ? fake.override.projectRecent() : fake.recent.map((item) => ({ ...item }));
    },
    async projectOpenRecent(req) {
      fake.calls.push("project_open_recent");
      fake.openRecentRequests.push(req);
      const answer = fake.override.projectOpenRecent ? fake.override.projectOpenRecent(req) : fake.recentProjects[req.id];
      const opened = await answer;
      if (!opened) throw { code: "OAH_PROJECT_NOT_REMEMBERED", message: "This project is not in the remembered list.", hint: null };
      openProject = opened;
      return opened;
    },
    async projectActivity(req) {
      fake.calls.push("project_activity:" + req.input.kind);
      fake.activityRequests.push(req);
      if (fake.override.projectActivity) return fake.override.projectActivity(req);
      const empty = { project_id: req.project_id, state: "unavailable" as const, reason: "no-source", truncated: false };
      return req.input.kind === "snapshot"
        ? { ...empty, kind: "snapshot", sessions: [], gates: [] }
        : { ...empty, kind: "impact", session_id: req.input.session_id, checkout: null, changed: [], first: [], second: [] };
    },
    async projectReleaseLease(req) {
      fake.calls.push("project_release_lease");
      fake.releaseLeaseRequests.push(req);
      if (fake.override.projectReleaseLease) return fake.override.projectReleaseLease(req);
    },
    async appInfo() {
      fake.calls.push("app_info");
      return fake.override.appInfo ? fake.override.appInfo() : sampleAppInfo;
    },
    async retryCliSetup() {
      fake.calls.push("retry_cli_setup");
      return fake.override.retryCliSetup ? fake.override.retryCliSetup() : sampleAppInfo;
    },
    async checkAppUpdate() {
      return fake.override.checkAppUpdate?.() ?? null;
    },
    async installAppUpdate(version) {
      await fake.override.installAppUpdate?.(version);
    },
    async projectOpenDialog() {
      fake.calls.push("project_open_dialog");
      const answer = fake.override.projectOpenDialog ? fake.override.projectOpenDialog() : sampleProject;
      // Noted on the side, so the answer reaches the app exactly as before.
      void Promise.resolve(answer).then(
        (opened) => {
          if (opened) openProject = opened;
        },
        () => undefined,
      );
      return answer;
    },
    async projectCurrent() {
      fake.calls.push("project_current");
      const answer = fake.override.projectCurrent ? fake.override.projectCurrent() : (initial.project ?? null);
      void Promise.resolve(answer).then(
        (current) => {
          openProject = current;
        },
        () => undefined,
      );
      return answer;
    },
    async skillsInstalled() {
      fake.calls.push("skills_installed");
      return fake.override.skillsInstalled ? fake.override.skillsInstalled() : [];
    },
    skillPluginMeta: new Map<string, ItemMetaDto>(),
    skillPluginMetaLabelRequests: [],
    skillPluginMetaUsageRequests: [],
    async skillPluginMetaList(): Promise<SkillPluginMetaListDto> {
      fake.calls.push("skill_plugin_meta_list");
      if (fake.override.skillPluginMetaList) return fake.override.skillPluginMetaList();
      return {
        items: Array.from(fake.skillPluginMeta.values()),
        palette: ["slate", "blue", "emerald", "amber", "rose", "violet", "cyan", "orange"],
      };
    },
    async skillPluginMetaSetLabels(req: SetItemLabelsReq): Promise<ItemMetaDto> {
      fake.calls.push(`skill_plugin_meta_set_labels:${req.key}`);
      fake.skillPluginMetaLabelRequests.push(req);
      if (fake.override.skillPluginMetaSetLabels) return fake.override.skillPluginMetaSetLabels(req);
      const prev = fake.skillPluginMeta.get(req.key);
      const next: ItemMetaDto = {
        key: req.key,
        kind: req.kind,
        labels: [...req.labels],
        usage: prev?.usage ?? { count: 0, last_used_at: null },
      };
      fake.skillPluginMeta.set(req.key, next);
      return next;
    },
    async skillPluginMetaRecordUsage(req: RecordItemUsageReq): Promise<ItemMetaDto> {
      fake.calls.push(`skill_plugin_meta_record_usage:${req.key}`);
      fake.skillPluginMetaUsageRequests.push(req);
      if (fake.override.skillPluginMetaRecordUsage) return fake.override.skillPluginMetaRecordUsage(req);
      const prev = fake.skillPluginMeta.get(req.key);
      const next: ItemMetaDto = {
        key: req.key,
        kind: req.kind,
        labels: prev?.labels ?? [],
        usage: {
          count: (prev?.usage.count ?? 0) + 1,
          last_used_at: new Date().toISOString(),
        },
      };
      fake.skillPluginMeta.set(req.key, next);
      return next;
    },
    async inspectInstalledSkill(req) {
      fake.calls.push("inspect_installed_skill");
      if (!fake.override.inspectInstalledSkill) throw new Error("No skill management fixture");
      return fake.override.inspectInstalledSkill(req);
    },
    async registerSkillSource(req) {
      fake.calls.push("register_skill_source");
      if (!fake.override.registerSkillSource) throw new Error("No source registration fixture");
      return fake.override.registerSkillSource(req);
    },
    async removeInstalledSkill(req) {
      fake.calls.push("remove_installed_skill");
      if (!fake.override.removeInstalledSkill) throw new Error("No removal fixture");
      return fake.override.removeInstalledSkill(req);
    },
    async startRefresh(onEvent) {
      fake.calls.push("start_refresh");
      refreshSink = onEvent;
      if (fake.override.startRefresh) return fake.override.startRefresh(onEvent);
      runningRefresh ??= "task-1";
      return runningRefresh;
    },
    async taskCancel(id) {
      fake.calls.push(`task_cancel:${id}`);
      if (fake.override.taskCancel) await fake.override.taskCancel(id);
    },
    async tasksList() {
      fake.calls.push("tasks_list");
      return initial.tasks ?? [];
    },
    async settingsGet() {
      fake.calls.push("settings_get");
      return fake.override.settingsGet ? fake.override.settingsGet() : current;
    },
    async settingsSet(edits) {
      fake.calls.push("settings_set");
      fake.settingsEdits.push(edits);
      if (fake.override.settingsSet) return fake.override.settingsSet(edits);
      const ui = { ...current.ui };
      for (const edit of edits) {
        if (edit.key === "ui.theme") ui.theme = edit.value as typeof ui.theme;
        if (edit.key === "ui.quick_start_dismissed") ui.quick_start_dismissed = edit.value as boolean;
        if (edit.key === "ui.language") ui.language = edit.value as typeof ui.language;
      }
      current = { ...current, ui };
      return current;
    },
    async onNotice(handler) {
      noticeSink = handler;
      return () => undefined;
    },
    async onScanChanged(handler) {
      scanSink = handler;
      return () => undefined;
    },
    agents: [],
    probeRequests: [],
    async agentsList() {
      fake.calls.push("agents_list");
      return fake.override.agentsList ? fake.override.agentsList() : [...fake.agents];
    },
    async startAgentsProbe(req, onEvent) {
      fake.calls.push("start_agents_probe");
      fake.probeRequests.push(req);
      probeSink = onEvent;
      if (fake.override.startAgentsProbe) return fake.override.startAgentsProbe(req, onEvent);
      return `probe-${++probeCount}`;
    },
    maintenanceRequests: [],
    async agentMaintenance(req) {
      fake.maintenanceRequests.push(req);
      if (fake.override.agentMaintenance) return fake.override.agentMaintenance(req);
      return { state: "unavailable", reason: "manager-unavailable" };
    },
    async onAgentsChanged(handler) {
      if (fake.override.onAgentsChanged) return fake.override.onAgentsChanged(handler);
      agentsSink = handler;
      return () => {
        fake.calls.push("unlisten:agents-changed");
        if (agentsSink === handler) agentsSink = null;
      };
    },
    workflowRequests: [],
    reviewRequests: [],
    applyRequests: [],
    async applyProjectSkill(req) {
      fake.calls.push("apply_project_skill");
      fake.applyRequests.push(req);
      const answer: ApplyProjectSkillDto | Promise<ApplyProjectSkillDto> = fake.override.applyProjectSkill
        ? fake.override.applyProjectSkill(req)
        : { status: req.expected_review_id === null ? "installed" : "updated", review_id: req.review_id };
      noteWrite("project", req.project, req, answer);
      return answer;
    },
    async startReview(req, onEvent) {
      fake.calls.push("start_review");
      fake.reviewRequests.push(req);
      const sink = (event: TaskEvent<ReviewResultDto>) => {
        if (event.event === "done") reviewed.set(event.data.record.id, event.data);
        onEvent(event);
      };
      reviewSinks.push(sink);
      if (fake.override.startReview) return fake.override.startReview(req, sink);
      return `review-${reviewSinks.length}`;
    },
    emitReview: (event, index = reviewSinks.length - 1) => reviewSinks[index]?.(event),
    discoveryRequests: [],
    async startSkillDiscovery(req, onEvent) {
      fake.calls.push("start_skill_discovery");
      fake.discoveryRequests.push(req);
      discoverySinks.push(onEvent);
      if (fake.override.startSkillDiscovery) return fake.override.startSkillDiscovery(req, onEvent);
      return `discovery-${discoverySinks.length}`;
    },
    emitDiscovery: (event, index = discoverySinks.length - 1) => discoverySinks[index]?.(event),
    destinationRequests: [],
    async skillDestinations(req) {
      fake.calls.push("skill_destinations");
      fake.destinationRequests.push(req);
      if (fake.override.skillDestinations) return fake.override.skillDestinations(req);
      const result = reviewed.get(req.review_id);
      const name = result?.record.frontmatter.name ?? "";
      return sampleDestinations(result, openProject, (scope, engine, project) => holds.get(slot(scope, project, engine, name)));
    },
    userApplyRequests: [],
    async applyUserSkill(req) {
      fake.calls.push("apply_user_skill");
      fake.userApplyRequests.push(req);
      const answer: ApplyProjectSkillDto | Promise<ApplyProjectSkillDto> = fake.override.applyUserSkill
        ? fake.override.applyUserSkill(req)
        : { status: req.expected_review_id === null ? "installed" : "updated", review_id: req.review_id };
      noteWrite("user", null, req, answer);
      return answer;
    },
    async sectionsShow(req) {
      fake.calls.push("sections_show");
      return fake.override.sectionsShow ? fake.override.sectionsShow(req) : sampleWorkflow.legacy;
    },
    async stagesSet(req) {
      fake.calls.push("stages_set");
      fake.workflowRequests.push(req);
      return fake.override.stagesSet ? fake.override.stagesSet(req) : sampleWorkflow.upgraded;
    },
    async presetApply(req) {
      fake.calls.push("preset_apply");
      fake.workflowRequests.push(req);
      return fake.override.presetApply ? fake.override.presetApply(req) : sampleWorkflow.upgraded;
    },
    async workflowStatus() {
      fake.calls.push("workflow_status");
      return fake.override.workflowStatus ? fake.override.workflowStatus() : sampleWorkflow.legacy.banner;
    },
    async rulesCheck() {
      fake.calls.push("rules_check");
      return fake.override.rulesCheck ? fake.override.rulesCheck() : sampleWorkflow.legacy.rules;
    },
    async rulesSync(req) {
      fake.calls.push("rules_sync");
      fake.workflowRequests.push(req);
      return fake.override.rulesSync ? fake.override.rulesSync(req) : { synced: true, written: [], error: null };
    },
    async projectToolsStatus(req) {
      fake.calls.push("project_tools_status");
      // Like core: the answer names the project the request named.
      return fake.override.projectToolsStatus
        ? fake.override.projectToolsStatus(req)
        : { ...sampleProjectTools, project_id: req.project_id };
    },
    async startImpactMap(req, onEvent) {
      fake.calls.push("start_impact_map");
      if (fake.override.startImpactMap) return fake.override.startImpactMap(req, onEvent);
      onEvent({
        event: "done",
        data: {
          project_id: req.project_id,
          action: req.input.action,
          changed: req.input.action === "refresh",
          graph: "absent",
          refusal: null,
        },
      });
      return "task-impact";
    },
    toolsPlanRequests: [],
    toolsApplyRequests: [],
    jevRequests: [],
    deviceJevRequests: [],
    bridgeRequests: [],
    bridge: { enabled: false, checkout: null },
    bridgeSetupRequests: [],
    bridgeSetupPhase: "ready",
    bridgeSetupMacosAdhocSigned: undefined,
    bridgeMacosSettingsRequests: [],
    appRestartRequests: 0,
    bridgeWorkerAccessRequests: [],
    bridgeWorkerAllowed: new Set(),
    cliPathRequests: [],
    cliPath: { state: "not-installed", path: null },
    async cliPathStatus() {
      fake.cliPathRequests.push({ command: "cli_path_status", req: {} });
      return fake.override.cliPathStatus ? fake.override.cliPathStatus() : { ...fake.cliPath };
    },
    async cliPathInstall() {
      fake.cliPathRequests.push({ command: "cli_path_install", req: {} });
      if (fake.override.cliPathInstall) return fake.override.cliPathInstall();
      if (fake.cliPath.state === "not-installed") fake.cliPath = { state: "installed", path: "/opt/oah-fixtures/test/.local/bin/oah" };
      return { ...fake.cliPath };
    },
    starterRequests: [],
    starterGroups: (["claude", "codex"] as const).map((engine) => ({
      engine,
      skills: ["diagnosing-bugs", "tdd", "code-review", "writing-for-agents"].map((name) => ({ name, status: "missing" as const })),
    })),
    async starterSkillsStatus() {
      fake.calls.push("starter_skills_status");
      fake.starterRequests.push({ command: "starter_skills_status", req: {} });
      return fake.override.starterSkillsStatus ? fake.override.starterSkillsStatus() : fake.starterGroups.map((group) => ({ ...group, skills: group.skills.map((skill) => ({ ...skill })) }));
    },
    async installStarterSkills(req) {
      fake.calls.push("install_starter_skills");
      fake.starterRequests.push({ command: "install_starter_skills", req: { engine: req.engine } });
      if (fake.override.installStarterSkills) return fake.override.installStarterSkills(req);
      const group = fake.starterGroups.find((item) => item.engine === req.engine)!;
      group.skills = group.skills.map((skill) => (skill.status === "missing" ? { ...skill, status: "present" as const } : skill));
      return { engine: group.engine, skills: group.skills.map((skill) => ({ ...skill })) };
    },
    async bridgeGet() {
      fake.bridgeRequests.push({ command: "bridge_get", req: {} });
      return fake.override.bridgeGet ? fake.override.bridgeGet() : { ...fake.bridge };
    },
    async bridgeSet(req) {
      fake.bridgeRequests.push({ command: "bridge_set", req: { enabled: req.enabled, checkout: req.checkout } });
      if (fake.override.bridgeSet) return fake.override.bridgeSet(req);
      fake.bridge = { enabled: req.enabled, checkout: req.checkout };
      return { ...fake.bridge };
    },
    async bridgeSetup(req) {
      fake.bridgeSetupRequests.push({ action: req.action });
      if (fake.override.bridgeSetup) return fake.override.bridgeSetup(req);
      const phase = fake.bridge.enabled ? fake.bridgeSetupPhase : "off";
      return fake.bridgeSetupMacosAdhocSigned === undefined
        ? { phase }
        : { phase, macos_adhoc_signed: fake.bridgeSetupMacosAdhocSigned };
    },
    async bridgeOpenMacosSettings(req) {
      fake.bridgeMacosSettingsRequests.push({ pane: req.pane });
      if (fake.override.bridgeOpenMacosSettings) return fake.override.bridgeOpenMacosSettings(req);
    },
    async appRestart() {
      fake.appRestartRequests += 1;
      if (fake.override.appRestart) return fake.override.appRestart();
    },
    async bridgeWorkerAccess(req) {
      fake.bridgeWorkerAccessRequests.push({ project_id: req.project_id, action: req.action });
      if (fake.override.bridgeWorkerAccess) return fake.override.bridgeWorkerAccess(req);
      // Like core: only the open project's ID is accepted, and the answer names the path core knows for it.
      if (!openProject || openProject.id !== req.project_id) {
        throw { code: "OAH_BRIDGE_PROJECT_STALE", message: "That project is no longer the open project.", hint: null };
      }
      if (req.action === "allow") fake.bridgeWorkerAllowed.add(req.project_id);
      if (req.action === "revoke") fake.bridgeWorkerAllowed.delete(req.project_id);
      const allowed = fake.bridgeWorkerAllowed.has(req.project_id);
      const answer: BridgeWorkerAccessDto = { root: openProject.root, allowed, launcher: allowed ? "oah" : null };
      return answer;
    },
    async deviceJevAction(input) {
      fake.deviceJevRequests.push(input);
      if (fake.override.deviceJevAction) return fake.override.deviceJevAction(input);
      const { project_id: _project, ...reply } = sampleJevReply("", input.kind);
      return { ...reply, action: input.kind } satisfies JevDeviceReply;
    },
    async projectJevAction(req) {
      fake.calls.push("project_jev_action:" + req.input.kind);
      fake.jevRequests.push(req);
      return fake.override.projectJevAction ? fake.override.projectJevAction(req) : sampleJevReply(req.project_id, req.input.kind, req.input);
    },
    wikiIndexRequests: [],
    async startWikiIndex(req, onEvent) {
      fake.calls.push("start_wiki_index");
      fake.wikiIndexRequests.push(req);
      wikiIndexSinks.push(onEvent);
      if (fake.override.startWikiIndex) return fake.override.startWikiIndex(req, onEvent);
      return `wiki-index-${wikiIndexSinks.length}`;
    },
    emitWikiIndex: (event, index = wikiIndexSinks.length - 1) => wikiIndexSinks[index]?.(event),
    async projectToolsPlan(req) {
      fake.calls.push("project_tools_plan");
      fake.toolsPlanRequests.push(req);
      return fake.override.projectToolsPlan ? fake.override.projectToolsPlan(req) : samplePlan(req.project_id, req.input.edits);
    },
    async projectToolsApply(req) {
      fake.calls.push("project_tools_apply");
      fake.toolsApplyRequests.push(req);
      return fake.override.projectToolsApply
        ? fake.override.projectToolsApply(req)
        : { project_id: req.project_id, plan_id: req.input.plan_id, saved: true, upgraded: false, backup: null };
    },
    wikiPlanRequests: [],
    wikiApplyRequests: [],
    wikiSearchRequests: [],
    wikiNoteRequests: [],
    impactQueryRequests: [],
    async projectWikiOverview(req) {
      fake.calls.push("project_wiki_overview");
      // Like core: the answer names the project the request named.
      return fake.override.projectWikiOverview
        ? fake.override.projectWikiOverview(req)
        : { ...sampleWiki.overviewNone, project_id: req.project_id };
    },
    async projectWikiPlan(req) {
      fake.calls.push("project_wiki_plan");
      fake.wikiPlanRequests.push(req);
      if (fake.override.projectWikiPlan) return fake.override.projectWikiPlan(req);
      return { ...(req.input.action === "copy" ? sampleWiki.planCopy : sampleWiki.planSetup), project_id: req.project_id };
    },
    async startProjectWikiApply(req, onEvent) {
      fake.calls.push("start_project_wiki_apply");
      fake.wikiApplyRequests.push(req);
      wikiSinks.push(onEvent);
      if (fake.override.startProjectWikiApply) return fake.override.startProjectWikiApply(req, onEvent);
      return `wiki-apply-${wikiSinks.length}`;
    },
    emitWikiApply: (event, index = wikiSinks.length - 1) => wikiSinks[index]?.(event),
    wikiImportRequests: [],
    async projectWikiImport(req) {
      fake.calls.push(`project_wiki_import:${req.input.action}`);
      fake.wikiImportRequests.push(req);
      return fake.override.projectWikiImport ? fake.override.projectWikiImport(req) : sampleImportReply(req.project_id, req.input);
    },
    wikiImportRunRequests: [],
    async startProjectWikiImport(req, onEvent) {
      fake.calls.push("start_project_wiki_import");
      fake.wikiImportRunRequests.push(req);
      importRunSinks.push(onEvent);
      if (fake.override.startProjectWikiImport) return fake.override.startProjectWikiImport(req, onEvent);
      return `wiki-import-${importRunSinks.length}`;
    },
    emitWikiImportRun: (event, index = importRunSinks.length - 1) => importRunSinks[index]?.(event),
    async projectWikiNote(req) {
      fake.calls.push("project_wiki_note");
      fake.wikiNoteRequests.push(req);
      return fake.override.projectWikiNote ? fake.override.projectWikiNote(req) : sampleWikiNote(req.project_id, req.input.note);
    },
    async projectImpactQuery(req) {
      fake.calls.push("project_impact_query");
      fake.impactQueryRequests.push(req);
      return fake.override.projectImpactQuery ? fake.override.projectImpactQuery(req) : sampleImpactQuery(req.project_id, req.input);
    },
    async projectWikiSearch(req) {
      fake.calls.push("project_wiki_search");
      fake.wikiSearchRequests.push(req);
      return fake.override.projectWikiSearch
        ? fake.override.projectWikiSearch(req)
        : { ...sampleWiki.search, project_id: req.project_id };
    },
    async pluginsInstalled(req) {
      fake.calls.push(`plugins_installed:${req.agent}`);
      return fake.override.pluginsInstalled ? fake.override.pluginsInstalled(req) : emptyPlugins;
    },
    async pluginsDiscover(req) {
      fake.calls.push(`plugins_discover:${req.agent}`);
      return fake.override.pluginsDiscover ? fake.override.pluginsDiscover(req) : emptyPlugins;
    },
    pluginApplyRequests: [],
    async pluginApply(req) {
      fake.calls.push(`plugin_apply:${req.agent}:${req.action}`);
      fake.pluginApplyRequests.push(req);
      return fake.override.pluginApply ? fake.override.pluginApply(req) : { status: "unavailable", message: null };
    },
    trendingRequests: [],
    async githubTrending(req) {
      fake.calls.push("github_trending");
      fake.trendingRequests.push(req);
      return fake.override.githubTrending ? fake.override.githubTrending(req) : emptyTrending;
    },
    openedRepositories: [],
    async openGithubRepository(req) {
      fake.calls.push(`open_github_repository:${req.full_name}`);
      fake.openedRepositories.push(req.full_name);
      if (fake.override.openGithubRepository) await fake.override.openGithubRepository(req);
    },
    graphOpenRequests: [],
    async graphOpen(req) {
      fake.calls.push(`graph_open:${req.kind}`);
      fake.graphOpenRequests.push({ kind: req.kind, locale: req.locale, theme: req.theme });
      if (fake.override.graphOpen) await fake.override.graphOpen(req);
    },
    emitProbe: (event) => probeSink?.(event),
    emitAgentsChanged: (change) => agentsSink?.(change),
    agentsSubscribed: () => agentsSink !== null,
    emitRefresh: (event) => {
      if (event.event !== "progress") runningRefresh = null;
      refreshSink?.(event);
    },
    emitNotice: (notice) => noticeSink?.(notice),
    emitScan: (change) => scanSink?.(change),
    supervisorState: {
      state: "stopped",
      disabled_code: null,
      disabled_reason: null,
      auto_start: true,
      idle_shutdown_secs: 1800,
      daemon: null,
      workers: [],
      recent_alerts: [],
    },
    async supervisorStatus(req) {
      fake.calls.push("supervisor_status");
      return fake.override.supervisorStatus ? fake.override.supervisorStatus(req) : fake.supervisorState;
    },
    async supervisorEvents(req) {
      fake.calls.push("supervisor_events");
      return fake.override.supervisorEvents
        ? fake.override.supervisorEvents(req)
        : { next_seq: req?.since_seq ?? 0, timed_out: false, events: [] };
    },
    async supervisorInspectWorker(req) {
      fake.calls.push(`supervisor_inspect_worker:${req.worker_id}`);
      if (fake.override.supervisorInspectWorker) return fake.override.supervisorInspectWorker(req);
      throw { code: "OAH_SUP_WORKER_NOT_FOUND", message: `Unknown worker ${req.worker_id}`, hint: null };
    },
    async supervisorKillWorker(req) {
      fake.calls.push(`supervisor_kill_worker:${req.worker_id}`);
      if (fake.override.supervisorKillWorker) return fake.override.supervisorKillWorker(req);
      throw { code: "OAH_SUP_WORKER_NOT_FOUND", message: `Unknown worker ${req.worker_id}`, hint: null };
    },
    async supervisorAckAlert(req) {
      fake.calls.push(`supervisor_ack_alert:${req.seq}`);
      return fake.override.supervisorAckAlert ? fake.override.supervisorAckAlert(req) : { seq: req.seq, acked: true };
    },
    async supervisorStart() {
      fake.calls.push("supervisor_start");
      return fake.override.supervisorStart ? fake.override.supervisorStart() : fake.supervisorState;
    },
    async supervisorStop(req) {
      fake.calls.push("supervisor_stop");
      return fake.override.supervisorStop
        ? fake.override.supervisorStop(req)
        : { stopped: true, draining: false, active_workers: 0 };
    },
    async onSupervisorEvent(handler) {
      supervisorEventSinks.add(handler);
      return () => {
        supervisorEventSinks.delete(handler);
      };
    },
    async onSupervisorChanged(handler) {
      supervisorChangedSinks.add(handler);
      return () => {
        supervisorChangedSinks.delete(handler);
      };
    },
    emitSupervisorEvent: (event) => {
      for (const sink of supervisorEventSinks) sink(event);
    },
    emitSupervisorChanged: () => {
      for (const sink of supervisorChangedSinks) sink();
    },
  };
  return fake;
}
