// 한국어: 레이아웃 A(타이틀 바 + 레일 + 본문 + 토스트) 최상위 화면. 이번 슬라이스에 없는 기능의 컨트롤은 만들지 않는다.
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { AgentId, AppInfoDto, CliDto, CliState, ErrorDto, ProjectDto, Theme } from "./contract";
import type { Transport } from "./transport/types";
import type { LifecycleTransport } from "./transport/lifecycle";
import { DesktopLifecycle } from "./desktop-lifecycle";
import { AgentRoster, AgentsView } from "./agents";
import { ProjectTools, TeamWorkflow, type ToolsSection } from "./workflow";
import { Home, NextStep, type HomeTarget } from "./home";
import { VerificationView, WorkingView } from "./project-activity";
import { SupervisorView } from "./supervisor";
import { createActivityReader } from "./activity-reader";
import { JevAutoSettings } from "./jev-auto-settings";
import { Wordmark } from "./brand";
import { Icon, type IconName } from "./icons";
import { CrumbContext, Crumb } from "./page-head";
import { OtherProjectRuns, createMapRuns } from "./project-impact-map";
import { PreparationStatus } from "./project-setup";
import { FirstSetup, type SetupStep } from "./first-setup";
import { createProjectSetup } from "./projectSetup";
import { DiscoveryView, type DiscoverKind } from "./discovery";
import { InstalledView } from "./installed";
import { PluginManagement } from "./plugins";
import { APP_UPDATE_INSTALL_ID, AppUpdateNotice, AppUpdatesView, useAppUpdates } from "./appUpdates";
import { JevKeySettings } from "./jev-key-settings";
import { BRIDGE_SETTINGS_TITLE_ID, BridgeSettings } from "./bridge-settings";
import { LanguageSettings } from "./language-settings";
import { CliPathSettings } from "./cli-path-settings";
import { SettingsTabs, type SettingsFocus, type SettingsTab } from "./settings-tabs";
import { WindowLaunchers } from "./window-launchers";
import { CoreText, I18nProvider, rich, useI18n, useT, type MessageId } from "./i18n";
import { useReview } from "./useReview";
import { createAgentWorkStore, useObservedInstallations } from "./agentWork";
import { createPluginAvailabilityStore } from "./pluginAvailability";
import { useController, type CliRetry, type Load, type RefreshTask, type Toast } from "./useController";

/** `explore` is discovery and `installed` is skill management; the ids stay as they were for every saved hook. */
export type Page =
  | "home" | "next" | "wiki" | "impact" | "working" | "verification" | "supervisor"
  | "explore" | "installed" | "plugins" | "team-workflow" | "project-tools" | "settings" | "setup";

/** Legacy page IDs kept only so saved state or deep links redirect cleanly instead of dead-ending. */
export type LegacyPage = "auto";

/** Maps removed legacy page IDs (`auto` -> `supervisor`) so saved state or bookmarks keep working. */
export function normalizePage(page: Page | LegacyPage | undefined): Page {
  if (!page) return "home";
  return page === "auto" ? "supervisor" : page;
}

/** Where the main area is: one of the section pages, or the Agents view (all agents, or one agent's detail). */
type View =
  | { page: Page; skillsAgent?: AgentId; pluginAgent?: AgentId; discoverKind?: DiscoverKind; session?: string; step?: SetupStep }
  | { page: "agents"; agent: string | null };

interface PageItem {
  readonly id: Page;
  readonly label: MessageId;
  readonly icon: IconName;
  /** A shorter rail name the Korean design uses; English keeps the page's own name. */
  readonly shortKo?: MessageId;
}

/** The navigation, in groups as in the Fable design: start, this project's work, skills and plugins; Settings sits at the foot. */
const NAV: ReadonlyArray<{ readonly group: MessageId | null; readonly items: readonly PageItem[] }> = [
  { group: null, items: [{ id: "home", label: "Home", icon: "home" }] },
  {
    group: "This project",
    items: [
      { id: "next", label: "Next Step", icon: "folder" },
      { id: "supervisor", label: "Supervisor", icon: "bot" },
      { id: "wiki", label: "Wiki", icon: "book" },
      { id: "impact", label: "Impact Map", icon: "map" },
      { id: "working", label: "Working", icon: "lock" },
      { id: "verification", label: "Verification", icon: "clipboard" },
      { id: "team-workflow", label: "Team Workflow", icon: "flow" },
      { id: "project-tools", label: "Project Settings", icon: "gear" },
    ],
  },
  {
    group: "Skills & plugins",
    items: [
      { id: "explore", label: "Find Skills & Plugins", icon: "search", shortKo: "Find" },
      { id: "installed", label: "Skill Management", icon: "skill" },
      { id: "plugins", label: "Plugin Management", icon: "plug" },
    ],
  },
];

