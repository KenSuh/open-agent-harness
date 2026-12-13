// 한국어: 팀 작업 흐름 화면(1단 프로젝트 문답형 설계 인계·2단 기능별 작업 흐름: 섹션 카드·에이전트 선택·단일 배너·배정 바로 적용·업그레이드 확인·규칙 동기 상태·고급 보기)과 프로젝트 도구 화면(위키·영향 지도·Jev 상태 카드·설정 편집 진입). 판단은 모두 core 응답을 그대로 쓴다.
import { useCallback, useEffect, useId, useRef, useState, type ReactNode } from "react";
import type {
  DriftDto,
  AgentId,
  AgentOptionDto,
  AgentStatusDto,
  BannerDto,
  ErrorDto,
  PresetApplyReq,
  PresetDto,
  ProjectToolDto,
  ProjectToolId,
  ProjectToolsDto,
  ProjectSkillEngine,
  RulesStateDto,
  SectionDto,
  StagesSetDto,
  StagesSetReq,
  ToolPathBase,
  WorkflowDto,
} from "./contract";
import { CoreText, rich, useI18n, useT, type MessageId, type Translate } from "./i18n";
import { JevControls } from "./jev-controls";
import { ProjectWikiIndex } from "./project-wiki-index";
import { ToolSettingsPanel, useToolSettings, type ToolSettings } from "./project-tools-settings";
import { ProjectWikiPanel, type WikiPanelHandle } from "./project-wiki";
import { GraphifyCheck, ImpactMapActions, mapBuiltText, startMapRun, useMapRun, type MapRun, type MapRuns } from "./project-impact-map";
import { HelpButton } from "./help-dialog";
import { Icon, type IconName } from "./icons";
import { ImpactExplorer } from "./project-explorer";
import { PREP_WIKI_ACTION_ID, ProjectPreparation, usePreparation } from "./project-setup";
import { BridgeWorkerAccess, ProjectJevApprovals } from "./project-settings";
import { ProjectWikiImport, useWikiConfirmed } from "./project-wiki-import";
import type { Preparation, ProjectSetup } from "./projectSetup";
import { toErrorDto, type Transport } from "./transport/types";

type PageLoad = { status: "loading" } | { status: "ready"; value: WorkflowDto } | { status: "error"; error: ErrorDto };

/** The save waiting for the one-time upgrade approval of a v0.4.0 config. */
type Pending = { kind: "stages"; req: StagesSetReq } | { kind: "preset"; req: PresetApplyReq };

/** A short line under the banner after an action; errors keep their code and hint. */
type Status = { level: "info" | "error"; text: string; hint?: string | null } | null;
type ConfigUpgraded = (projectId: string, status: NonNullable<Status>) => void;
const CONFIG_BACKUP = ".oah/config.toml.v0.4.bak";

function optionLabel(option: AgentOptionDto, t: Translate): string {
  if (option.installed === false) return t("{name} (not installed)", { name: option.name });
  if (option.sign_in === "signed-out") return t("{name} (signed out)", { name: option.name });
  return option.name;
}

/** Core's built-in label of the planning stage. In this UI it is the feature's design and work packet. */
const BUILTIN_PLAN_LABEL = "Plan & Clarify";

/** A stage's label: the built-in planning label says what the stage produces; any other label is shown as written. */
export function stageLabel(label: string, t: Translate, loose: (text: string) => string): string {
  return label === BUILTIN_PLAN_LABEL ? t("Feature design & packet") : loose(label);
}

/** The same stage in a word, for chips beside an agent; the full name stays in the stage table. */
export function stageShortLabel(label: string, t: Translate, loose: (text: string) => string): string {
  return label === BUILTIN_PLAN_LABEL ? t("Design") : loose(label);
}

/** What each banner kind means, for a language core's own sentence is not written in. */
const BANNER_LEAD: Record<BannerDto["kind"], MessageId> = {
  "not-installed": "An agent that is not installed has a section.",
  "not-signed-in": "An agent with a section is not signed in.",
  "sign-in-unknown": "OAH could not confirm the sign-in of an agent with a section.",
  "not-independent": "Sections that must use different agents share one.",
  ready: "Every section has an agent that is ready.",
};

function WorkflowBanner({ banner }: { banner: BannerDto }) {
  const { locale, t, loose } = useI18n();
  // English shows core's sentence. Another language shows it when the dictionary knows it. Otherwise it says what
  // the kind means, and adds core's own sentence only when nothing else on the banner carries its facts: "Ready"
  // has none, and the agents that are not signed in are listed below with how to sign in.
  const known = locale === "en" || loose(banner.message) !== banner.message;
  const saidBelow = banner.kind === "not-signed-in" || banner.kind === "ready";
  return (
    <div className={`workflow-banner banner-${banner.kind}`} role="status" aria-label={t("Workflow status")} data-kind={banner.kind}>
      {known ? (
        <p>
          <CoreText text={banner.message} />
        </p>
      ) : (
        <>
          <p>{t(BANNER_LEAD[banner.kind])}</p>
          {saidBelow ? null : (
            <p className="muted" lang="en">
              {banner.message}
            </p>
          )}
        </>
      )}
      {banner.kind === "not-signed-in" ? (
        <ul>
          {banner.agents.map((agent) => (
            <li key={agent.id}>
              <span translate="no">{agent.name}</span>:{" "}
              {agent.login_hint.is_command || locale === "en" ? (
                <code translate="no">{agent.login_hint.text}</code>
              ) : (
                <CoreText text={agent.login_hint.text} />
              )}
              {agent.login_hint.is_command ? (
                <button type="button" onClick={() => void navigator.clipboard?.writeText(agent.login_hint.text)}>
                  {t("Copy")}
                </button>
              ) : null}
            </li>
          ))}
        </ul>
      ) : null}
    </div>
  );
}

const GEMINI_RULES_FILE = "GEMINI.md";

/** What core's drift line says after the name of its file, for the lines that are little more than that name. */
const DRIFT_ABOUT_FILE: readonly (readonly [RegExp, MessageId])[] = [
  [/^ is missing$/, "{file} is missing"],
  [/^ differs from the OAH rule$/, "{file} differs from the OAH rule"],
  [/^ has no (\S+) line$/, "{file} has no {line} line"],
];

/**
 * One drift line's sentence. English shows core's. Another language tells the line's shape by the file the line
 * itself names, so that "AGENTS.md is missing" is not mistaken for any other sentence that ends the same way.
 */
function DriftMessage({ line }: { line: DriftDto }) {
  const { locale, t } = useI18n();
  if (locale !== "en" && line.message.startsWith(line.path)) {
    const rest = line.message.slice(line.path.length);
    for (const [shape, id] of DRIFT_ABOUT_FILE) {
      const found = shape.exec(rest);
      if (found) {
        return rich(t(id), {
          file: <span translate="no">{line.path}</span>,
          line: <code translate="no">{found[1]}</code>,
        });
      }
    }
  }
  return <CoreText text={line.message} />;
}

function RulesTile({ rules, upgrade, onSync, busy }: {
  rules: RulesStateDto;
  upgrade: boolean;
  onSync: () => void;
  busy: boolean;
}) {
  const t = useT();
  const warningId = useId();
  if (rules.synced && !upgrade) {
    return (
      <section className="rules-tile rules-synced" aria-label={t("Rules")}>
        <span>{t("Rules: in sync")}</span>
      </section>
    );
  }
  // Core says which files a sync would write: a first Gemini CLI install shows up here as GEMINI.md to create.
  const createsGeminiRules = rules.writes.some((write) => write.path === GEMINI_RULES_FILE && write.action === "create");
  return (
    <section className={rules.synced ? "rules-tile rules-synced" : "rules-tile rules-not-synced"} aria-label={t("Rules")} role={rules.synced ? undefined : "alert"}>
      <strong>{t(rules.synced ? "Rules: in sync" : "Rules: not synced")}</strong>
      {rules.error ? (
        <p>
          <span translate="no">{rules.error.code}</span>: <CoreText text={rules.error.message} />
          {rules.error.hint ? (
            <span className="muted">
              {" "}
              <CoreText text={rules.error.hint} />
            </span>
          ) : null}
        </p>
      ) : rules.drift.length > 0 ? (
        <ul>
          {rules.drift.map((line) => (
            <li key={`${line.path}:${line.message}`}>
              <span translate="no">{line.code}</span>: <DriftMessage line={line} />
            </li>
          ))}
        </ul>
      ) : null}
      {createsGeminiRules ? (
        <p className="muted" data-rules-help="gemini">
          {rich(t(upgrade
            ? "Gemini CLI reads its rules from {file}. Sync creates it."
            : "Gemini CLI reads its rules from {file}. Sync now creates it."), {
            file: <code translate="no">{GEMINI_RULES_FILE}</code>,
          })}
        </p>
      ) : null}
      {upgrade ? (
        <p id={warningId}>
          {rich(t("Sync will upgrade the settings and keep the original at {backup}. The OAH 0.4 CLI cannot read the updated settings and can overwrite the rules."), {
            backup: <code translate="no">{CONFIG_BACKUP}</code>,
          })}
        </p>
      ) : null}
      <button type="button" onClick={onSync} disabled={busy} aria-describedby={upgrade ? warningId : undefined}>
        {t(upgrade ? "Upgrade settings and sync" : "Sync now")}
      </button>
    </section>
  );
}

