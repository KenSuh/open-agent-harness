// 한국어: UI가 의존하는 전송 계층 인터페이스. 운영 구현은 tauri.ts, 테스트 구현은 tests/support 에만 있다.
import type {
  AgentMaintenanceReq,
  AgentMaintenanceResult,
  AgentStatusDto,
  AgentsChangedDto,
  AgentsProbeReq,
  AppInfoDto,
  CliPathStatusDto,
  ErrorDto,
  BannerDto,
  ImpactMapRunDto,
  ImpactMapRunReq,
  ImpactQueryDto,
  ImpactQueryReq,
  InstalledSkillDto,
  InstalledSkillManagementDto,
  InstalledSkillTarget,
  ItemMetaDto,
  LinkedSkillSourceDto,
  RecordItemUsageReq,
  RegisterSkillSourceReq,
  RemoveInstalledSkillReq,
  RemovedSkillDto,
  SetItemLabelsReq,
  SkillPluginMetaListDto,
  NoticeDto,
  PresetApplyReq,
  ProjectDto,
  ProjectToolsApplyDto,
  ProjectToolsApplyReq,
  ProjectToolsDto,
  ProjectToolsPlanDto,
  ProjectToolsPlanReq,
  ProjectWikiDto,
  RefreshDto,
  RulesStateDto,
  ReviewResultDto,
  ApplyProjectSkillDto,
  ApplyProjectSkillReq,
  ApplyUserSkillReq,
  DiscoverSkillsReq,
  SkillCandidatesDto,
  SkillDestinationDto,
  SkillDestinationsReq,
  RulesSyncDto,
  RulesSyncReq,
  SettingsDto,
  SettingsEdit,
  StagesSetDto,
  StagesSetReq,
  StartReviewReq,
  TaskEvent,
  TaskId,
  TaskSnapshotDto,
  WikiActionReq,
  WikiApplyDto,
  WikiApplyReq,
  WikiPlanDto,
  WikiSearchDto,
  WikiSearchReq,
  WikiNoteDto,
  WikiNoteReq,
  WikiIndexInput,
  WikiIndexReply,
  WikiImportInput,
  WikiImportReply,
  WikiImportRunDto,
  WikiImportRunReq,
  WorkflowDto,
  WorkflowProjectReq,
} from "../contract";
import type { OpenRecentReq, ProjectActivityDto, ProjectActivityReq, RecentProjectDto, ReleaseLeaseReq } from "../projectActivity";
import type { InstallStarterSkillsReq, StarterSkillGroupDto } from "../starterSkills";
import type {
  BridgeOpenMacosSettingsReq,
  BridgeSetReq,
  BridgeSettingsDto,
  BridgeSetupDto,
  BridgeSetupReq,
  BridgeWorkerAccessDto,
  BridgeWorkerAccessReq,
} from "../bridgeContract";
import type { JevActionReq, JevDeviceInput, JevDeviceReply, JevReply } from "../jevContract";
import type {
  GithubTrendingDto,
  GithubTrendingReq,
  OpenGithubRepositoryReq,
  PluginApplyDto,
  PluginApplyReq,
  PluginListDto,
  PluginsDiscoverReq,
  PluginsInstalledReq,
} from "../pluginContract";
import type {
  EventsBatch,
  SupervisorAckDto,
  SupervisorAckReq,
  SupervisorEvent,
  SupervisorEventsReq,
  SupervisorInspectReq,
  SupervisorKillReq,
  SupervisorStatusDto,
  SupervisorStatusReq,
  SupervisorStopDto,
  SupervisorStopReq,
  WorkerDetail,
  WorkerSummary,
} from "../supervisorContract";

export interface ScanChanged {
  scope: "skill" | "root" | "config" | "rules" | "all";
  keys: string[];
}

export type Unlisten = () => void;

/** Which graph window to open, in the main window's language and theme (`system` follows the system). */
export interface GraphOpenReq {
  readonly kind: "wiki" | "database";
  readonly locale: "ko" | "en";
  readonly theme: "light" | "dark" | "system";
}