/** The rail's foot, below the agents. */
const FOOT: readonly PageItem[] = [{ id: "settings", label: "Settings", icon: "gear" }];

/** Pages that draw their own head (art, crumb and a sentence title); the shell keeps its title for assistive technology. */
const OWN_HEAD: ReadonlySet<Page> = new Set(["home", "next", "working", "verification", "setup"]);

/** Pages the design draws at its wide measure; the rest keep the 860 px reading width. */
const WIDE: ReadonlySet<string> = new Set(["working", "supervisor", "wiki", "impact", "explore", "installed", "plugins", "agents"]);

/** First setup after a folder pick: reached from opening a project and the title bar's preparation status, not the rail. */
const SETUP_PAGE: PageItem = { id: "setup", label: "First setup", icon: "folder" };

const PAGES: readonly PageItem[] = [...NAV.flatMap((group) => group.items), ...FOOT, SETUP_PAGE];

/** The pages one mounted Project Tools instance serves, and the part each shows. */
const TOOLS_SECTION: Partial<Record<Page, Exclude<ToolsSection, "all">>> = { wiki: "wiki", impact: "impact", "project-tools": "tools" };

/** What a page that needs a project says when none is open. */
const NEEDS_PROJECT: Partial<Record<Page, MessageId>> = {
  next: "Open a project to see its next step. Nothing is read until you do.",
  setup: "Open a project to see its next step. Nothing is read until you do.",
  wiki: "Open a project to see its wiki and bring existing documents into it. Nothing is read until you do.",
  impact: "Open a project to see its Impact Map. Nothing is read until you do.",
  working: "Open a project to see who is working on what. Nothing is read until you do.",
  verification: "Open a project to see its evidence gates. Nothing is read until you do.",
  "project-tools": "Open a project to see its wiki, Impact Map and Jev settings. Nothing is read until you do.",
  "team-workflow": "Open a project to choose which agent does each section. Nothing to show.",
};

const THEMES: ReadonlyArray<{ value: Theme; label: MessageId }> = [
  { value: "auto", label: "Auto" },
  { value: "light", label: "Light" },
  { value: "dark", label: "Dark" },
];

const PROJECT_KIND: Record<ProjectDto["kind"], MessageId> = { git: "Git work tree", folder: "Plain folder" };

const CONFIG_STATE: Record<ProjectDto["config"]["state"], MessageId> = {
  missing: "No OAH settings file yet",
  legacy: "Settings file in the OAH 0.4 format",
  current: "Settings file is current",
  invalid: "Settings file cannot be read",
};

function projectName(project: ProjectDto): string {
  const parts = project.root.split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] ?? project.root;
}

function ErrorBox({ error, onRetry }: { error: ErrorDto; onRetry?: () => void }) {
  const t = useT();
  return (
    <div className="error-box" role="alert">
      <strong translate="no">{error.code}</strong>
      <p>
        <CoreText text={error.message} />
      </p>
      {error.hint ? (
        <p className="muted">
          <CoreText text={error.hint} />
        </p>
      ) : null}
      {onRetry ? (
        <button type="button" onClick={onRetry}>
          {t("Retry")}
        </button>
      ) : null}
    </div>
  );
}

function RefreshStatus({ task, onCancel }: { task: RefreshTask; onCancel: (id: string) => void }) {
  const t = useT();
  if (task.state !== "running") return null;
  const progress = task.progress;
  const text = !progress
    ? t("Refreshing…")
    : progress.total === null
      ? t("Refreshing ({phase}) {done}", { phase: progress.phase, done: progress.done })
      : t("Refreshing ({phase}) {done} / {total}", { phase: progress.phase, done: progress.done, total: progress.total });
  return (
    <div className="task-bar" role="status" aria-label={t("Refresh task")}>
      <span>{text}</span>
      <button type="button" disabled={task.id === null} onClick={() => task.id && onCancel(task.id)}>
        {t("Cancel")}
      </button>
    </div>
  );
}

