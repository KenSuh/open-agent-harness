// 한국어: 운영 전송 계층 — 실제 Tauri invoke/Channel/event 만 사용한다 (mock·웹 저장소 없음).
import { Channel, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type {
  AgentMaintenanceResult,
  AgentStatusDto,
  AgentsChangedDto,
  AppInfoDto,
  ApplyProjectSkillDto,
  BannerDto,
  CliPathStatusDto,
  ImpactMapRunDto,
  ImpactQueryDto,
  InstalledSkillDto,
  InstalledSkillManagementDto,
  ItemMetaDto,
  LinkedSkillSourceDto,
  RemovedSkillDto,
  SkillPluginMetaListDto,
  NoticeDto,
  ProjectDto,
  ProjectToolsApplyDto,
  ProjectToolsDto,
  ProjectToolsPlanDto,
  ProjectWikiDto,
  RefreshDto,
  ReviewResultDto,
  RulesStateDto,
  SkillCandidatesDto,
  SkillDestinationDto,
  RulesSyncDto,
  SettingsDto,
  SettingsEdit,
  StagesSetDto,
  TaskEvent,
  TaskId,
  TaskSnapshotDto,
  WikiApplyDto,
  WikiPlanDto,
  WikiSearchDto,
  WikiNoteDto,
  WikiIndexReply,
  WikiImportReply,
  WikiImportRunDto,
  WorkflowDto,
} from "../contract";
import { badReply, parseProjectActivity, parseRecentProjects } from "../projectActivity";
import {
  isBridgeMacosSettingsPane,
  isBridgeSetupAction,
  isBridgeWorkerAccessAction,
  parseBridgeSetup,
  parseBridgeWorkerAccess,
  type BridgeSettingsDto,
} from "../bridgeContract";
import { badStarterReply, parseStarterInstall, parseStarterStatus } from "../starterSkills";
import type { JevDeviceReply, JevReply } from "../jevContract";
import type { GithubTrendingDto, PluginApplyDto, PluginListDto } from "../pluginContract";
import type {
  EventsBatch,
  SupervisorAckDto,
  SupervisorEvent,
  SupervisorStatusDto,
  SupervisorStopDto,
  WorkerDetail,
  WorkerSummary,
} from "../supervisorContract";
import { toErrorDto, type ScanChanged, type Transport } from "./types";

const CLI_PATH_STATES: ReadonlySet<unknown> = new Set(["not-installed", "installed", "needs-shell-setup", "conflict", "unavailable"]);

/** A CLI PATH answer with exactly the contract's two fields; anything else is refused rather than shown. */
function cliPathReply(value: unknown): CliPathStatusDto {
  if (typeof value === "object" && value !== null && !Array.isArray(value)) {
    const { state, path } = value as Record<string, unknown>;
    if (CLI_PATH_STATES.has(state) && (path === null || (typeof path === "string" && path !== ""))) {
      return { state: state as CliPathStatusDto["state"], path: path as string | null };
    }
  }
  throw { code: "UI_CLI_PATH_REPLY_INVALID", message: "OAH could not read the state of the 'oah' command.", hint: null };
}

/** Every command takes exactly one argument named `req` (CONTRACTS C3). */
async function call<T>(command: string, req: object = {}, extra: object = {}): Promise<T> {
  try {
    return await invoke<T>(command, { req, ...extra });
  } catch (error) {
    throw toErrorDto(error);
  }
}

export function createTauriTransport(): Transport {
  return {
    appInfo: () => call<AppInfoDto>("app_info"),
    retryCliSetup: () => call<AppInfoDto>("retry_cli_setup"),
    checkAppUpdate: () => call<{ readonly version: string } | null>("check_app_update"),
    installAppUpdate: (version) => call<void>("install_app_update", { version }),
    projectOpenDialog: () => call<ProjectDto | null>("project_open_dialog"),
    projectCurrent: () => call<ProjectDto | null>("project_current"),
    // Every list is the latest answer; a reply of any other shape is refused rather than shown.
    async projectRecent() {
      const list = parseRecentProjects(await call<unknown>("project_recent"));
      if (!list) throw badReply();
      return list;
    },
    // Only the stored ID goes out, whatever else the caller's object holds.
    projectOpenRecent: (req) => call<ProjectDto>("project_open_recent", { id: req.id }),
    async projectActivity(req) {
      const input = req.input.kind === "snapshot"
        ? { kind: "snapshot" as const }
        : { kind: "impact" as const, session_id: req.input.session_id, secondary: req.input.secondary };
      const reply = parseProjectActivity(await call<unknown>("project_activity", { project_id: req.project_id, input }));
      if (!reply || reply.kind !== input.kind) throw badReply();
      return reply;
    },
    async projectReleaseLease(req) {
      await call<unknown>("project_release_lease", {
        project_id: req.project_id,
        session_id: req.session_id,
        task: req.task,
      });
    },
    startRefresh(onEvent) {
      const channel = new Channel<TaskEvent<RefreshDto>>();
      channel.onmessage = onEvent;
      return call<TaskId>("start_refresh", {}, { onEvent: channel });
    },
    taskCancel: async (id) => {
      await call<unknown>("task_cancel", { id });
    },
    tasksList: () => call<TaskSnapshotDto[]>("tasks_list"),
    settingsGet: () => call<SettingsDto>("settings_get"),
    settingsSet: (edits: SettingsEdit[]) => call<SettingsDto>("settings_set", { edits }),
    agentsList: () => call<AgentStatusDto[]>("agents_list"),
    startAgentsProbe(req, onEvent) {
      const channel = new Channel<TaskEvent<AgentStatusDto[]>>();
      channel.onmessage = onEvent;
      return call<TaskId>("start_agents_probe", req, { onEvent: channel });
    },
    agentMaintenance: (req) => call<AgentMaintenanceResult>("agent_maintenance", req),
    startReview(req, onEvent) {
      const channel = new Channel<TaskEvent<ReviewResultDto>>();
      channel.onmessage = onEvent;
      return call<TaskId>("start_review", req, { onEvent: channel });
    },
    skillsInstalled: () => call<InstalledSkillDto[]>("skills_installed"),
    skillPluginMetaList: () => call<SkillPluginMetaListDto>("skill_plugin_meta_list"),
    skillPluginMetaSetLabels: (req) => call<ItemMetaDto>("skill_plugin_meta_set_labels", req),
    skillPluginMetaRecordUsage: (req) => call<ItemMetaDto>("skill_plugin_meta_record_usage", req),
    inspectInstalledSkill: (req) => call<InstalledSkillManagementDto>("inspect_installed_skill", req),
    registerSkillSource: (req) => call<LinkedSkillSourceDto>("register_skill_source", req),
    removeInstalledSkill: (req) => call<RemovedSkillDto>("remove_installed_skill", req),
    applyProjectSkill: (req) => call<ApplyProjectSkillDto>("apply_project_skill", req),
    startSkillDiscovery(req, onEvent) {
      const channel = new Channel<TaskEvent<SkillCandidatesDto>>();
      channel.onmessage = onEvent;
      return call<TaskId>("start_skill_discovery", req, { onEvent: channel });
    },
    skillDestinations: (req) => call<SkillDestinationDto[]>("skill_destinations", req),
    applyUserSkill: (req) => call<ApplyProjectSkillDto>("apply_user_skill", req),
    sectionsShow: (req) => call<WorkflowDto>("sections_show", req),
    stagesSet: (req) => call<StagesSetDto>("stages_set", req),
    presetApply: (req) => call<StagesSetDto>("preset_apply", req),
    workflowStatus: () => call<BannerDto>("workflow_status"),
    rulesCheck: () => call<RulesStateDto>("rules_check"),
    rulesSync: (req) => call<RulesSyncDto>("rules_sync", req),
    projectToolsStatus: (req) => call<ProjectToolsDto>("project_tools_status", req),
    startImpactMap(req, onEvent) {
      const channel = new Channel<TaskEvent<ImpactMapRunDto>>();
      channel.onmessage = onEvent;
      return call<TaskId>("start_impact_map", req, { onEvent: channel });
    },
    projectToolsPlan: (req) => call<ProjectToolsPlanDto>("project_tools_plan", req),
    projectToolsApply: (req) => call<ProjectToolsApplyDto>("project_tools_apply", req),
    projectWikiOverview: (req) => call<ProjectWikiDto>("project_wiki_overview", req),
    projectWikiPlan: (req) => call<WikiPlanDto>("project_wiki_plan", req),
    startProjectWikiApply(req, onEvent) {
      const channel = new Channel<TaskEvent<WikiApplyDto>>();
      channel.onmessage = onEvent;
      return call<TaskId>("start_project_wiki_apply", req, { onEvent: channel });
    },
    projectWikiSearch: (req) => call<WikiSearchDto>("project_wiki_search", req),
    projectWikiNote: (req) => call<WikiNoteDto>("project_wiki_note", req),
    projectImpactQuery: (req) => call<ImpactQueryDto>("project_impact_query", req),
    projectWikiImport: (req) => call<WikiImportReply>("project_wiki_import", req),
    startProjectWikiImport(req, onEvent) {
      const channel = new Channel<TaskEvent<WikiImportRunDto>>();
      channel.onmessage = onEvent;
      return call<TaskId>("start_project_wiki_import", req, { onEvent: channel });
    },
    projectJevAction: (req) => call<JevReply>("project_jev_action", req),
    deviceJevAction: (input) => call<JevDeviceReply>("device_jev_action", input),
    bridgeGet: () => call<BridgeSettingsDto>("bridge_get"),
    // Only the two contract fields go out, whatever else the caller's object holds.
    bridgeSet: (req) => call<BridgeSettingsDto>("bridge_set", { enabled: req.enabled, checkout: req.checkout }),
    // Only a known action goes out, and only a known phase comes back.
    async bridgeSetup(req) {
      if (!isBridgeSetupAction(req.action)) {
        throw { code: "UI_BRIDGE_SETUP_REQUEST_INVALID", message: "OAH does not know this Chrome setup step.", hint: null };
      }
      const reply = parseBridgeSetup(await call<unknown>("bridge_setup", { action: req.action }));
      if (!reply) throw { code: "UI_BRIDGE_SETUP_REPLY_INVALID", message: "OAH could not read the Chrome setup state.", hint: null };
      return reply;
    },
    async bridgeOpenMacosSettings(req) {
      if (!isBridgeMacosSettingsPane(req.pane)) {
        throw {
          code: "UI_BRIDGE_MACOS_SETTINGS_REQUEST_INVALID",
          message: "OAH does not know this macOS System Settings page.",
          hint: null,
        };
      }
      await call<unknown>("bridge_open_macos_settings", { pane: req.pane });
    },
    async appRestart() {
      await call<unknown>("app_restart");
    },
    // Only the opaque project ID and a known action go out, and only the three contract fields come back.
    async bridgeWorkerAccess(req) {
      if (!isBridgeWorkerAccessAction(req.action) || typeof req.project_id !== "string" || req.project_id === "") {
        throw { code: "UI_BRIDGE_WORKER_ACCESS_REQUEST_INVALID", message: "OAH does not know this project access step.", hint: null };
      }
      const reply = parseBridgeWorkerAccess(
        await call<unknown>("bridge_worker_access", { project_id: req.project_id, action: req.action }),
      );
      if (!reply) {
        throw { code: "UI_BRIDGE_WORKER_ACCESS_REPLY_INVALID", message: "OAH could not read this project's Bridge access.", hint: null };
      }
      return reply;
    },
    startWikiIndex(req, onEvent) {
      const channel = new Channel<TaskEvent<WikiIndexReply>>();
      channel.onmessage = onEvent;
      return call<TaskId>("start_wiki_index", req, { onEvent: channel });
    },
    pluginsInstalled: (req) => call<PluginListDto>("plugins_installed", req),
    pluginsDiscover: (req) => call<PluginListDto>("plugins_discover", req),
    pluginApply: (req) => call<PluginApplyDto>("plugin_apply", req),
    githubTrending: (req) => call<GithubTrendingDto>("github_trending", req),
    openGithubRepository: async (req) => {
      await call<unknown>("open_github_repository", req);
    },
    // Only the three contract fields go out, whatever else the caller's object holds.
    graphOpen: async (req) => {
      await call<unknown>("graph_open", { kind: req.kind, locale: req.locale, theme: req.theme });
    },
    // Both send only the empty request: no path, program name or shell command goes out.
    cliPathStatus: async () => cliPathReply(await call<unknown>("cli_path_status")),
    cliPathInstall: async () => cliPathReply(await call<unknown>("cli_path_install")),
    async starterSkillsStatus() {
      const groups = parseStarterStatus(await call<unknown>("starter_skills_status"));
      if (!groups) throw badStarterReply();
      return groups;
    },
    // Only the engine goes out, whatever else the caller's object holds.
    async installStarterSkills(req) {
      const group = parseStarterInstall(await call<unknown>("install_starter_skills", { engine: req.engine }), req.engine);
      if (!group) throw badStarterReply();
      return group;
    },
    supervisorStatus: (req = {}) => call<SupervisorStatusDto>("supervisor_status", req),
    supervisorEvents: (req = {}) => call<EventsBatch>("supervisor_events", req),
    supervisorInspectWorker: (req) => call<WorkerDetail>("supervisor_inspect_worker", req),
    supervisorKillWorker: (req) => call<WorkerSummary>("supervisor_kill_worker", req),
    supervisorAckAlert: (req) => call<SupervisorAckDto>("supervisor_ack_alert", req),
    supervisorStart: () => call<SupervisorStatusDto>("supervisor_start"),
    supervisorStop: (req = {}) => call<SupervisorStopDto>("supervisor_stop", req),
    onSupervisorEvent: (handler) =>
      listen<SupervisorEvent>("supervisor-event", (event) => handler(event.payload)),
    onSupervisorChanged: (handler) => listen<unknown>("supervisor-changed", () => handler()),
    onNotice: (handler) => listen<NoticeDto>("notice", (event) => handler(event.payload)),
    onScanChanged: (handler) =>
      listen<ScanChanged>("scan-changed", (event) => handler(event.payload)),
    onAgentsChanged: (handler) =>
      listen<AgentsChangedDto>("agents-changed", (event) => handler(event.payload)),
  };
}