/** Supervisor IPC surface exposed by `commands/supervisor.rs` and live event subscriptions. */
export interface SupervisorTransport {
  supervisorStatus(req?: SupervisorStatusReq): Promise<SupervisorStatusDto>;
  supervisorEvents(req?: SupervisorEventsReq): Promise<EventsBatch>;
  supervisorInspectWorker(req: SupervisorInspectReq): Promise<WorkerDetail>;
  supervisorKillWorker(req: SupervisorKillReq): Promise<WorkerSummary>;
  supervisorAckAlert(req: SupervisorAckReq): Promise<SupervisorAckDto>;
  supervisorStart(): Promise<SupervisorStatusDto>;
  supervisorStop(req?: SupervisorStopReq): Promise<SupervisorStopDto>;
  onSupervisorEvent(handler: (event: SupervisorEvent) => void): Promise<Unlisten>;
  onSupervisorChanged(handler: () => void): Promise<Unlisten>;
}

/** One method per M1-S1, M1-S2, M1-S3 (start_review) and M2-S1 command of CONTRACTS C15, plus the three global events. */
export interface Transport extends SupervisorTransport {
  appInfo(): Promise<AppInfoDto>;
  /** Repeats the managed hook CLI setup once and answers the full app information afterwards. Sends `{ req: {} }`. */
  retryCliSetup(): Promise<AppInfoDto>;
  checkAppUpdate(): Promise<{ readonly version: string } | null>;
  installAppUpdate(version: string): Promise<void>;
  projectOpenDialog(): Promise<ProjectDto | null>;
  projectCurrent(): Promise<ProjectDto | null>;
  /** Reads only: the projects core remembers, newest first, as stable IDs and their registered folders. */
  projectRecent(): Promise<RecentProjectDto[]>;
  /** Opens one remembered project by its ID; core opens only entries it stored itself. No path is ever sent. */
  projectOpenRecent(req: OpenRecentReq): Promise<ProjectDto>;
  /** Reads only: the project's bounded activity (leases and gates), or one session's bounded impact. */
  projectActivity(req: ProjectActivityReq): Promise<ProjectActivityDto>;
  /** Force-releases one pinned lease ID in the currently open project. */
  projectReleaseLease(req: ReleaseLeaseReq): Promise<void>;
  startRefresh(onEvent: (event: TaskEvent<RefreshDto>) => void): Promise<TaskId>;
  taskCancel(id: TaskId): Promise<void>;
  tasksList(): Promise<TaskSnapshotDto[]>;
  settingsGet(): Promise<SettingsDto>;
  settingsSet(edits: SettingsEdit[]): Promise<SettingsDto>;
  agentsList(): Promise<AgentStatusDto[]>;
  startAgentsProbe(req: AgentsProbeReq, onEvent: (event: TaskEvent<AgentStatusDto[]>) => void): Promise<TaskId>;
  /** One install, update, update check, model list or model choice for one agent; the answer carries no command output. */
  agentMaintenance(req: AgentMaintenanceReq): Promise<AgentMaintenanceResult>;
  startReview(req: StartReviewReq, onEvent: (event: TaskEvent<ReviewResultDto>) => void): Promise<TaskId>;
  skillsInstalled(): Promise<InstalledSkillDto[]>;
  /** Reads persisted custom labels and invocation usage telemetry from `$OAH_HOME`. */
  skillPluginMetaList(): Promise<SkillPluginMetaListDto>;
  /** Saves custom color labels for one installed skill or plugin under `$OAH_HOME`. */
  skillPluginMetaSetLabels(req: SetItemLabelsReq): Promise<ItemMetaDto>;
  /** Records one invocation for a skill or plugin under `$OAH_HOME`. */
  skillPluginMetaRecordUsage(req: RecordItemUsageReq): Promise<ItemMetaDto>;
  inspectInstalledSkill(req: InstalledSkillTarget): Promise<InstalledSkillManagementDto>;
  registerSkillSource(req: RegisterSkillSourceReq): Promise<LinkedSkillSourceDto>;
  removeInstalledSkill(req: RemoveInstalledSkillReq): Promise<RemovedSkillDto>;
  applyProjectSkill(req: ApplyProjectSkillReq): Promise<ApplyProjectSkillDto>;
  /** Lists a GitHub repository's skill folders; progress and the answer arrive on the channel, and nothing is stored. */
  startSkillDiscovery(req: DiscoverSkillsReq, onEvent: (event: TaskEvent<SkillCandidatesDto>) => void): Promise<TaskId>;
  /** Reads only: where a stored review can be installed, and why a destination cannot take it. */
  skillDestinations(req: SkillDestinationsReq): Promise<SkillDestinationDto[]>;
  /** Installs a stored review in the engine's user skills folder in the home folder. */
  applyUserSkill(req: ApplyUserSkillReq): Promise<ApplyProjectSkillDto>;
  sectionsShow(req: WorkflowProjectReq): Promise<WorkflowDto>;
  stagesSet(req: WorkflowProjectReq<StagesSetReq>): Promise<StagesSetDto>;
  presetApply(req: WorkflowProjectReq<PresetApplyReq>): Promise<StagesSetDto>;
  workflowStatus(): Promise<BannerDto>;
  rulesCheck(): Promise<RulesStateDto>;
  rulesSync(req: WorkflowProjectReq<RulesSyncReq>): Promise<RulesSyncDto>;
  projectToolsStatus(req: WorkflowProjectReq): Promise<ProjectToolsDto>;
  startImpactMap(
    req: WorkflowProjectReq<ImpactMapRunReq>,
    onEvent: (event: TaskEvent<ImpactMapRunDto>) => void,
  ): Promise<TaskId>;
  /** Reads only: what the edits would change. Empty edits return the saved settings. */
  projectToolsPlan(req: WorkflowProjectReq<ProjectToolsPlanReq>): Promise<ProjectToolsPlanDto>;
  /** Saves the edits exactly as the plan `plan_id` names showed them. */
  projectToolsApply(req: WorkflowProjectReq<ProjectToolsApplyReq>): Promise<ProjectToolsApplyDto>;
  /** Reads only: the folders that look like a wiki and the one in use. */
  projectWikiOverview(req: WorkflowProjectReq): Promise<ProjectWikiDto>;
  /** Reads only: what a setup or a copy would create, keep and change. */
  projectWikiPlan(req: WorkflowProjectReq<WikiActionReq>): Promise<WikiPlanDto>;
  /** Applies the request exactly as the plan `plan_id` names showed it; `taskCancel` stops it before the next file. */
  startProjectWikiApply(req: WorkflowProjectReq<WikiApplyReq>, onEvent: (event: TaskEvent<WikiApplyDto>) => void): Promise<TaskId>;
  projectWikiSearch(req: WorkflowProjectReq<WikiSearchReq>): Promise<WikiSearchDto>;
  /** Reads only: one note as bounded plain text, the links it makes and the notes that link to it. */
  projectWikiNote(req: WorkflowProjectReq<WikiNoteReq>): Promise<WikiNoteDto>;
  /** Reads only: one bounded page of the stored Impact Map's rows for a file or a `db_*` entity. */
  projectImpactQuery(req: WorkflowProjectReq<ImpactQueryReq>): Promise<ImpactQueryDto>;
  /**
   * One step of an existing-document import: list candidate files, preview a chosen batch (the only read of their
   * text), prepare a text request for a chosen agent (nothing is sent), or write the previewed note once approved.
   */
  projectWikiImport(req: WorkflowProjectReq<WikiImportInput>): Promise<WikiImportReply>;
  /** Starts the approved background integration of the chosen documents with one runnable agent; `taskCancel` stops it. */
  startProjectWikiImport(
    req: WorkflowProjectReq<WikiImportRunReq>,
    onEvent: (event: TaskEvent<WikiImportRunDto>) => void,
  ): Promise<TaskId>;
  /** One Jev action of one project (consent, device key, connection check). Only a `store-key` input carries a key; no answer can. */
  projectJevAction(req: JevActionReq): Promise<JevReply>;
  deviceJevAction(input: JevDeviceInput): Promise<JevDeviceReply>;
  /** Reads only: the device-wide Bridge on Gemini setting. Sends `{ req: {} }`. */
  bridgeGet(): Promise<BridgeSettingsDto>;
  /** Saves the device-wide Bridge on Gemini setting; answers the saved setting. Nothing is sent to Gemini. */
  bridgeSet(req: BridgeSetReq): Promise<BridgeSettingsDto>;
  /**
   * One Chrome setup step for Bridge on Gemini; answers only the phase. `status` never starts Chrome or asks for the
   * connection. Nothing is sent to Gemini. Sends `{ req: { action } }`.
   */
  bridgeSetup(req: BridgeSetupReq): Promise<BridgeSetupDto>;
  /**
   * Opens one allowlisted macOS Privacy & Security pane directly (`full_disk_access` or `files_and_folders`).
   * Sends `{ req: { pane } }`.
   */
  bridgeOpenMacosSettings(req: BridgeOpenMacosSettingsReq): Promise<void>;
  /** Requests a clean restart of OAH Desktop so newly granted macOS permissions take effect. Sends `{ req: {} }`. */
  appRestart(): Promise<void>;
  /**
   * Whether agents OAH launches in the open project may use Bridge on Gemini. `status` only reads; `allow` and
   * `revoke` change it. Core refuses a `project_id` that is not the open project's. Sends `{ req: { project_id, action } }`.
   */
  bridgeWorkerAccess(req: BridgeWorkerAccessReq): Promise<BridgeWorkerAccessDto>;
  /** One explicit local wiki index action (status, probe, build or search); progress and the answer arrive on the channel. */
  startWikiIndex(req: WorkflowProjectReq<WikiIndexInput>, onEvent: (event: TaskEvent<WikiIndexReply>) => void): Promise<TaskId>;
  /** Reads only: the plugins one agent reports as installed, with its own enablement, version, source and scope. */
  pluginsInstalled(req: PluginsInstalledReq): Promise<PluginListDto>;
  /** Reads only: one agent's own plugin catalog searched for `query`. */
  pluginsDiscover(req: PluginsDiscoverReq): Promise<PluginListDto>;
  /** One confirmed plugin action through the agent's own mechanism; re-read the inventory afterwards. */
  pluginApply(req: PluginApplyReq): Promise<PluginApplyDto>;
  /** Reads only, without an account: GitHub's public daily trending repositories. */
  githubTrending(req: GithubTrendingReq): Promise<GithubTrendingDto>;
  /** Opens https://github.com/owner/name in the system browser; core refuses anything but a valid owner/name. */
  openGithubRepository(req: OpenGithubRepositoryReq): Promise<void>;
  /**
   * Opens the separate Wiki or database graph window, or focuses the one already open. Native derives the project
   * from its own selection; nothing about the project is sent.
   */
  graphOpen(req: GraphOpenReq): Promise<void>;
  /** Reads only: whether a new terminal of this user can run the bundled `oah` CLI, and where. Sends `{ req: {} }`. */
  cliPathStatus(): Promise<CliPathStatusDto>;
  /** Registers the bundled `oah` CLI for this user's terminals; answers the state afterwards. Sends `{ req: {} }`. */
  cliPathInstall(): Promise<CliPathStatusDto>;
  /** Reads only: which starter skills each engine's user skills folder holds. Sends `{ req: {} }`. */
  starterSkillsStatus(): Promise<StarterSkillGroupDto[]>;
  /** Copies the embedded starter skills that are missing for one engine and keeps every existing copy; answers that engine's group. */
  installStarterSkills(req: InstallStarterSkillsReq): Promise<StarterSkillGroupDto>;
  onNotice(handler: (notice: NoticeDto) => void): Promise<Unlisten>;
  onScanChanged(handler: (change: ScanChanged) => void): Promise<Unlisten>;
  onAgentsChanged(handler: (change: AgentsChangedDto) => void): Promise<Unlisten>;
}

/** Normalises anything a rejected invoke can carry into an ErrorDto. */
export function toErrorDto(error: unknown): ErrorDto {
  if (typeof error === "object" && error !== null) {
    const record = error as Record<string, unknown>;
    if (typeof record.code === "string" && typeof record.message === "string") {
      return {
        code: record.code,
        message: record.message,
        hint: typeof record.hint === "string" ? record.hint : null,
      };
    }
  }
  const message = typeof error === "string" ? error : "The app core did not answer.";
  return { code: "UI_TRANSPORT_ERROR", message, hint: null };
}