function ToastStack({ toasts, onDismiss }: { toasts: Toast[]; onDismiss: (key: number) => void }) {
  const t = useT();
  return (
    <div className="toast-stack" role="status" aria-live="polite" aria-atomic="false">
      {toasts.map((toast) => (
        <div key={toast.key} className={`toast toast-${toast.level}`}>
          <div>
            <span>{toast.text}</span>
            {toast.hint ? <span className="muted"> {toast.hint}</span> : null}
          </div>
          <button type="button" aria-label={t("Dismiss message")} onClick={() => onDismiss(toast.key)}>
            ×
          </button>
        </div>
      ))}
    </div>
  );
}

const CLI_STATE_TEXT: Record<CliState, MessageId> = {
  copied: "The managed hook CLI was copied and checked against the bundled one.",
  unchanged: "The managed hook CLI already matches the bundled one.",
  "kept-previous": "A previous copy of the managed hook CLI is present, but the latest setup failed.",
  missing: "The managed hook CLI is missing. Hooks that run '{cmd}' by this path cannot start until it is set up.",
  unknown: "OAH could not verify the managed hook CLI.",
};

/** Where the managed hook CLI should be and whether OAH verified it; a retry repeats the setup once per press. */
function CliSetupDetail({ cli, retry, onRetry, alwaysRetry }: {
  cli: CliDto; retry: CliRetry; onRetry: () => void; alwaysRetry: boolean;
}) {
  const t = useT();
  const verified = cli.state === "copied" || cli.state === "unchanged";
  const pending = retry.phase === "busy";
  return (
    <div className="cli-setup" data-cli-setup={cli.state}>
      <p className="muted">{rich(t(CLI_STATE_TEXT[cli.state]), { cmd: <span translate="no">oah</span> })}</p>
      <p className="muted">
        {t("Managed CLI location")} <code translate="no">{cli.path}</code>
      </p>
      {retry.phase === "error" ? (
        <p className="status-error" role="alert" data-cli-setup-error="">
          <span translate="no">{retry.error.code}</span>: <CoreText text={retry.error.message} />
          {retry.error.hint ? <> <CoreText text={retry.error.hint} /></> : null}
        </p>
      ) : null}
      {verified && !alwaysRetry ? null : (
        <button type="button" data-cli-setup-retry="" disabled={pending} onClick={onRetry}>
          {pending ? t("Retrying CLI setup…") : t("Retry CLI setup")}
        </button>
      )}
    </div>
  );
}

function AppInfoLine({ info, onRetry, cliRetry, onRetryCli, alwaysRetry = false }: {
  info: Load<AppInfoDto>; onRetry: () => void; cliRetry: CliRetry; onRetryCli: () => void; alwaysRetry?: boolean;
}) {
  const t = useT();
  if (info.status === "loading") return <p className="muted">{t("Loading app information…")}</p>;
  if (info.status === "error") return <ErrorBox error={info.error} onRetry={onRetry} />;
  const { version, os, cli } = info.value;
  return (
    <>
      <p className="muted">
        {rich(t("Version {version} · {os} · CLI copy: {state}"), {
          version: <span translate="no">{version}</span>,
          os: <span translate="no">{os}</span>,
          state: cli ? <span translate="no">{cli.state}</span> : t("not run yet"),
        })}
        {cli?.version ? <span translate="no">{` (oah ${cli.version})`}</span> : null}
      </p>
      {cli ? <CliSetupDetail cli={cli} retry={cliRetry} onRetry={onRetryCli} alwaysRetry={alwaysRetry} /> : null}
    </>
  );
}

/** A page that needs a project, when none is open: what opening one gives, and the action itself. */
function NoProject({ text, busy, onOpen }: { text: string; busy: boolean; onOpen: () => void }) {
  const t = useT();
  return (
    <div className="empty-state">
      <p className="empty">{text}</p>
      <button type="button" className="tool-save" disabled={busy} onClick={onOpen}>
        {busy ? t("Opening…") : t("Open Project…")}
      </button>
    </div>
  );
}

type Controller = ReturnType<typeof useController>;

/** `initialPage` is the page the window opens on; without one it opens on Home. Legacy `"auto"` maps to `"supervisor"`. */
export function App({ transport, initialPage, lifecycle }: {
  transport: Transport; initialPage?: Page | LegacyPage; lifecycle?: LifecycleTransport;
}) {
  const c = useController(transport);
  const { locale } = c;
  useEffect(() => {
    document.documentElement.lang = locale;
  }, [locale]);
  return (
    <I18nProvider locale={locale}>
      <Shell transport={transport} c={c} initialPage={normalizePage(initialPage)} lifecycle={lifecycle} />
    </I18nProvider>
  );
}