function SectionCard({
  section,
  sections,
  agents,
  busy,
  onAssign,
  onIndependence,
}: {
  section: SectionDto;
  sections: SectionDto[];
  agents: AgentOptionDto[];
  busy: boolean;
  onAssign: (section: string, agent: AgentId) => void;
  onIndependence: (section: string, of: string[]) => void;
}) {
  const { t, loose } = useI18n();
  const others = sections.filter((other) => other.id !== section.id);
  const known = section.agent === null || agents.some((option) => option.id === section.agent);
  return (
    <article className="section-card" aria-label={stageLabel(section.label, t, loose)} data-section={section.id}>
      <h3>{stageLabel(section.label, t, loose)}</h3>
      <label>
        <span>{t("Agent")}</span>
        <select
          value={section.agent ?? ""}
          disabled={busy}
          onChange={(event) => onAssign(section.id, event.target.value as AgentId)}
        >
          {section.agent === null ? (
            <option value="" disabled>
              {t("Not assigned")}
            </option>
          ) : null}
          {known ? null : <option value={section.agent ?? ""}>{section.agent}</option>}
          {agents.map((option) => (
            <option key={option.id} value={option.id} disabled={option.disabled_reason !== null && option.id !== section.agent}>
              {optionLabel(option, t)}
            </option>
          ))}
        </select>
      </label>
      <p className="muted">
        {rich(t("From: {source}"), { source: <span translate="no">{section.source}</span> })}
      </p>
      {others.length > 0 ? (
        <fieldset className="independence">
          <legend>{t("Use a different agent than")}</legend>
          {others.map((other) => {
            const checked = section.independent_of.includes(other.id);
            return (
              <label key={other.id}>
                <input
                  type="checkbox"
                  checked={checked}
                  disabled={busy}
                  onChange={() =>
                    onIndependence(
                      section.id,
                      checked
                        ? section.independent_of.filter((id) => id !== other.id)
                        : [...section.independent_of, other.id],
                    )
                  }
                />
                {stageLabel(other.label, t, loose)}
              </label>
            );
          })}
        </fieldset>
      ) : null}
    </article>
  );
}

function UpgradePrompt({ text, onAccept, onCancel }: { text: string; onAccept: () => void; onCancel: () => void }) {
  const { locale, t } = useI18n();
  return (
    <div className="upgrade-prompt" role="dialog" aria-modal="true" aria-label={t("Upgrade the project settings")}>
      <p lang={locale === "en" ? undefined : "en"}>{text}</p>
      <div className="upgrade-actions">
        <button type="button" onClick={onAccept}>
          {t("Upgrade and save")}
        </button>
        <button type="button" onClick={onCancel}>
          {t("Cancel")}
        </button>
      </div>
    </div>
  );
}

/** The role the presets name for planning. Research and build lets the person choose who plans. */
const PLANNING_SECTION = "plan";
const CHOOSABLE_PRESET = "research-build";

const PRESET_ABOUT: Partial<Record<string, MessageId>> = {
  balanced: "Applies OAH's default mapping: one agent designs each feature and writes the code, and a different agent reviews and fixes it.",
  "research-build":
    "Like the default, but feature design goes to an agent that researches first. Gemini CLI is suggested when it can be used. The preview lets you pick another installed agent, even one that writes or reviews the code.",
};

/** A plainer title for a built-in preset, used only while core still calls it by its built-in label. */
const PRESET_TITLE: Partial<Record<string, readonly [label: string, title: MessageId]>> = {
  balanced: ["Balanced", "Default role assignment"],
};

function presetTitle(preset: PresetDto, t: Translate, loose: (text: string) => string): string {
  const own = PRESET_TITLE[preset.id];
  return own && own[0] === preset.label ? t(own[1]) : loose(preset.label);
}

/** What Apply would do for one preset and one planning choice, worked out from core's answer alone. */
interface PresetPreview {
  stages: { section: string; agent: AgentId }[];
  /** Whether core's fixed preset path writes exactly these stages. */
  fixed: boolean;
  blockers: string[];
  /** The planning agent is not chosen: its row says so instead of promising the preset's own agent. */
  unchosen?: boolean;
}

function eligible(agent: AgentOptionDto | undefined): boolean {
  return agent !== undefined && agent.installed === true && agent.disabled_reason === null;
}

/** The planning agent a preview starts with: Gemini CLI when it can be used, else the one planning now when it can. */
function defaultPlanner(view: WorkflowDto, preset: PresetDto): AgentId | null {
  const planner = preset.stages.find((stage) => stage.section === PLANNING_SECTION);
  if (!planner) return null;
  const options = view.agents;
  if (eligible(options.find((agent) => agent.id === planner.agent))) return planner.agent;
  const current = view.sections.find((section) => section.id === PLANNING_SECTION)?.agent;
  return current && eligible(options.find((agent) => agent.id === current)) ? current : null;
}

function previewOf(view: WorkflowDto, preset: PresetDto, chosen: AgentId | null, t: Translate, loose: (text: string) => string): PresetPreview {
  const planner = preset.id === CHOOSABLE_PRESET ? preset.stages.find((stage) => stage.section === PLANNING_SECTION) : undefined;
  if (!planner) {
    return { stages: preset.stages, fixed: true, blockers: preset.disabled_reason ? [loose(preset.disabled_reason)] : [] };
  }
  const planning = chosen ?? defaultPlanner(view, preset);
  const stages = preset.stages.map((stage) => (stage.section === PLANNING_SECTION && planning ? { ...stage, agent: planning } : stage));
  const blockers: string[] = [];
  if (planning === planner.agent) {
    // The preset as core defines it: core's own reason, if it has one, is the whole answer.
    if (preset.disabled_reason) blockers.push(loose(preset.disabled_reason));
    return { stages, fixed: true, blockers };
  }
  if (planning === null) {
    blockers.push(t(view.agents.some(eligible) ? "Choose a planning agent to continue." : "No installed agent can plan. Install one, then check the agents again on the Agents page."));
  }
  // An alternate planner: every other agent the preset uses must be here, each reason said once.
  const named = new Set<AgentId>();
  for (const stage of preset.stages) {
    if (stage.section === PLANNING_SECTION || named.has(stage.agent)) continue;
    named.add(stage.agent);
    const option = view.agents.find((agent) => agent.id === stage.agent);
    if (eligible(option)) continue;
    const name = option?.name ?? stage.agent;
    blockers.push(
      option && option.installed === null
        ? t("{name} has not been checked yet. Check the agents on the Agents page first.", { name })
        : t("{name} is not installed. Install it, then check the agents again on the Agents page.", { name }),
    );
  }
  return { stages, fixed: false, blockers, unchosen: planning === null };
}

/**
 * Two assignment shortcuts, side by side. Choosing one only previews it: the roles it would change are listed, and
 * nothing is written until Apply, which sends exactly what is listed. Core's fixed preset is used where it is valid; a
 * different feature planner for Research and build is chosen inside its preview and saved through the ordinary stage
 * assignment, so the cards never look like a second current setting.
 */
function RolePresets({
  view,
  busy,
  onApply,
}: {
  view: WorkflowDto;
  busy: boolean;
  onApply: (next: Pending) => void;
}) {
  const { t, loose } = useI18n();
  const helpId = useId();
  const [selected, setSelected] = useState<string | null>(null);
  const [planner, setPlanner] = useState<AgentId | null>(null);
  const agentName = (id: AgentId | null) => (id === null ? t("Not assigned") : view.agents.find((agent) => agent.id === id)?.name ?? id);
  const gemini = view.agents.find((agent) => agent.id === "gemini");
  const antigravity = view.agents.find((agent) => agent.id === "antigravity" && eligible(agent));
  const planners = view.agents.filter(eligible);
  const open = view.presets.find((preset) => preset.id === selected);
  const openPreview = open ? previewOf(view, open, planner, t, loose) : null;

  return (
    <section className="role-presets" aria-label={t("Assignment shortcuts")}>
      <h3>{t("Assignment shortcuts")}</h3>
      <p className="muted">{t("A shortcut fills in the stage assignments above. Preview it first: nothing is saved until you apply it.")}</p>
      <div className="preset-cards">
        {view.presets.map((preset) => {
          const choosable = preset.id === CHOOSABLE_PRESET && preset.stages.some((stage) => stage.section === PLANNING_SECTION);
          const about = PRESET_ABOUT[preset.id];
          const planning = choosable ? (planner ?? defaultPlanner(view, preset)) : null;
          const unconfirmed = planning === "gemini" && gemini?.installed === true && gemini.sign_in !== "signed-in";
          return (
            <article className="preset-card" key={preset.id} data-preset-card={preset.id} aria-label={presetTitle(preset, t, loose)}>
              <h4>{presetTitle(preset, t, loose)}</h4>
              {about ? <p>{t(about)}</p> : null}
              {unconfirmed ? (
                <details className="preset-help" data-help="gemini-sign-in">
                  <summary id={helpId}>{t("Gemini CLI sign-in help")}</summary>
                  <p className="muted">
                  {rich(
                    t("Gemini CLI is installed, but OAH cannot confirm that it is signed in. Run {command} in a terminal to check. If Google sign-in works and the CLI then reports a Gemini Code Assist license or permission error, ask the administrator of the selected Google Cloud project to check your access to it: the Code Assist license and the IAM access. Other permission errors can have other causes."),
                    { command: <code translate="no">gemini</code> },
                  )}
                  {antigravity ? " " + t("{name} is installed too and can be assigned to a section below.", { name: antigravity.name }) : null}
                  </p>
                </details>
              ) : null}
              <button
                type="button"
                data-preset={preset.id}
                aria-pressed={selected === preset.id}
                aria-describedby={unconfirmed ? helpId : undefined}
                disabled={busy}
                onClick={() => setSelected(preset.id)}
              >
                {t("Preview {name}", { name: presetTitle(preset, t, loose) })}
              </button>
            </article>
          );
        })}
      </div>
      {open && openPreview ? (
        <div className="preset-preview" role="region" aria-label={t("Preview")} data-preview={open.id}>
          <h4>{t("What {name} will change", { name: presetTitle(open, t, loose) })}</h4>
          {open.id === CHOOSABLE_PRESET && open.stages.some((stage) => stage.section === PLANNING_SECTION) ? (
            <label className="preset-planner">
              <span>{t("Feature design agent to apply")}</span>
              <select
                value={planner ?? defaultPlanner(view, open) ?? ""}
                disabled={busy || planners.length === 0}
                onChange={(event) => setPlanner(event.target.value as AgentId)}
              >
                {(planner ?? defaultPlanner(view, open)) === null ? (
                  <option value="" disabled>
                    {t("Choose an agent")}
                  </option>
                ) : null}
                {planners.map((option) => (
                  <option key={option.id} value={option.id}>
                    {optionLabel(option, t)}
                  </option>
                ))}
              </select>
            </label>
          ) : null}
          <ul>
            {openPreview.stages.map((stage) => {
              const section = view.sections.find((candidate) => candidate.id === stage.section);
              const from = section?.agent ?? null;
              return (
                <li key={stage.section} data-stage={stage.section}>
                  <strong>{stageLabel(section?.label ?? stage.section, t, loose)}</strong>{" "}
                  {openPreview.unchosen && stage.section === PLANNING_SECTION
                    ? t("{from} → {to}", { from: agentName(from), to: t("Not chosen yet") })
                    : from === stage.agent
                    ? t("{agent} (no change)", { agent: agentName(from) })
                    : t("{from} → {to}", { from: agentName(from), to: agentName(stage.agent) })}
                </li>
              );
            })}
          </ul>
          <p className="muted">{t("Only the roles this project has are changed.")}</p>
          {openPreview.blockers.length > 0 ? (
            <ul className="preset-blockers" role="status">
              {openPreview.blockers.map((reason) => (
                <li key={reason}>{reason}</li>
              ))}
            </ul>
          ) : null}
          <div className="preset-actions">
            <button
              type="button"
              data-preset-apply
              disabled={busy || openPreview.blockers.length > 0}
              onClick={() =>
                onApply(
                  openPreview.fixed
                    ? { kind: "preset", req: { preset: open.id } }
                    : { kind: "stages", req: { stages: openPreview.stages } },
                )
              }
            >
              {t("Apply {name}", { name: presetTitle(open, t, loose) })}
            </button>
            <button type="button" data-preset-cancel disabled={busy} onClick={() => setSelected(null)}>
              {t("Cancel")}
            </button>
          </div>
        </div>
      ) : null}
    </section>
  );
}