function Shell({ transport, c, initialPage, lifecycle }: {
  transport: Transport; c: Controller; initialPage: Page; lifecycle?: LifecycleTransport;
}) {
  const { t, locale } = useI18n();
  const review = useReview(transport);
  const [view, setView] = useState<View>({ page: initialPage });
  const [obscured, setObscured] = useState(lifecycle !== undefined);
  // One per window: a run started under one project stays that project's while another project is open.
  const [mapRuns] = useState(createMapRuns);
  // One per window: the preparation a folder pick starts, bound to the project selected now.
  const [setup] = useState(() => createProjectSetup(transport, mapRuns));
  // One per window: capability checks and install, update and model answers, kept per agent across card switches.
  const [agentWork] = useState(createAgentWorkStore);
  // One per window: the exact-repository plugin checks behind the plugin choices of a pasted repository.
  const [pluginChecks] = useState(createPluginAvailabilityStore);
  // The project whose Project Tools started an integration run: that page stays mounted, hidden, while another page is
  // shown, so the run and its result live on. A project change remounts it, which stops the run and drops late events.
  const [keptTools, setKeptTools] = useState<string | null>(null);
  // The window's one app update check: its controls are on the General settings tab; the rail only announces an offer.
  const updates = useAppUpdates(transport);
  // The settings tab last shown in this run of the app, and a pending request to bring one part of it into view.
  const [settingsTab, setSettingsTab] = useState<SettingsTab>("general");
  const [settingsFocus, setSettingsFocus] = useState<SettingsFocus | null>(null);
  const settingsFocusSeq = useRef(0);
  /** Project and settings links to the Jev key: Settings opens on the Jev tab, at the key. */
  const openJevKey = () => {
    setSettingsTab("jev");
    setSettingsFocus({ target: "jev-key-title", seq: ++settingsFocusSeq.current });
    setView({ page: "settings" });
  };
  /** The rail's update notice: Settings opens on the General tab, at the one install button. */
  const openUpdate = () => {
    setSettingsTab("general");
    setSettingsFocus({ target: APP_UPDATE_INSTALL_ID, seq: ++settingsFocusSeq.current });
    setView({ page: "settings" });
  };
  /** Project Settings' link to this device's Gemini connection: Settings opens on that tab, at the connection. */
  const openGeminiDevice = () => {
    setSettingsTab("gemini");
    setSettingsFocus({ target: BRIDGE_SETTINGS_TITLE_ID, seq: ++settingsFocusSeq.current });
    setView({ page: "settings" });
  };
  const page = view.page;
  const agentsSelected = view.page === "agents" ? view.agent : undefined;

  const theme: Theme = c.settings.status === "ready" ? c.settings.value.ui.theme : "auto";
  useEffect(() => {
    document.documentElement.dataset.theme = theme;
  }, [theme]);

  const { startRefresh } = c;
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (!obscured && (event.metaKey || event.ctrlKey) && !event.altKey && !event.shiftKey && event.key.toLowerCase() === "r") {
        event.preventDefault(); // also stops the webview's own reload
        void startRefresh();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [startRefresh, obscured]);

  const current = PAGES.find((item) => item.id === page) ?? PAGES[0]!;
  const { agents, project } = c;
  useObservedInstallations(agentWork, agents.agents);
  const { accept: acceptAgent } = agents;
  useEffect(() => agentWork.onAnswered(acceptAgent), [agentWork, acceptAgent]);
  const onAgents = view.page === "agents";
  const ownHead = page !== "agents" && OWN_HEAD.has(page);
  // Above the title: the open project's name, then the page. Settings, and a page with no project open, have the page alone.
  const crumb = project && page !== "settings" ? [projectName(project), t(current.label)] : [t(current.label)];
  // First setup belongs to the project's Next Step in the rail, as in the design.
  const railPage = page === "setup" ? "next" : page;
  const toolsSection = page === "agents" ? undefined : TOOLS_SECTION[page];
  const needsProject = page === "agents" ? undefined : NEEDS_PROJECT[page];
  const toolsProject = project && (toolsSection || keptTools === project.id) ? project : null;
  const shownListing = review.discovery.phase === "done" ? review.discovery.found : null;
  const shownProject = project?.id ?? null;
  // A layout effect, so waiting checks of an earlier listing or project are gone before the page asks for the new ones.
  useLayoutEffect(() => {
    pluginChecks.show(shownListing, shownProject);
  }, [pluginChecks, shownListing, shownProject]);
  const refreshing = c.refresh?.state === "running";
  const agentRows = agents.agents.status === "ready" ? agents.agents.value : [];
  const agentStatusKey = agentRows.map((a) => `${a.id}:${a.installed}:${a.sign_in}`).join(",");
  // The strip is for pages outside a project's own; the project pages lead with their own next action.
  const quickStartVisible = page !== "settings" && !(page !== "agents" && (OWN_HEAD.has(page) || NEEDS_PROJECT[page])) && c.settings.status === "ready"
    && !c.settings.value.ui.quick_start_dismissed;
  const shownProjectId = project?.id ?? null;
  const { generation } = c.confirmations.selection;
  const activity = useMemo(() => createActivityReader(transport, shownProjectId), [transport, shownProjectId, generation]);
  // Another project, or the same one again after another, is a new selection: an older run starts nothing more.
  useLayoutEffect(() => {
    setup.select(shownProjectId);
  }, [setup, shownProjectId]);
  // Only a folder the picker returned starts preparation; a cancelled picker returns nothing and starts nothing. The
  // run starts once the picked project is the one on screen, so nothing is rendered ahead of that selection. Any other
  // newly selected project, such as the saved one the app opens with, has its wiki and map read as they are on disk.
  const [picked, setPicked] = useState<ProjectDto | null>(null);
  const picking = useRef(false);
  const handledSelection = useRef<string | null>(null);
  /**
   * A folder picked from Start, or with no project open, leads into first setup for that project. Switching from
   * the title bar while a project is open keeps the page, unless the picked project has no OAH settings yet: that is
   * a first setup too.
   */
  const openProject = (from: "start" | "titlebar" = "start") => {
    picking.current = true;
    const hadProject = project !== null;
    void c.openProject().then((opened) => {
      picking.current = false;
      if (opened) {
        setPicked(opened);
        if (from === "start" || !hadProject || opened.config.state === "missing") setView({ page: "setup", step: "agents" });
      }
    });
  };
  // A remembered project opens by its stored ID and counts as an explicit pick, like the folder picker.
  const openRecent = (id: string) => {
    picking.current = true;
    void c.openRecent(id).then((opened) => {
      picking.current = false;
      if (opened) {
        setPicked(opened);
        setView({ page: "next" });
      }
    });
  };
  const goHome = (target: HomeTarget) => {
    if (target === "agents") setView({ page: "agents", agent: null });
    else if (target === "settings") {
      setSettingsTab("general");
      setView({ page: "settings" });
    } else setView({ page: target });
  };
  useEffect(() => {
    if (picked && picked.id === shownProjectId) {
      setPicked(null);
      handledSelection.current = shownProjectId;
      setup.pick(picked);
      return;
    }
    if (!project) {
      handledSelection.current = null;
      return;
    }
    if (picking.current || handledSelection.current === project.id) return;
    handledSelection.current = project.id;
    setup.restore(project);
  }, [picked, shownProjectId, project, setup]);

  return (
    <>
    <div className="app" inert={obscured}>
      <header className="titlebar">
        <span className="brand" translate="no"><span className="logo-tile"><Wordmark height={11} /></span>Open Agent Harness</span>
        <div className="titlebar-project">
        <div className="project-context" aria-live="polite">
          {project ? (
            <>
              <span className="project-context-label">{t("Current project")}</span>
              <strong className="project-name" translate="no" title={project.root}>{projectName(project)}</strong>
              <span className="chip">{t(PROJECT_KIND[project.kind])}</span>
            </>
          ) : (
            <span className="project-name">{t("No project open")}</span>
          )}
        </div>
        {/* The preparation seal reads with the project it describes, as drawn; the graph window buttons follow it. */}
        {project ? (
          <PreparationStatus setup={setup} projectId={project.id} onOpen={() => setView({ page: "setup", step: "result" })} />
        ) : null}
        {project ? <WindowLaunchers transport={transport} theme={theme} /> : null}
        </div>
        <div className="titlebar-actions">
          <button
            type="button"
            id="project-open"
            className={project ? undefined : "tool-save"}
            title={t("Opens the folder picker. The project you pick becomes the current project.")}
            onClick={() => openProject("titlebar")}
            disabled={c.projectBusy}
          >
            {c.projectBusy ? t("Opening…") : project ? t("Switch Project…") : t("Open Project…")}
          </button>
          <button
            type="button"
            onClick={() => void c.startRefresh()}
            disabled={!project || refreshing}
            aria-keyshortcuts="Control+R Meta+R"
            title={t("Refresh (Cmd/Ctrl+R)")}
          >
            {t("↻ Refresh")}
          </button>
        </div>
      </header>

      <div className="body">
        <div className="rail-column">
          <AppUpdateNotice updates={updates} onOpen={openUpdate} />
          <nav className="rail" aria-label={t("Sections")}>
            {NAV.map((group, index) => (
              <div className="rail-group" key={group.group ?? "g" + String(index)} role="group" aria-label={group.group ? t(group.group) : undefined}>
                {group.group ? <p className="rail-group-title" aria-hidden="true">{t(group.group)}</p> : null}
                {group.items.map((item) => (
                  <button
                    key={item.id}
                    type="button"
                    data-page={item.id}
                    className={item.id === railPage ? "rail-item active" : "rail-item"}
                    aria-current={item.id === railPage ? "page" : undefined}
                    onClick={() => setView({ page: item.id })}
                  >
                    <Icon name={item.icon} />
                    {locale === "ko" && item.shortKo ? t(item.shortKo) : t(item.label)}
                  </button>
                ))}
              </div>
            ))}
          </nav>
          <AgentRoster
            agents={agents.agents}
            checking={agents.checking}
            selected={agentsSelected}
            store={agentWork}
            onOpen={(agent) => setView({ page: "agents", agent })}
            onReload={agents.reload}
          />
          <nav className="rail rail-foot" aria-label={t("Settings")}>
            {FOOT.map((item) => (
              <button
                key={item.id}
                type="button"
                data-page={item.id}
                className={item.id === page ? "rail-item active" : "rail-item"}
                aria-current={item.id === page ? "page" : undefined}
                onClick={() => setView({ page: item.id })}
              >
                <Icon name={item.icon} />
                {t(item.label)}
              </button>
            ))}
          </nav>
        </div>

        <CrumbContext.Provider value={crumb}>
        <main className="content" data-page={page} data-wide={WIDE.has(page) ? "" : undefined}>
          {c.settings.status === "error" ? <ErrorBox error={c.settings.error} onRetry={c.reloadSettings} /> : null}
          {quickStartVisible ? (
            <section className="quick-start" aria-label={t("Quick start")}>
              <span>{t("Quick start: choose “Open Project…”. OAH then prepares the project’s wiki, then its Impact Map, on this computer. Cmd/Ctrl+R re-reads the project at any time.")}</span>
              <button type="button" onClick={() => void c.dismissQuickStart()}>
                {t("Dismiss")}
              </button>
            </section>
          ) : null}
          {c.refresh ? <RefreshStatus task={c.refresh} onCancel={(id) => void c.cancelRefresh(id)} /> : null}
          {project && page !== "settings" && !ownHead ? (
            <section className="project-card" aria-label={t("Current project")}>
              <p className="project-card-label">{t("Current project")}</p>
              <h2 translate="no">{projectName(project)}</h2>
              <p className="project-card-facts">
                <span className="chip">{t(PROJECT_KIND[project.kind])}</span>
                <code translate="no">{project.root}</code>
                <span className="muted" data-config={project.config.state}>
                  {/* On Project Tools a project without its own settings file runs on the defaults, which is fine there. */}
                  {page === "project-tools" && project.config.state === "missing"
                    ? t("Using OAH's default settings")
                    : t(CONFIG_STATE[project.config.state])}
                </span>
              </p>
              {project.config.state === "invalid" ? <ErrorBox error={project.config.error} /> : null}
            </section>
          ) : null}
          {/* Home has no project card, but a settings file that cannot be read is still said at once. */}
          {project && page === "home" && project.config.state === "invalid" ? <ErrorBox error={project.config.error} /> : null}
          <OtherProjectRuns runs={mapRuns} projectId={project?.id ?? null} />
          {c.notices.length > 0 ? (
            <ul className="notices" aria-label={t("Notices")}>
              {c.notices.map((notice) => (
                <li key={notice.id} className={`notice notice-${notice.level}`}>
                  <strong translate="no">{notice.code}</strong> <CoreText text={notice.message} />
                  {notice.hint ? (
                    <span className="muted">
                      {" "}
                      <CoreText text={notice.hint} />
                    </span>
                  ) : null}
                </li>
              ))}
            </ul>
          ) : null}
          {view.page === "agents" ? (
            <AgentsView
              agents={agents.agents}
              check={agents.check}
              checking={agents.checking}
              selected={view.agent}
              onRescan={() => void agents.rescan()}
              onCheckOpenCode={() => void agents.checkOpenCodeDetails()}
              onCancel={(id) => void agents.cancelCheck(id)}
              onShowAll={() => setView({ page: "agents", agent: null })}
              onReload={agents.reload}
              onViewSkills={(agent) => setView({ page: "installed", skillsAgent: agent })}
              store={agentWork}
              transport={transport}
            />
          ) : null}
          {!onAgents || toolsProject ? (
            <section className="page" aria-labelledby={onAgents ? undefined : "page-title"} hidden={onAgents}>
              {onAgents ? null : ownHead ? (
                <h1 id="page-title" className="visually-hidden">{t(current.label)}</h1>
              ) : (
                <>
                  {/* A crumb of the page's name alone would only repeat the title under it. */}
                  {crumb.length > 1 ? <Crumb /> : null}
                  <h1 id="page-title">{t(current.label)}</h1>
                </>
              )}
              {toolsProject ? (
                <div className="page-kept" hidden={!toolsSection}>
                  <ProjectTools key={toolsProject.id} revision={c.projectRevision}
                    section={toolsSection ?? "tools"}
                    shown={Boolean(toolsSection)}
                    onShowSection={(part) => setView({ page: part === "tools" ? "project-tools" : part })}
                    transport={transport} projectId={toolsProject.id} projectName={projectName(toolsProject)}
                    mapRuns={mapRuns} setup={setup} onPrepare={() => setup.start(toolsProject)}
                    onOpenSettings={openJevKey}
                    onOpenGeminiDevice={openGeminiDevice}
                    onKeepRun={(keep) => {
                      const id = toolsProject.id;
                      setKeptTools((now) => (keep ? id : now === id ? null : now));
                    }} />
                </div>
              ) : null}
              {onAgents ? null : page === "settings" ? (
                <SettingsTabs tab={settingsTab} onTab={setSettingsTab} focus={settingsFocus} panels={{
                  general: () => (
                    <>
                      <section className="tool-settings preferences-settings" aria-labelledby="preferences-title">
                        <h2 id="preferences-title">{t("Preferences")}</h2>
                        <LanguageSettings
                          choice={c.language}
                          unsaved={c.languageUnsaved}
                          disabled={c.settings.status !== "ready"}
                          onChange={(choice) => void c.setLanguage(choice)}
                        />
                        <div className="settings-row" data-row="theme">
                          <div className="settings-row-text">
                            <label className="settings-row-label" htmlFor="ui-theme">{t("Theme")}</label>
                          </div>
                          <div className="settings-row-action">
                            <select id="ui-theme" value={theme} disabled={c.settings.status !== "ready"}
                              onChange={(event) => void c.setTheme(event.target.value as Theme)}>
                              {THEMES.map((item) => (
                                <option key={item.value} value={item.value}>
                                  {t(item.label)}
                                </option>
                              ))}
                            </select>
                          </div>
                        </div>
                      </section>
                      <CliPathSettings transport={transport} />
                      <section className="tool-settings version-settings" aria-labelledby="version-title">
                        <h2 id="version-title">{t("Version and updates")}</h2>
                        <AppUpdatesView updates={updates}>
                          <AppInfoLine info={c.info} onRetry={c.reloadInfo} cliRetry={c.cliRetry} onRetryCli={c.retryCliSetup} alwaysRetry />
                        </AppUpdatesView>
                      </section>
                    </>
                  ),
                  jev: () => (
                    <>
                      <JevKeySettings transport={transport} />
                      <JevAutoSettings transport={transport} project={project} onOpenProject={() => setView({ page: "project-tools" })} />
                    </>
                  ),
                  gemini: () => <BridgeSettings transport={transport} />,
                }} />
              ) : !project && needsProject ? (
                <NoProject text={t(needsProject)} busy={c.projectBusy} onOpen={() => openProject()} />
              ) : page === "home" ? (
                <Home transport={transport} project={project} busy={c.projectBusy} agents={agents.agents} setup={setup}
                  cli={c.info.status === "ready" ? { status: "ready", value: c.info.value.cli } : c.info}
                  onOpenProject={openProject} onOpenRecent={openRecent} onOpen={goHome} />
              ) : page === "setup" && project ? (
                <FirstSetup key={project.id} transport={transport} project={project} step={view.page === "setup" ? (view.step ?? "agents") : "agents"}
                  agents={agents.agents} checking={agents.checking} setup={setup} runs={mapRuns}
                  onRecheck={(ids) => void agents.rescan({ agents: ids, sign_in: true, focus: false })}
                  onStep={(step) => setView({ page: "setup", step })}
                  onOpen={(target) => (target === "agents" ? setView({ page: "agents", agent: null }) : setView({ page: target }))} />
              ) : page === "next" && project ? (
                <NextStep key={project.id} transport={transport} project={project} agents={agents.agents} setup={setup}
                  cli={c.info.status === "ready" ? { status: "ready", value: c.info.value.cli } : c.info} onOpen={goHome} />
              ) : toolsSection ? null : page === "working" && project ? (
                <WorkingView key={project.id} transport={transport} projectId={project.id} activityReader={activity}
                  onOpenImpact={() => setView({ page: "impact" })}
                  onOpenGates={(session) => setView({ page: "verification", session })} />
              ) : page === "verification" && project ? (
                <VerificationView key={project.id} projectId={project.id} activityReader={activity}
                  focusSession={view.page === "verification" ? (view.session ?? null) : null} />
              ) : page === "supervisor" ? (
                <SupervisorView transport={transport} projectId={project?.id ?? null}
                  activityReader={project ? activity : undefined} onOpen={goHome} />
              ) : page === "team-workflow" ? (
                project ? (
                  <TeamWorkflow key={`${project.id}:${c.projectRevision}:${agentStatusKey}`}
                    transport={transport} projectId={project.id} agents={agentRows}
                    onConfigUpgraded={c.notifyConfigUpgrade}
                    onOpenExplore={() => setView({ page: "explore" })} />
                ) : (
                  <NoProject
                    text={t("Open a project to choose which agent does each section. Nothing to show.")}
                    busy={c.projectBusy}
                    onOpen={() => openProject()}
                  />
                )
              ) : page === "project-tools" ? (
                project ? null : (
                  <NoProject
                    text={t("Open a project to see its wiki, Impact Map and Jev settings. Nothing is read until you do.")}
                    busy={c.projectBusy}
                    onOpen={() => openProject()}
                  />
                )
              ) : page === "explore" ? (
                <DiscoveryView
                  transport={transport}
                  review={review}
                  project={project}
                  agents={agents.agents.status === "ready" ? agents.agents.value : null}
                  confirmations={c.confirmations}
                  initialKind={view.page === "explore" ? view.discoverKind : undefined}
                  initialAgent={view.page === "explore" ? view.pluginAgent : undefined}
                  pluginChecks={pluginChecks}
                  onOpenPluginManagement={(agent) => setView({ page: "plugins", pluginAgent: agent })}
                />
              ) : page === "plugins" ? (
                <PluginManagement
                  key={view.page === "plugins" ? (view.pluginAgent ?? "") : ""}
                  transport={transport}
                  pluginChecks={pluginChecks}
                  agents={agentRows}
                  projectId={project?.id ?? null}
                  initialAgent={view.page === "plugins" ? view.pluginAgent : undefined}
                  onFindPlugins={(agent) => setView({ page: "explore", discoverKind: "plugin", pluginAgent: agent })}
                />
              ) : (
                <InstalledView
                  key={JSON.stringify([c.confirmations.selection.project, c.confirmations.selection.generation, view.skillsAgent])}
                  transport={transport}
                  confirmations={c.confirmations}
                  agents={agentRows}
                  initialAgent={view.page === "installed" ? view.skillsAgent : undefined}
                  projectRevision={c.projectRevision}
                  inventoryRevision={c.inventoryRevision}
                  onFindSkills={() => setView({ page: "explore", discoverKind: "skill" })}
                />
              )}
            </section>
          ) : null}
          {/* Settings shows the version once, in its own version and update area. */}
          {page === "settings" ? null : <AppInfoLine info={c.info} onRetry={c.reloadInfo} cliRetry={c.cliRetry} onRetryCli={c.retryCliSetup} />}
        </main>
        </CrumbContext.Provider>
      </div>

      <ToastStack toasts={c.toasts} onDismiss={c.dismissToast} />
    </div>
    {lifecycle ? (
      <DesktopLifecycle controller={c} setup={setup} transport={transport} native={lifecycle} activityReader={activity}
        projectName={project ? projectName(project) : null} onObscureChange={setObscured} />
    ) : null}
    </>
  );
}