function Assignments({ transport, projectId, onConfigUpgraded }: {
  transport: Transport;
  projectId: string;
  onConfigUpgraded: ConfigUpgraded;
}) {
  const t = useT();
  const [page, setPage] = useState<PageLoad>({ status: "loading" });
  const [busy, setBusy] = useState(false);
  const [pending, setPending] = useState<Pending | null>(null);
  const [status, setStatus] = useState<Status>(null);
  const [applied, setApplied] = useState(0);
  const reads = useRef(0);

  const load = useCallback(async () => {
    const read = ++reads.current;
    setPage({ status: "loading" });
    try {
      const value = await transport.sectionsShow({ project_id: projectId, input: {} });
      if (read !== reads.current) return null;
      setPage({ status: "ready", value });
      return value;
    } catch (error) {
      if (read === reads.current) setPage({ status: "error", error: toErrorDto(error) });
      return null;
    }
  }, [transport, projectId]);

  useEffect(() => {
    void load();
  }, [load]);

  const settle = useCallback((result: StagesSetDto) => {
    setPage({ status: "ready", value: result.workflow });
    // A saved preview is done: the next one starts from what was saved.
    setApplied((count) => count + 1);
    if (result.synced) {
      setStatus({ level: "info", text: result.upgraded ? t("Upgraded the settings and saved.") : t("Saved.") });
    } else {
      const reason = result.sync_error;
      setStatus({
        level: "error",
        text: reason
          ? t("Saved, but AGENTS.md is not synced: {reason}", { reason: `${reason.code}: ${reason.message}` })
          : t("Saved, but AGENTS.md is not synced."),
        hint: reason?.hint ?? null,
      });
    }
  }, [t]);

  const run = useCallback(
    async (next: Pending, approveUpgrade?: string) => {
      setBusy(true);
      setStatus(null);
      try {
        switch (next.kind) {
          case "stages":
            settle(await transport.stagesSet({
              project_id: projectId,
              input: { ...next.req, approve_upgrade: approveUpgrade },
            }));
            break;
          case "preset":
            settle(await transport.presetApply({
              project_id: projectId,
              input: { ...next.req, approve_upgrade: approveUpgrade },
            }));
            break;
        }
      } catch (raw) {
        const error = toErrorDto(raw);
        if (error.code === "OAH_CONFIG_UPGRADE_REQUIRED") {
          const current = await load();
          if (current?.upgrade_warning && current.config_sha256) {
            setPending(next);
          } else if (current) {
            setStatus({ level: "error", text: t("The settings changed on disk. Repeat the change.") });
          }
        } else if (error.code === "OAH_CONFIG_CHANGED") {
          setStatus({ level: "error", text: t("The settings changed on disk. Repeat the change.") });
          await load();
        } else {
          setStatus({ level: "error", text: `${error.code}: ${error.message}`, hint: error.hint });
        }
      } finally {
        setBusy(false);
      }
    },
    [transport, projectId, settle, load, t],
  );

  const syncNow = useCallback(async (approveUpgrade: string | null) => {
    setBusy(true);
    try {
      const result = await transport.rulesSync({
        project_id: projectId,
        input: approveUpgrade ? { approve_upgrade: approveUpgrade } : {},
      });
      const reason = `${result.error?.code ?? ""} ${result.error?.message ?? ""}`.trim();
      const feedback: NonNullable<Status> = result.synced
          ? {
              level: "info",
              text: result.config_backup
                ? t("Project settings upgraded and rules synced. Backup saved at {backup}.", { backup: result.config_backup })
                : t("Rules synced."),
            }
          : {
              level: "error",
              text: t(result.config_backup ? "Project settings upgraded. Rule sync failed ({reason})." : "Rules not synced: {reason}", { reason }),
            };
      if (result.config_backup) onConfigUpgraded(projectId, feedback);
      else setStatus(feedback);
    } catch (raw) {
      const error = toErrorDto(raw);
      if (error.code === "OAH_CONFIG_BACKUP_CONFLICT") {
        setStatus({
          level: "error",
          text: t("A different backup already exists at {backup}. Move it to a different name and try again.", { backup: CONFIG_BACKUP }),
          hint: error.code,
        });
      } else {
        setStatus({ level: "error", text: `${error.code}: ${error.message}`, hint: error.hint });
      }
    } finally {
      await load();
      setBusy(false);
    }
  }, [transport, projectId, load, onConfigUpgraded, t]);

  if (page.status === "loading") return <p className="muted">{t("Loading the team workflow…")}</p>;
  if (page.status === "error") {
    return (
      <div className="error-box" role="alert">
        <strong translate="no">{page.error.code}</strong>
        <p>
          <CoreText text={page.error.message} />
        </p>
        {page.error.hint ? (
          <p className="muted">
            <CoreText text={page.error.hint} />
          </p>
        ) : null}
        <button type="button" onClick={() => void load()}>
          {t("Retry")}
        </button>
      </div>
    );
  }
  const view = page.value;
  const controlsDisabled = busy || pending !== null;
  const syncUpgrade = view.config_format === "legacy" && view.upgrade_warning ? view.config_sha256 : null;

  return (
    <>
      <WorkflowBanner banner={view.banner} />
      {status ? (
        <p className={status.level === "error" ? "workflow-status status-error" : "workflow-status"} role="status">
          {status.text}
          {status.hint ? <span className="muted"> {status.hint}</span> : null}
        </p>
      ) : null}
      {pending && view.upgrade_warning && view.config_sha256 ? (
        <UpgradePrompt
          text={view.upgrade_warning}
          onAccept={() => {
            setPending(null);
            void run(pending, view.config_sha256 ?? undefined);
          }}
          onCancel={() => setPending(null)}
        />
      ) : null}
      <RulesTile rules={view.rules} upgrade={syncUpgrade !== null} onSync={() => void syncNow(syncUpgrade)} busy={controlsDisabled} />
      {view.notices.length > 0 ? (
        <ul className="notices" aria-label={t("Workflow notices")}>
          {view.notices.map((notice) => (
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
      {view.notes.length > 0 ? (
        <ul className="workflow-notes">
          {view.notes.map((note) => (
            <li key={note}>
              <CoreText text={note} />
            </li>
          ))}
        </ul>
      ) : null}
      <h3>{t("Current stage assignments")}</h3>
      <div className="section-cards">
        {view.sections.map((section) => (
          <SectionCard
            key={section.id}
            section={section}
            sections={view.sections}
            agents={view.agents}
            busy={controlsDisabled}
            onAssign={(id, agent) => void run({ kind: "stages", req: { stages: [{ section: id, agent }] } })}
            onIndependence={(id, of) => void run({ kind: "stages", req: { independent_of: [{ section: id, of }] } })}
          />
        ))}
      </div>
      <RolePresets key={applied} view={view} busy={controlsDisabled} onApply={(next) => void run(next)} />
      <details className="advanced">
        <summary>{t("Advanced")}</summary>
        <h3 translate="no">.oah/config.toml</h3>
        <pre aria-label={t("Config tables")}>{view.advanced.config_tables ? <span translate="no">{view.advanced.config_tables}</span> : t("(no [sections] or [stages] table yet)")}</pre>
        <h3>{t("AGENTS.md block")}</h3>
        <pre aria-label={t("Rules block")}>{view.advanced.block !== null && view.advanced.block !== undefined ? <span translate="no">{view.advanced.block}</span> : t("(no managed block yet)")}</pre>
      </details>
    </>
  );
}

/** What the cards hold: the last answer for this project, whether a check runs, and why the last one failed. */
type ToolsLoad = { value: ProjectToolsDto | null; checking: boolean; error: ErrorDto | null };

const WIKI_OPEN_ID = "project-wiki-open";
/** The Wiki page's Open Index button, where focus returns after the panel it opened closes. */
const WIKI_INDEX_ID = "project-wiki-index-open";

const TOOL_PATH_BASE: Record<ToolPathBase, MessageId> = {
  project: "in the project",
  "git-common-dir": "in the Git folder",
  "state-dir": "in the OAH state folder",
};

/** What each state of each tool means, for a language core's own sentence is not written in. */
const TOOL_STATE_LEAD: Partial<Record<string, MessageId>> = {
  "wiki:found": "This project has a wiki folder.",
  "wiki:detected": "A folder that looks like a wiki was found. It is not selected yet.",
  "wiki:ambiguous": "Several folders look like a wiki. None is selected.",
  "wiki:none": "No wiki folder was found in this project.",
  "wiki:configured-missing": "The settings point to a wiki folder that does not exist.",
  "wiki:invalid": "The wiki folder setting cannot be used.",
  "wiki:link": "The wiki folder is a link. OAH reads only real folders inside the project.",
  "wiki:not-folder": "The wiki path exists but is not a folder.",
  "wiki:permission-denied": "OAH is not allowed to read the wiki folder.",
  "wiki:unreadable": "The wiki folder could not be read.",
  "wiki:settings-unreadable": "The project settings cannot be read, so the wiki folder is unknown.",
  "impact-map:no-git": "This folder is not a Git repository.",
  "impact-map:no-commit": "This Git repository has no commits yet.",
  "impact-map:no-tracked-files": "Git tracks no files here right now.",
  "impact-map:ready": "No Impact Map has been built for this checkout yet.",
  "impact-map:map-found": "An Impact Map file exists. OAH has not checked whether it is current.",
  "impact-map:unknown": "OAH could not tell this repository's state from its files.",
  "jev:off": "Jev is off for this project.",
  "jev:on": "Jev is turned on in this project's settings.",
  "jev:no-provider": "Jev is switched on, but no provider is set, so it does not run.",
  "jev:unknown-provider": "Jev is switched on with a provider OAH does not know, so it does not run.",
  "jev:invalid": "The Jev setting cannot be used.",
  "jev:settings-unreadable": "The project settings cannot be read, so the Jev setting is unknown.",
};

/**
 * One card, top to bottom: the tool's name, what was found, why when it is a problem, the next step, the card's own
 * action, then its files and settings. Only one card's settings are open at a time, and an open card takes the full
 * row. The Project Wiki card also opens the wiki panel; while that is open no settings are, and the other way round.
 */
function ToolCard({
  tool,
  settings,
  saved,
  wiki,
  checked,
  primary,
  page = false,
  children,
}: {
  tool: ProjectToolDto;
  settings: ToolSettings;
  saved: string | null;
  /** Whether the wiki panel is open, how to open it, and the panel itself on the Project Wiki card. */
  wiki: { open: boolean; show: () => void; panel: ReactNode };
  /** What a finished run found, shown in place of the status and next step of a read that checks nothing. */
  checked?: string | null;
  /** The card's own action, placed before its files and settings. */
  primary?: ReactNode;
  /** On a page of its own the card lays its work beside its files and optional tools. */
  page?: boolean;
  children?: ReactNode;
}) {
  const { t, loose } = useI18n();
  const titleId = `project-tool-${tool.id}`;
  const open = settings.editor?.tool === tool.id;
  const wikiHere = tool.id === "wiki" && wiki.open;
  const name = loose(tool.name);
  // On its own page the summary above says what to do next and holds the wiki's open button.
  const summarized = page && tool.id === "wiki";
  const main = (
    <>
      <h3 id={titleId}>{name}</h3>
      <p className="tool-status" data-checked={checked ? "" : undefined}>
        {checked ?? <CoreText text={tool.status} lead={TOOL_STATE_LEAD[`${tool.id}:${tool.state}`]} />}
      </p>
      {tool.reason ? (
        <p className="tool-reason">
          <CoreText text={tool.reason} />
        </p>
      ) : null}
      {checked ? (
        // A finished run is the newest thing known: the advice of the earlier read (to refresh) no longer applies.
        <p className="tool-next" data-after-run>
          {t("Nothing more is needed now. Refresh the map again after this checkout changes.")}
        </p>
      ) : (primary && tool.state === "ready") || summarized ? null : (
        <p className="tool-next">
          <strong>{t("Next step:")}</strong> <CoreText text={tool.next_step} />
        </p>
      )}
      {primary}
    </>
  );
  const facts = (
    <>
      {tool.paths.length > 0 ? (
        <ul className="tool-paths">
          {tool.paths.map((path) => (
            <li key={`${path.base}:${path.path}`}>
              {loose(path.label)}: <code translate="no">{path.path}</code> <span className="muted">({t(TOOL_PATH_BASE[path.base])})</span>
            </li>
          ))}
        </ul>
      ) : null}
      {tool.notes.length > 0 ? (
        page ? (
          // On a page of its own the notes are background: one press away, so the work stays first.
          <details className="tool-more" data-more="notes">
            <summary>{t("Details")}</summary>
            <ul className="tool-notes">
              {tool.notes.map((note) => (
                <li key={note}>
                  <CoreText text={note} />
                </li>
              ))}
            </ul>
          </details>
        ) : (
          <ul className="tool-notes">
            {tool.notes.map((note) => (
              <li key={note}>
                <CoreText text={note} />
              </li>
            ))}
          </ul>
        )
      ) : null}
    </>
  );
  const work = (
    <>
      {saved ? <p className="tool-saved">{saved}</p> : null}
      {open ? (
        <ToolSettingsPanel name={name} settings={settings} />
      ) : wikiHere ? (
        wiki.panel
      ) : settings.editor ? (
        <p className="muted tool-settings-wait">{t("Close the open settings to edit these.")}</p>
      ) : wiki.open ? (
        <p className="muted tool-settings-wait">{t("Close the wiki panel to edit these.")}</p>
      ) : (
        <div className="tool-actions">
          {tool.id === "wiki" && !page ? (
            <button type="button" className="tool-save" id={WIKI_OPEN_ID} onClick={wiki.show}>
              {t("Wiki Setup & Search")}
            </button>
          ) : null}
          <button type="button" className="tool-edit" id={`project-tool-edit-${tool.id}`} onClick={() => settings.open(tool.id)}>
            {t("Edit {name} Settings", { name })}
          </button>
        </div>
      )}
    </>
  );
  return (
    <article
      className="tool-card"
      aria-labelledby={titleId}
      data-tool={tool.id}
      data-state={tool.state}
      data-layout={page ? "page" : undefined}
      data-editing={open || wikiHere ? "" : undefined}
    >
      {page ? (
        // A page of its own: the work on the wide side, the files, notes and optional tools beside it.
        <>
          <div className="tool-card-main">
            {main}
            {work}
          </div>
          <div className="tool-card-side">
            {facts}
            {children}
          </div>
        </>
      ) : (
        <>
          {main}
          {facts}
          {work}
          {children}
        </>
      )}
    </article>
  );
}

const JEV_CHIP: Partial<Record<string, Chip>> = {
  on: { label: "On", tone: "ok" },
  off: { label: "Off", tone: "idle" },
};

/**
 * Project Settings' Jev: this project's own setting, then this device's approvals for it, each in one row with its one
 * action. On and Off are said by the chip alone; a setting that cannot run says why and how to fix it in its row.
 * Core's full status (with the provider), files and notes are one press away under Details.
 * The settings editor and the approval review open below their row and take the card's full width.
 */
function JevSettingsCard({ tool, settings, saved, wikiOpen, active, refresh, transport, projectId, onOpenSettings }: {
  tool: ProjectToolDto;
  settings: ToolSettings;
  saved: string | null;
  wikiOpen: boolean;
  /** Whether the Project Settings page has been shown: the approvals are read only then. */
  active: boolean;
  /** Counts the page's Check Again presses: each reads the approvals again. */
  refresh: number;
  transport: Transport;
  projectId: string;
  onOpenSettings: () => void;
}) {
  const { t, loose } = useI18n();
  const titleId = `project-tool-${tool.id}`;
  const open = settings.editor?.tool === tool.id;
  const name = loose(tool.name);
  const chip = JEV_CHIP[tool.state] ?? { label: "Needs attention", tone: "warn" };
  const lead = TOOL_STATE_LEAD[`${tool.id}:${tool.state}`];
  const exception = chip.tone === "warn";
  return (
    <article
      className="tool-card"
      aria-labelledby={titleId}
      data-tool={tool.id}
      data-state={tool.state}
      data-layout="settings"
      data-editing={open ? "" : undefined}
    >
      <h3 id={titleId}>{name}</h3>
      <div className="settings-row" data-row="config">
        <div className="settings-row-text">
          <span className="settings-row-label">
            {t("This project's settings")}{" "}
            <span className="status-chip" data-tone={chip.tone} data-chip={chip.label}>
              <Icon name={TONE_ICON[chip.tone]} size={14} />
              {t(chip.label)}
            </span>
          </span>
          {exception ? (
            <>
              <p className="tool-status">{lead ? t(lead) : <CoreText text={tool.status} />}</p>
              {tool.reason ? (
                <p className="tool-reason">
                  <CoreText text={tool.reason} />
                </p>
              ) : null}
              <p className="tool-next">
                <strong>{t("Next step:")}</strong> <CoreText text={tool.next_step} />
              </p>
            </>
          ) : null}
        </div>
        {open ? null : (
          <div className="settings-row-action">
            {settings.editor ? (
              <p className="muted tool-settings-wait">{t("Close the open settings to edit these.")}</p>
            ) : wikiOpen ? (
              <p className="muted tool-settings-wait">{t("Close the wiki panel to edit these.")}</p>
            ) : (
              <button type="button" className="tool-edit" id={`project-tool-edit-${tool.id}`} onClick={() => settings.open(tool.id)}>
                {t("Edit {name} Settings", { name })}
              </button>
            )}
          </div>
        )}
      </div>
      {saved ? <p className="tool-saved">{saved}</p> : null}
      {open ? <ToolSettingsPanel name={name} settings={settings} /> : null}
      {active ? <ProjectJevApprovals transport={transport} projectId={projectId} configured={tool.state === "on"} refresh={refresh} onOpenSettings={onOpenSettings} /> : null}
      <details className="tool-more" data-more="jev">
        <summary>{t("Details")}</summary>
        <p className="tool-status-full">
          <CoreText text={tool.status} />
        </p>
        {tool.paths.length > 0 ? (
          <ul className="tool-paths">
            {tool.paths.map((path) => (
              <li key={`${path.base}:${path.path}`}>
                {loose(path.label)}: <code translate="no">{path.path}</code> <span className="muted">({t(TOOL_PATH_BASE[path.base])})</span>
              </li>
            ))}
          </ul>
        ) : null}
        {tool.notes.length > 0 ? (
          <ul className="tool-notes">
            {tool.notes.map((note) => (
              <li key={note}>
                <CoreText text={note} />
              </li>
            ))}
          </ul>
        ) : null}
      </details>
    </article>
  );
}

/**
 * The one place that says an editor or the wiki panel is open, wherever the page is scrolled to. It goes back to the
 * open work or closes it. Closing asks the open work itself, so its own rules hold: a save or a write in progress
 * is not interrupted.
 */
function OpenWork({
  text,
  showLabel,
  closeLabel,
  closeDisabled,
  onShow,
  onClose,
}: {
  text: string;
  showLabel: string;
  closeLabel: string;
  closeDisabled: boolean;
  onShow: () => void;
  onClose: () => void;
}) {
  return (
    <div className="open-work" data-open-work>
      <span>{text}</span>
      <div className="open-work-actions">
        <button type="button" data-open-work-show onClick={onShow}>
          {showLabel}
        </button>
        <button type="button" data-open-work-close aria-disabled={closeDisabled} onClick={onClose}>
          {closeLabel}
        </button>
      </div>
    </div>
  );
}

/** What the hidden status line says: the result of Check Again, or the text of a save. */
type Announcement = { kind: "checked"; tools: readonly ProjectToolDto[] } | { kind: "text"; text: string } | null;

/**
 * The Project Tools page of one project: first the short, ordered preparation (wiki, then Impact Map), then under
 * "More tools" the Project Wiki, Impact Map and Jev cards. Mounting or reading the page starts nothing: only the
 * folder picker, Prepare or a step's own action runs preparation. A card's settings are read only after its Edit
 * button is pressed, and saved only after a preview of the exact changes is confirmed; a step this app cannot do yet
 * is described in the card's text and has no button.
 */
/** Which part of the project area a page shows. `all` is the single Project Tools page of earlier versions. */
export type ToolsSection = "all" | "wiki" | "impact" | "tools";

/** The page each card belongs to when the project area is split into pages. */
const cardSection = (id: ProjectToolId): Exclude<ToolsSection, "all"> => (id === "wiki" ? "wiki" : id === "impact-map" ? "impact" : "tools");

export function ProjectTools({ transport, projectId, revision, projectName, mapRuns, setup, onPrepare, onOpenSettings, onOpenGeminiDevice, onKeepRun, section = "all", shown = true, onShowSection }: {
  transport: Transport;
  projectId: string;
  /** The project's read revision: a new one reads the tool status again and leaves open work, such as the wiki panel, open. */
  revision?: number;
  projectName: string;
  /** Every project's Impact Map run; this page shows and changes only this project's. */
  mapRuns: MapRuns;
  /** The window's preparation flow. The single page shows the current project's steps; split pages leave them to the setup result. */
  setup: ProjectSetup;
  /** Prepares the current project, the way the folder picker does. */
  onPrepare: () => void;
  onOpenSettings: () => void;
  /** Opens this device's Gemini connection in Settings, from the project's Gemini worker access. */
  onOpenGeminiDevice?: () => void;
  /** An existing-document integration started here (true) or its section went away (false). */
  onKeepRun?: (keep: boolean) => void;
  /**
   * The part shown now. One mounted instance serves the Wiki, Impact Map and Project Tools pages, so open work (a
   * wiki panel, a document integration, an explorer) stays as it is while another of these pages is shown.
   */
  section?: ToolsSection;
  /** Whether the page is on screen. A page kept, hidden, behind another page for a run it started is not. */
  shown?: boolean;
  /** Asks the shell to show the page that holds open work, such as an open settings editor or wiki panel. */
  onShowSection?: (section: Exclude<ToolsSection, "all">) => void;
}) {
  const { locale, t, loose } = useI18n();
  const split = section !== "all";
  const shows = (part: Exclude<ToolsSection, "all">) => !split || section === part;
  // Project Settings' own reads (Jev approvals, Gemini worker access) start once that page is on screen, never from
  // Wiki, Impact Map or a page kept hidden behind another one, and stay mounted afterwards so a pending change keeps
  // its guard.
  const settingsShown = shown && section === "tools";
  const [toolsSeen, setToolsSeen] = useState(settingsShown);
  if (settingsShown && !toolsSeen) setToolsSeen(true);
  /** Check Again presses so far: each also has Project Settings' own summaries read their state again. */
  const [recheck, setRecheck] = useState(0);
  const [tools, setTools] = useState<ToolsLoad>({ value: null, checking: true, error: null });
  const [announcement, setAnnouncement] = useState<Announcement>(null);
  const [saved, setSaved] = useState<{ projectId: string; tool: ProjectToolId; text: string } | null>(null);
  const reads = useRef(0);
  const root = useRef<HTMLElement>(null);
  const returnFocus = useRef<{ projectId: string; tool: ProjectToolId } | null>(null);
  /** The project whose wiki panel is open; a panel opened under another project is not shown. */
  const [wikiFor, setWikiFor] = useState<string | null>(null);
  const wikiReturn = useRef<string | null>(null);
  const wikiPanel = useRef<WikiPanelHandle>(null);
  const wikiOpen = wikiFor === projectId;
  /** Which button opened the wiki panel, so focus goes back to it when the panel closes. */
  const wikiOpener = useRef(WIKI_OPEN_ID);
  const [moreOpen, setMoreOpen] = useState(false);
  /** The wiki panel's "show the index" request from Open Index; 0 when it was opened another way. */
  const [indexRequest, setIndexRequest] = useState(0);
  const indexSeq = useRef(0);
  /** Where a page action still has to move focus, once that part of the page is there. */
  const [landing, setLanding] = useState<"wiki" | "impact-map" | "open-work" | null>(null);
  const mapRun = useMapRun(mapRuns, projectId);
  const prep = usePreparation(setup, projectId);

  const check = useCallback(
    async (announce: boolean) => {
      const read = ++reads.current;
      setTools((previous) => ({ ...previous, checking: true, error: null }));
      try {
        const value = await transport.projectToolsStatus({ project_id: projectId, input: {} });
        if (read !== reads.current) return;
        if (value.project_id !== projectId) {
          // An answer about another project is never shown under this one.
          setTools({
            value: null,
            checking: false,
            error: {
              code: "UI_PROJECT_CHANGED",
              message: "The answer was for another project, so it is not shown.",
              hint: "Choose Check Again.",
            },
          });
          return;
        }
        setTools({ value, checking: false, error: null });
        if (announce) {
          setAnnouncement({ kind: "checked", tools: value.tools });
          // Check Again is now the newest thing known about the map: the cards say what this read found, and a
          // finished run's result no longer stands in for it. A run still in progress keeps its progress line.
          const run = mapRuns.snapshot().get(projectId);
          if (run && run.action === null && (run.result || run.message)) {
            mapRuns.patch(projectId, { result: null, message: null });
          }
        }
      } catch (raw) {
        if (read !== reads.current) return;
        setTools({ value: null, checking: false, error: toErrorDto(raw) });
        setAnnouncement(null);
      }
    },
    [transport, projectId, mapRuns],
  );

  useEffect(() => {
    void check(false);
    return () => {
      // An answer that arrives after the project changed or the page closed is dropped.
      reads.current += 1;
    };
  }, [check, revision]);

  const settings = useToolSettings(transport, projectId, (tool, text) => {
    setSaved({ projectId, tool, text });
    setAnnouncement({ kind: "text", text });
    void check(false);
  });
  const editor = settings.editor;
  const editing = editor?.tool ?? null;
  useEffect(() => {
    if (editing) {
      returnFocus.current = { projectId, tool: editing };
      setSaved(null);
    } else if (returnFocus.current) {
      // The editor closed: focus goes back to the button that opened it, unless the project changed meanwhile.
      if (returnFocus.current.projectId === projectId) {
        document.getElementById(`project-tool-edit-${returnFocus.current.tool}`)?.focus();
      }
      returnFocus.current = null;
    }
  }, [editing, projectId]);

  useEffect(() => {
    if (wikiOpen) {
      wikiReturn.current = projectId;
      setSaved(null);
      return;
    }
    // A panel left open under another project does not come back with that project.
    if (wikiFor !== null) setWikiFor(null);
    if (wikiReturn.current !== null) {
      // The panel closed: focus goes back to the button that opened it, unless the project changed meanwhile.
      if (wikiReturn.current === projectId) {
        (document.getElementById(wikiOpener.current) ?? document.getElementById(WIKI_OPEN_ID))?.focus();
      }
      wikiReturn.current = null;
    }
  }, [wikiOpen, wikiFor, projectId]);

  // Files the preparation wrote change what the cards say: they are read once more after a setup that wrote.
  const wikiWrote = prep?.wiki.status === "done" && prep.wiki.note === "created" ? prep.run : null;
  const seenWrite = useRef(wikiWrote);
  useEffect(() => {
    if (seenWrite.current === wikiWrote) return;
    seenWrite.current = wikiWrote;
    if (wikiWrote !== null) void check(false);
  }, [wikiWrote, check]);

  const wiki = {
    open: wikiOpen,
    show: () => {
      wikiOpener.current = WIKI_OPEN_ID;
      setIndexRequest(0);
      setWikiFor(projectId);
    },
    panel: wikiOpen ? (
      <ProjectWikiPanel
        ref={wikiPanel}
        transport={transport}
        projectId={projectId}
        onChanged={() => void check(false)}
        onApplied={(result) => setup.resume(projectId, result)}
        indexRequest={indexRequest}
        onClose={() => {
          setIndexRequest(0);
          setWikiFor(null);
        }}
      />
    ) : null,
  };
  /** The preparation's way into the wiki panel: the cards open with it, and focus returns to the step. */
  const openWikiFromPrep = () => {
    if (settings.editor) {
      setMoreOpen(true);
      showOpenWork();
      return;
    }
    wikiOpener.current = PREP_WIKI_ACTION_ID;
    setIndexRequest(0);
    setMoreOpen(true);
    setWikiFor(projectId);
  };

  /** Brings the open editor or wiki panel into view and moves keyboard focus into it. */
  const showOpenWork = () => {
    const holder = editor ? cardSection(editor.tool) : wikiOpen ? "wiki" : null;
    if (split && holder && holder !== section) {
      // The open work is on another page of the project area: that page is shown, then focus moves into the work.
      onShowSection?.(holder);
      window.setTimeout(focusOpenWork, 0);
      return;
    }
    focusOpenWork();
  };
  const focusOpenWork = () => {
    const panel = root.current?.querySelector<HTMLElement>(".tool-card[data-editing] .tool-settings");
    if (!panel) return;
    panel.scrollIntoView?.({ block: "start" });
    panel.focus({ preventScroll: true });
  };

  /**
   * The Wiki and Impact Map pages' own short actions. They only open and focus; nothing is written or built, and open
   * settings keep their unsaved edit: the person is taken to them instead.
   */
  const openIndex = () => {
    setMoreOpen(true);
    if (settings.editor) {
      setLanding("open-work");
      return;
    }
    wikiOpener.current = WIKI_INDEX_ID;
    setIndexRequest(++indexSeq.current);
    setWikiFor(projectId);
    setLanding("wiki");
  };
  const searchNotes = () => {
    setMoreOpen(true);
    if (settings.editor || wikiOpen) {
      // An open panel is the search: the person is taken to it.
      setLanding("open-work");
      return;
    }
    wiki.show();
  };
  const showConnections = () => {
    setMoreOpen(true);
    // A wiki panel that is only waiting to appear would take the focus later, so that request is dropped.
    if (!tools.value) setWikiFor(null);
    setLanding("impact-map");
  };
  const buildMap = () => {
    startMapRun(transport, mapRuns, projectId, projectName, "refresh");
  };

  useEffect(() => {
    if (!landing || !(moreOpen || split)) return;
    if (landing === "open-work") {
      showOpenWork();
      setLanding(null);
      return;
    }
    if (!tools.value && !tools.error) return;
    setLanding(null);
    const find = (selector: string) => root.current?.querySelector<HTMLElement>(selector);
    // The wiki panel takes the focus itself; only a failed check leaves the page action to show why.
    const target = !tools.value
      ? find(".error-box")
      : landing === "impact-map"
        ? find(".impact-explorer") ?? find('.tool-card[data-tool="impact-map"]')
        : null;
    if (!target) return;
    if (!target.hasAttribute("tabindex")) target.tabIndex = -1;
    target.scrollIntoView?.({ block: "start" });
    target.focus({ preventScroll: true });
  }, [landing, moreOpen, split, tools]);

  const toolName = (id: ProjectToolId) => loose(tools.value?.tools.find((tool) => tool.id === id)?.name ?? id);
  const announced = !announcement
    ? ""
    : announcement.kind === "text"
      ? announcement.text
      : `${t("Checked again.")} ${announcement.tools.map((tool) => `${loose(tool.name)}: ${loose(tool.status)}`).join(" ")}`;
  const mapBuilt = mapBuiltText(mapRun.map, locale, t);
  // The import needs the wiki in place. This session's preparation result decides when there is one, so a pending or
  // attention step never offers it; without one, a folder the card found counts only once the wiki overview confirms it.
  const wikiCardFound = tools.value?.tools.some((tool) => tool.id === "wiki" && tool.state === "found") === true;
  const wikiConfirmed = useWikiConfirmed(transport, projectId, prep === undefined && wikiCardFound);
  const wikiReady = prep ? prep.wiki.status === "done" : wikiConfirmed;
  const mapChecked = mapRun.result && mapBuilt
    ? `${t(mapRun.result.changed ? "The Impact Map was built for this checkout." : "The Impact Map was already current. Nothing was rebuilt.")} ${mapBuilt}`
    : mapRun.result
    ? t(mapRun.result.changed
        ? "The Impact Map was built for this checkout at {time}."
        : "The Impact Map was checked at {time}. It was already current for this checkout.", {
        time: new Intl.DateTimeFormat(locale, { hour: "numeric", minute: "2-digit" }).format(mapRun.result.at),
      })
    : null;

  return (
    <>
    {/* Split pages leave the preparation to its result page and the Wiki and Impact Map pages to their own work. */}
    {split ? null : (
      <div className="tools-part" data-part="preparation">
      <ProjectPreparation
        setup={setup}
        runs={mapRuns}
        transport={transport}
        projectId={projectId}
        wikiOpen={wikiOpen}
        onPrepare={onPrepare}
        onOpenWiki={openWikiFromPrep}
      />
      </div>
    )}
    {split ? null : (
      <ProjectWikiImport key={projectId} transport={transport} projectId={projectId} ready={wikiReady} onWritten={() => void check(false)} onKeep={onKeepRun} />
    )}
    <section className="project-tools" ref={root} aria-labelledby="project-tools-title" data-tools-section={section}>
      <MoreTools split={split} open={moreOpen} onToggle={setMoreOpen} summary={t("More tools: wiki panel, settings, local index, Graphify and Jev")}>
      <div className="project-tools-head" hidden={!shows("tools")}>
        {/* Split, the shell's title names the page and the crumb the project: this heading names the part for assistive technology. */}
        <h2 id="project-tools-title" className={split ? "visually-hidden" : undefined}>
          {split ? rich(t("Settings for {name}"), { name: <span translate="no">{projectName}</span> }) : t("This project's tools")}
        </h2>
        {/* aria-disabled keeps keyboard focus on the button while a check runs. */}
        <button
          type="button"
          aria-disabled={tools.checking}
          onClick={() => {
            if (tools.checking) return;
            void check(true);
            // A grant changed elsewhere, such as with the OAH command line, shows once checked again.
            setRecheck((count) => count + 1);
          }}
        >
          {t("Check Again")}
        </button>
      </div>
      {split ? null : (
        <p className="muted">
          {t("What this project has for its wiki, Impact Map and Jev. Checking only reads the project: it changes nothing and starts nothing. Settings changes, upgrades and copies are written only after you review the exact changes.")}
        </p>
      )}
      <p className="visually-hidden" role="status">
        {announced}
      </p>
      {editor ? (
        <OpenWork
          text={t("{name} settings are open. The other cards wait until they are closed.", { name: toolName(editor.tool) })}
          showLabel={t("Go to the Open Settings")}
          closeLabel={editor.review || editor.form ? t("Cancel the Edit") : t("Close the Settings")}
          closeDisabled={editor.busy === "save"}
          onShow={showOpenWork}
          onClose={settings.cancel}
        />
      ) : wikiOpen ? (
        <OpenWork
          text={t("The wiki panel is open. The settings wait until it is closed.")}
          showLabel={t("Go to the Wiki Panel")}
          closeLabel={t("Close the Wiki Panel")}
          closeDisabled={false}
          onShow={showOpenWork}
          onClose={() => {
            // The panel refuses while it writes files; then the person is taken to it instead.
            if (!wikiPanel.current?.close()) showOpenWork();
          }}
        />
      ) : null}
      {tools.error ? (
        <div className="error-box" role="alert">
          <strong>{t("The project tools could not be checked.")}</strong>
          <p>
            <span translate="no">{tools.error.code}</span>: {loose(tools.error.message)}
            {tools.error.hint ? <span> {loose(tools.error.hint)}</span> : null}
          </p>
        </div>
      ) : null}
      {split && tools.value && (section === "wiki" || section === "impact") ? (
        <ToolSummary
          tool={tools.value.tools.find((tool) => tool.id === (section === "wiki" ? "wiki" : "impact-map")) ?? null}
          run={mapRun}
          prep={prep}
          onSearch={searchNotes}
          onIndex={openIndex}
          onConnections={showConnections}
          onBuild={buildMap}
        />
      ) : null}
      {tools.value ? (
        <div className="tool-cards" aria-busy={tools.checking}>
          {tools.value.tools.map((tool) => (
            <CardSlot key={tool.id} split={split} hidden={!shows(cardSection(tool.id))}>
            {split && tool.id === "jev" ? (
              <JevSettingsCard
                tool={tool}
                settings={settings}
                saved={saved?.projectId === projectId && saved.tool === tool.id ? saved.text : null}
                wikiOpen={wiki.open}
                active={toolsSeen}
                refresh={recheck}
                transport={transport}
                projectId={projectId}
                onOpenSettings={onOpenSettings}
              />
            ) : (
            <ToolCard
              key={tool.id}
              tool={tool}
              settings={settings}
              saved={saved?.projectId === projectId && saved.tool === tool.id ? saved.text : null}
              wiki={wiki}
              checked={tool.id === "impact-map" && tool.state === "map-found" ? mapChecked : null}
              page={split && tool.id !== "jev"}
              primary={tool.id === "impact-map" && ["ready", "map-found", "unknown"].includes(tool.state) ? (
                <ImpactMapActions
                  transport={transport}
                  projectId={projectId}
                  projectName={projectName}
                  runs={mapRuns}
                  hasMap={tool.state === "map-found"}
                  graphify={!split}
                  onSettled={() => void check(false)}
                />
              ) : undefined}
            >
              {tool.id === "impact-map" && split && ["ready", "map-found", "unknown"].includes(tool.state) ? (
                <GraphifyCheck transport={transport} projectId={projectId} projectName={projectName} runs={mapRuns} />
              ) : tool.id === "jev" ? (
                <JevControls transport={transport} projectId={projectId} onOpenSettings={onOpenSettings} />
              ) : tool.id === "wiki" && !wiki.open ? (
                <>
                  {tool.state === "found" && !split ? (
                    <p className="muted tool-hint" data-hint="text-search">
                      {t("Text search needs only the wiki folder. It reads the notes as they are now, committed or not.")}
                    </p>
                  ) : null}
                  <ProjectWikiIndex
                    key={projectId}
                    transport={transport}
                    projectId={projectId}
                    onUseWikiSearch={settings.editor ? undefined : wiki.show}
                  />
                </>
              ) : null}
            </ToolCard>
            )}
            </CardSlot>
          ))}
        </div>
      ) : tools.checking ? (
        <p className="muted">{t("Checking the project tools…")}</p>
      ) : null}
      {split ? (
        // The project's own permission for Gemini, apart from this device's connection; it needs no tool status.
        <div className="tools-part" data-part="gemini-access" hidden={!shows("tools")}>
          {toolsSeen ? (
            <BridgeWorkerAccess transport={transport} projectId={projectId} refresh={recheck} onOpenDevice={() => onOpenGeminiDevice?.()} />
          ) : null}
        </div>
      ) : null}
      {tools.value?.tools.some((tool) => tool.id === "impact-map" && ["ready", "map-found", "unknown"].includes(tool.state)) ? (
        <div className="tools-part" data-part="explorer" hidden={!shows("impact")}>
        <ImpactExplorer key={projectId} transport={transport} projectId={projectId} projectName={projectName} runs={mapRuns}
          needsBuild={tools.value.tools.some((tool) => tool.id === "impact-map" && tool.state === "ready")} />
        </div>
      ) : null}
      {split ? (
        // The existing-document integration belongs to the Wiki: it stays mounted, so a run goes on while another page shows.
        <div className="tools-part wiki-import-slot" data-part="wiki-import" hidden={!shows("wiki")}>
          <ProjectWikiImport key={projectId} transport={transport} projectId={projectId} ready={wikiReady} onWritten={() => void check(false)} onKeep={onKeepRun} />
        </div>
      ) : null}
      </MoreTools>
    </section>
    </>
  );
}

/** The single page of earlier versions folds the cards into More tools; split pages show their part directly. */
function MoreTools({ split, open, onToggle, summary, children }: {
  split: boolean; open: boolean; onToggle: (open: boolean) => void; summary: string; children: ReactNode;
}) {
  if (split) return <div className="project-tools-part">{children}</div>;
  return (
    <details className="project-tools-more" open={open} onToggle={(event) => onToggle(event.currentTarget.open)}>
      <summary>{summary}</summary>
      {children}
    </details>
  );
}

type Tone = "ok" | "warn" | "fail" | "idle" | "run";

/** A short state word with a shape of its own, so it never rests on colour alone. */
interface Chip {
  readonly label: MessageId;
  readonly tone: Tone;
}

const TONE_ICON: Record<Tone, IconName> = { ok: "check", warn: "alert", fail: "x", idle: "minus", run: "clock" };

const WIKI_CHIP: Partial<Record<string, Chip>> = {
  found: { label: "Ready to use", tone: "ok" },
  detected: { label: "Not chosen", tone: "warn" },
  ambiguous: { label: "Not chosen", tone: "warn" },
  none: { label: "Missing", tone: "warn" },
  "configured-missing": { label: "Missing", tone: "warn" },
};

/**
 * The map's state in a word. A stored map file is only "Not checked" until a run or the preparation's status check
 * proves it current; a check that did not find it current makes it "Out of date".
 */
function mapChip(state: string, run: MapRun, prep: Preparation | undefined): Chip {
  if (run.action) return { label: "Working…", tone: "run" };
  if (state === "ready") return { label: "Missing", tone: "warn" };
  if (state === "unknown") return { label: "Unknown", tone: "idle" };
  if (state !== "map-found") return { label: "Unavailable", tone: "idle" };
  // The newest finished answer decides, never an earlier Build kept as history: it is current only when it carried
  // the verified map's facts. Core leaves them out for a map that is not current, and an older core never sends them.
  if (run.observed && run.map) return { label: "Current", tone: "ok" };
  const note = prep?.map.note;
  // A status read that found the stored map not current says so, newer or older than the last answer.
  if (note === "stale" || note === "unconfirmed") return { label: "Out of date", tone: "warn" };
  // After an answer without facts nothing is claimed; before any answer, the preparation's own read stands.
  if (!run.observed && (note === "current" || note === "stored-current" || note === "built")) return { label: "Current", tone: "ok" };
  return { label: "Not checked", tone: "idle" };
}

/**
 * The first line of the Wiki and Impact Map pages: the state in a word, one sentence with its `!` help, and the
 * page's short actions. The actions only open, focus or, for a project without a map, build it.
 */
function ToolSummary({ tool, run, prep, onSearch, onIndex, onConnections, onBuild }: {
  tool: ProjectToolDto | null;
  run: MapRun;
  prep: Preparation | undefined;
  onSearch: () => void;
  onIndex: () => void;
  onConnections: () => void;
  onBuild: () => void;
}) {
  const t = useT();
  if (!tool) return null;
  const wiki = tool.id === "wiki";
  const chip = wiki ? (WIKI_CHIP[tool.state] ?? { label: "Needs attention", tone: "fail" }) : mapChip(tool.state, run, prep);
  const hasMap = tool.state === "map-found" || tool.state === "unknown";
  const text: MessageId = wiki
    ? tool.state === "found" ? "Find notes by their words, or open the index." : "Choose or create the wiki folder to search its notes."
    : hasMap ? "Pick a file or table to see what it touches and why."
    : tool.state === "ready" ? "Build the map once to see what each file touches."
    : "This checkout cannot have an Impact Map yet. The card below says why.";
  const sentence = t(text);
  const cut = sentence.lastIndexOf(" ") + 1;
  return (
    <section className="tool-summary" aria-label={t("Status")} data-summary={tool.id} data-state={tool.state}>
      <span className="status-chip" data-tone={chip.tone} data-chip={chip.label}>
        <Icon name={TONE_ICON[chip.tone]} size={14} />
        {t(chip.label)}
      </span>
      <p className="tool-summary-text">
        {sentence.slice(0, cut)}
        {/* The last word and the `!` wrap together, so the button never starts a line alone. */}
        <span className="nowrap">
          {sentence.slice(cut)}
          <HelpButton topic={wiki ? "wiki-search" : "impact-evidence"} />
        </span>
      </p>
      <div className="tool-summary-actions">
        {wiki ? (
          tool.state === "found" ? (
            <>
              <button type="button" className="tool-save" id={WIKI_OPEN_ID} onClick={onSearch}>
                {t("Search notes")}
              </button>
              <button type="button" id={WIKI_INDEX_ID} onClick={onIndex}>
                {t("Open index")}
              </button>
            </>
          ) : (
            <button type="button" className="tool-save" id={WIKI_OPEN_ID} onClick={onSearch}>
              {t("Preview wiki setup")}
            </button>
          )
        ) : hasMap ? (
          <button type="button" className="tool-save" id="project-map-connections" onClick={onConnections}>
            {t("Show connections")}
          </button>
        ) : tool.state === "ready" ? (
          <button type="button" className="tool-save" id="project-map-build" aria-disabled={run.action !== null}
            onClick={() => {
              if (run.action === null) onBuild();
            }}>
            {t("Build map")}
          </button>
        ) : null}
      </div>
    </section>
  );
}

/** On a split page each card sits in a slot that hides it while another page of the project area shows. */
function CardSlot({ split, hidden, children }: { split: boolean; hidden: boolean; children: ReactNode }) {
  if (!split) return <>{children}</>;
  return <div className="tool-card-slot" hidden={hidden}>{children}</div>;
}

/** The agents Explore can install a reviewed skill for (core `ProjectSkillEngine`); a new engine fails the type check. */
const SKILL_INSTALL_ENGINES: Record<ProjectSkillEngine, true> = { claude: true, codex: true };

function exploreInstalls(agent: AgentId): agent is ProjectSkillEngine {
  return Object.hasOwn(SKILL_INSTALL_ENGINES, agent);
}

/** Steps shared by both requests, written once. Grilling is required every time; its method travels with the request. */
const STEP_GRILLING: MessageId = "Run this design as a Grilling interview every time. Use the installed, reviewed `grilling` skill if you have it. If you do not, use the Grilling method in the next step as written: do not search for the skill or open an unreviewed copy. Never skip the interview or go ahead without it.";
const STEP_GRILLING_METHOD: MessageId = "Grilling method: map the decisions as a design tree, where each decision branches into the decisions that depend on it. Ask only about decisions whose prerequisites are already settled, and give your recommended answer with each question, worded so that \"yes\" accepts it. Look up facts yourself in the project files and local tools instead of asking me; the decisions are mine. Recompute the open decisions after each answer. The interview ends only when every branch has been visited and I confirm that we share the same understanding; do not act on it before then.";
const STEP_CLI: MessageId = "Check `oah design --help`. If the oah command has no design command (the Desktop copy does not), try `python -m oah design --help` in the Python source CLI environment and use that prefix for every oah command in this session. If neither works, tell me how to get the source CLI and wait.";
const STEP_CLI_GUIDANCE: MessageId = "Whenever an `oah design` command says which design records to read or when to save, follow it.";
const STEP_REFERENCES: MessageId = "Optional external references or other reviewed skills are separate from Grilling: suggest them when helpful, and let me choose whether to use them.";
const STEP_ONE_AT_A_TIME: MessageId = "Show me one question at a time, even when several decisions are open or the skill groups them into a round, and wait for my answer before the next.";
const STEP_APPROVAL: MessageId = "Record approval with `oah design accept` only when I ask for it.";

/** The request that starts a project's guided design: an opening line, then numbered steps. */
const START_REQUEST: readonly MessageId[] = [
  "Let's design this whole project before any feature work, one question at a time.",
  STEP_GRILLING,
  STEP_GRILLING_METHOD,
  STEP_CLI,
  STEP_CLI_GUIDANCE,
  STEP_ONE_AT_A_TIME,
  STEP_REFERENCES,
  "Cover scope and goals, roles and access rules (RBAC/ABAC), data and database, and language and stack.",
  "Save the decisions with oah: `oah design project add` and `oah design new` to start, then `oah design save` for each change. Never invent a project or design ID: ask me.",
  "After each saved revision, show me the revision and `oah design coverage <project> <design> --next`.",
  STEP_APPROVAL,
];

/** The request that resumes a saved design. It never names an ID: the agent lists the saved designs and asks. */
const RESUME_REQUEST: readonly MessageId[] = [
  "Let's continue this project's guided design, one question at a time.",
  STEP_GRILLING,
  STEP_GRILLING_METHOD,
  STEP_CLI,
  STEP_CLI_GUIDANCE,
  "Run `oah design status` to list the saved designs, and ask me which one to continue. Never guess an ID.",
  "Read it with `oah design show <project> <design>` and find the next stage with `oah design coverage <project> <design> --next`.",
  "Treat the decisions already saved in the design as settled: rebuild the design tree from them and ask only about what is still open.",
  STEP_ONE_AT_A_TIME,
  STEP_REFERENCES,
  "Save each change with `oah design save`, then show me the new revision and its coverage.",
  STEP_APPROVAL,
];

function requestText(lines: readonly MessageId[], t: Translate): string {
  const [opening, ...steps] = lines;
  return [t(opening!), ...steps.map((step, index) => `${index + 1}. ${t(step)}`)].join("\n");
}

/**
 * Level 1: the whole project is designed first, one question at a time, by an agent the person picks for this one
 * handoff. OAH starts nothing here and saves no choice: it offers the two requests to paste into that agent, says
 * what the agent needs, and opens Explore to review external skills. The agent runs the dialogue; the local `oah`
 * command records each revision.
 */
function ProjectDesign({ agents, onOpenExplore }: { agents: readonly AgentStatusDto[]; onOpenExplore: () => void }) {
  const t = useT();
  const headingId = useId();
  const [choice, setChoice] = useState<AgentId | "any">("any");
  const [status, setStatus] = useState<Status>(null);
  const [showText, setShowText] = useState(false);
  const agent = choice === "any" ? undefined : agents.find((candidate) => candidate.id === choice);
  const start = requestText(START_REQUEST, t);
  const resume = requestText(RESUME_REQUEST, t);
  const where = !agent
    ? t("Open the project folder in the agent you use, then paste the request into its chat.")
    : agent.kind === "ide"
      ? t("Open the project folder in {name}, then paste the request into its agent chat.", { name: agent.name })
      : t("Start {name} in a terminal opened at the project folder, then paste the request.", { name: agent.name });
  const skills = !agent
    ? t("Find Skills & Plugins installs reviewed skills for Claude Code and Codex. For another agent, add the reviewed skill through its own install path, or point the agent at the reviewed skill in the project.")
    : exploreInstalls(agent.id)
      ? t("Find Skills & Plugins reviews a skill folder from GitHub and can install it for {name}.", { name: agent.name })
      : t("Find Skills & Plugins installs reviewed skills for Claude Code and Codex only. For {name}, add the reviewed skill through its own install path, or point it at the reviewed skill in the project.", { name: agent.name });

  const copy = async (which: "start" | "resume") => {
    try {
      if (!navigator.clipboard?.writeText) throw new Error("no clipboard");
      await navigator.clipboard.writeText(which === "start" ? start : resume);
      setStatus({ level: "info", text: t(which === "start" ? "Start request copied." : "Resume request copied.") + " " + where });
    } catch {
      setStatus({ level: "error", text: t("Copying is not available here. The requests are shown below: select one and copy it.") });
      setShowText(true);
    }
  };

  return (
    <section className="workflow-level project-design" data-level="project-design" aria-labelledby={headingId}>
      <h2 id={headingId}>{t("1. Project guided design")}</h2>
      <p className="muted">
        {rich(t("Set the project's scope, access rules ({access}), data, database, languages and stack one question at a time. The agent always runs it as a {skill} interview and records each decision. Other external references are optional."), {
          access: <span translate="no">RBAC/ABAC</span>,
          skill: <code translate="no">grilling</code>,
        })}
      </p>
      <div className="design-handoff">
        <label>
          <span>{t("Agent for this design session")}</span>
          <select data-design-agent value={choice} onChange={(event) => {
            setChoice(event.target.value as AgentId | "any");
            setStatus(null);
          }}>
            <option value="any">{t("Any agent (general request)")}</option>
            {agents.map((option) => (
              <option key={option.id} value={option.id}>
                {(option.installed ? option.name : t("{name} (not installed)", { name: option.name }))
                  + " · " + t(option.kind === "ide" ? "App (IDE)" : "Command-line tool")}
              </option>
            ))}
          </select>
        </label>
        <p data-design-where>{where}</p>
        {agent && !agent.installed ? (
          <p className="status-error" data-design-missing>
            {t("{name} was not found on this machine. Install it first, or choose another agent.", { name: agent.name })}
          </p>
        ) : null}
      </div>
      <div className="design-actions">
        <button type="button" data-design-copy="start" onClick={() => void copy("start")}>
          {t("Copy start request")}
        </button>
        <button type="button" data-design-copy="resume" onClick={() => void copy("resume")}>
          {t("Copy resume request")}
        </button>
        <button type="button" data-design-explore onClick={onOpenExplore}>
          {t("Review external skills")}
        </button>
      </div>
      {status ? (
        <p className={status.level === "error" ? "workflow-status status-error" : "workflow-status"} role="status" data-design-status>
          {status.text}
        </p>
      ) : null}
      <details className="design-setup">
        <summary>{t("CLI setup and requirements")}</summary>
      <div className="design-needs">
        <p>{t("The agent needs:")}</p>
        <ul>
          <li>
            {rich(t("The design command from the Python source CLI. {check} should answer. The Desktop copy of {command} does not include it, so the agent may use {fallback} in the source environment."), {
              command: <code translate="no">oah</code>,
              check: <code translate="no">oah design --help</code>,
              fallback: <code translate="no">python -m oah design --help</code>,
            })}
          </li>
        </ul>
        <p>
          {rich(t("The design always uses the {skill} interview. An installed, reviewed copy is used first; without one, the request itself carries the method, so the agent needs no search or download."), {
            skill: <code translate="no">grilling</code>,
          })}
        </p>
        <p data-design-extras>
          {rich(t("External skills and references beyond {skill} are optional. Review them first with Review external skills."), {
            skill: <code translate="no">grilling</code>,
          })}
        </p>
        <p>{t("The agent runs the dialogue. OAH's local design commands record each revision, whichever agent you use: the decisions, permissions, data and tech, and the approval.")}</p>
      </div>
        <p className="muted" data-design-skills>{skills}</p>
      </details>
      <details className="design-requests" open={showText} onToggle={(event) => setShowText(event.currentTarget.open)}>
        <summary>{t("Show the request text")}</summary>
        <h3>{t("Start request")}</h3>
        <pre translate="no" data-design-request="start">{start}</pre>
        <h3>{t("Resume request")}</h3>
        <pre translate="no" data-design-request="resume">{resume}</pre>
      </details>
    </section>
  );
}

/**
 * The Team Workflow page of one project, in two levels: (1) the whole project's guided design, handed to an agent the
 * person picks; (2) the feature workflow, where each stage has an agent and the rules files agree.
 */
export function TeamWorkflow({ transport, projectId, agents, onOpenExplore, onConfigUpgraded }: {
  transport: Transport;
  projectId: string;
  /** The whole roster the app knows, command-line tools and apps alike; empty before any check. */
  agents: readonly AgentStatusDto[];
  onOpenExplore: () => void;
  onConfigUpgraded: ConfigUpgraded;
}) {
  const t = useT();
  return (
    <div className="team-workflow">
      <ProjectDesign agents={agents} onOpenExplore={onOpenExplore} />
      <section className="workflow-level feature-workflow" data-level="feature-workflow" aria-labelledby="feature-workflow-title">
        <h2 id="feature-workflow-title">{t("2. Feature workflow")}</h2>
        <p className="muted">
          {t("For each feature, in order: feature design and work packet, implementation, review, then fixes. Each stage below has its own agent.")}
        </p>
        <Assignments transport={transport} projectId={projectId} onConfigUpgraded={onConfigUpgraded} />
      </section>
    </div>
  );
}
