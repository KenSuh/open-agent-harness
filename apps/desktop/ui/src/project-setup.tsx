// 한국어: 프로젝트 준비 화면 — 위키, 그다음 영향 지도의 두 단계를 차례대로 글 상태와 필요한 행동 하나로 보이고, 다른 화면에서는 제목 표시줄의 짧은 상태 단추로 이 화면에 온다.
import { useRef, useSyncExternalStore, type ReactNode } from "react";
import { FeatureArt } from "./brand";
import { Icon } from "./icons";
import { Seal, type SealTone } from "./page-head";
import { CoreText, useI18n, useT, type MessageId, type Translate } from "./i18n";
import { cancelMapRun, mapBuiltText, useMapRun, type MapRuns } from "./project-impact-map";
import { overallOf, type MapNote, type Overall, type Preparation, type ProjectSetup, type StepStatus, type WikiNote } from "./projectSetup";
import type { Transport } from "./transport/types";

const STATUS: Record<StepStatus, MessageId> = {
  waiting: "Waiting",
  running: "In progress",
  done: "Complete",
  attention: "Needs attention",
  unavailable: "Not available",
};

/** The design's seal colour for each step status. */
const TONE: Record<StepStatus, SealTone> = { waiting: "idle", running: "run", done: "ok", attention: "warn", unavailable: "idle" };

/** A sign beside each status, so the status is never told by colour alone. */
const SIGN: Record<StepStatus, string> = { waiting: "○", running: "…", done: "✓", attention: "!", unavailable: "–" };

const OVERALL: Record<Overall, MessageId> = {
  none: "Not prepared yet",
  checking: "Checking preparation…",
  running: "Preparing…",
  attention: "Needs attention",
  ready: "Prepared",
  "ready-no-map": "Wiki ready",
  stopped: "Stopped",
};

const OVERALL_SIGN: Record<Overall, string> = { none: "○", checking: "…", running: "…", attention: "!", ready: "✓", "ready-no-map": "✓", stopped: "○" };

export function preparationLabel(prep: Preparation | undefined, t: Translate): string {
  return t(OVERALL[overallOf(prep)]);
}

const WIKI_NOTE: Record<Exclude<WikiNote, "created">, MessageId> = {
  queued: "Waiting for this project's earlier step to finish…",
  reading: "Checking the wiki folder…",
  planning: "Working out which standard files are missing…",
  writing: "Adding the missing standard files. Nothing that is there is replaced.",
  ready: "The wiki has every standard file. Nothing was written.",
  nothing: "Every file is in place. Nothing was written.",
  choose: "More than one folder looks like the wiki. Choose one in the wiki panel.",
  "configured-missing": "The settings name a wiki folder that is not in the project. Choose a folder or change the setting in the wiki panel.",
  unavailable: "The wiki folder cannot be used. The wiki panel says why.",
  truncated: "The project has too many folders to be sure there is no wiki. Choose the folder in the wiki panel.",
  "settings-error": "The project's settings could not be read, so nothing was written.",
  upgrade: "Setup would also upgrade the settings file. Review and approve it in the wiki panel.",
  blocked: "Something in the project blocks the setup. Review the plan in the wiki panel.",
  "backup-conflict": "A file is in the way of the settings backup. Review the plan in the wiki panel.",
  partial: "Setup did not finish. Files already written stay. Review what is left in the wiki panel.",
  stale: "The project changed during setup. Nothing more was written.",
  cancelled: "Setup stopped before it finished.",
  "read-error": "The wiki folder could not be checked. Nothing was written.",
  "plan-error": "The setup could not be worked out. Nothing was written.",
  "apply-error": "The setup did not complete.",
  mismatch: "The answer was for another project or plan, so it was not used.",
  interrupted: "Stopped when another project was opened.",
  "not-prepared": "This project has not been prepared yet. Nothing was written.",
  incomplete: "Some standard wiki files are missing. Nothing was written. Prepare This Project adds them.",
};

const MAP_NOTE: Record<Exclude<MapNote, "refused" | "no-commit">, MessageId> = {
  "after-wiki": "Starts after the wiki step.",
  queued: "Waiting for the Impact Map run already in progress…",
  running: "Building or checking the map on this computer…",
  built: "The Impact Map was built for this checkout.",
  current: "The Impact Map was already current. Nothing was rebuilt.",
  "no-git": "This folder is not a Git repository, so it has no Impact Map. The wiki works without one.",
  failed: "The Impact Map run failed.",
  cancelled: "The Impact Map run stopped before it finished.",
  mismatch: "The runner answered for a different project or action.",
  interrupted: "Stopped when another project was opened.",
  checking: "Checking the stored Impact Map on this computer…",
  "stored-current": "The stored Impact Map is current for this checkout. Nothing was rebuilt.",
  stale: "An Impact Map is stored, but it is not current for this checkout. Nothing was rebuilt.",
  missing: "No Impact Map has been built for this checkout yet. Nothing was built.",
  unconfirmed: "OAH could not confirm that the stored Impact Map is current. Nothing was rebuilt.",
};

/** Wiki problems the manual wiki panel resolves: a choice, a missing folder, a block or an upgrade to review. */
const PANEL_NOTES = new Set<WikiNote>(["choose", "configured-missing", "unavailable", "truncated", "upgrade", "blocked", "backup-conflict", "partial"]);

export function usePreparation(setup: ProjectSetup, projectId: string | null): Preparation | undefined {
  const all = useSyncExternalStore(setup.subscribe, setup.snapshot);
  return projectId === null ? undefined : all.get(projectId);
}

function wikiText(prep: Preparation, t: Translate): string {
  const { wiki } = prep;
  if (wiki.note !== "created") return t(WIKI_NOTE[wiki.note]);
  const count = wiki.created ?? 0;
  return count === 1
    ? t("Added 1 missing standard file. Existing notes were not changed.")
    : t("Added {count} missing standard files. Existing notes were not changed.", { count });
}

function mapText(prep: Preparation, t: Translate, progress: MessageId | null): string {
  const { map, wiki } = prep;
  if (map.status === "waiting" && map.note === "after-wiki" && wiki.status === "attention") {
    return t("Waits until the wiki step is resolved.");
  }
  if (map.status === "running" && map.note === "running" && progress) return t(progress);
  if (map.note === "refused" || map.note === "no-commit") return t(map.message ?? "OAH could not complete the Impact Map operation.");
  return t(MAP_NOTE[map.note]);
}

/**
 * The selected project's overall preparation, in the title bar of every page: a short status that opens the
 * preparation result. It starts nothing.
 */
export function PreparationStatus({ setup, projectId, onOpen }: { setup: ProjectSetup; projectId: string; onOpen: () => void }) {
  const t = useT();
  const overall = overallOf(usePreparation(setup, projectId));
  return (
    <button
      type="button"
      className="prep-status"
      data-prep={overall}
      onClick={onOpen}
      title={t("Open Preparation")}
      aria-label={t("Preparation: {state}", { state: t(OVERALL[overall]) })}
    >
      <span className="prep-sign" aria-hidden="true">{OVERALL_SIGN[overall]}</span>
      {t(OVERALL[overall])}
    </button>
  );
}

export const PREP_WIKI_ACTION_ID = "project-prep-wiki-action";

/**
 * Project preparation, in order: the wiki, then the Impact Map. Each step has a text status and at most one action.
 * Only the folder picker starts a preparation by itself; here a person can prepare a project that was not picked
 * this session, try a step again, or open the wiki panel to resolve what needs a decision.
 */
export function ProjectPreparation({
  setup,
  runs,
  transport,
  projectId,
  wikiOpen,
  onPrepare,
  onOpenWiki,
  look = "steps",
  onOpenMap,
  children,
}: {
  /** `ledger` is the design's row list for the setup result; rows a caller adds go after the wiki and the map. */
  look?: "steps" | "ledger";
  onOpenMap?: () => void;
  children?: ReactNode;
  setup: ProjectSetup;
  runs: MapRuns;
  transport: Transport;
  projectId: string;
  wikiOpen: boolean;
  onPrepare: () => void;
  onOpenWiki: () => void;
}) {
  const { locale, t } = useI18n();
  const prep = usePreparation(setup, projectId);
  const mapRun = useMapRun(runs, projectId);
  const root = useRef<HTMLElement>(null);
  const overall = overallOf(prep);
  /** An action whose button goes away keeps keyboard focus in this section. */
  const act = (action: () => void) => () => {
    action();
    root.current?.focus();
  };
  const wikiStatus: StepStatus = prep?.wiki.status ?? "waiting";
  const mapStatus: StepStatus = prep?.map.status ?? "waiting";
  const wikiDetail = prep ? wikiText(prep, t) : t("Runs when you open a project with the folder picker, or when you choose Prepare This Project.");
  const mapDetail = prep ? mapText(prep, t, mapRun.action === "refresh" ? mapRun.message : null) : t("Starts after the wiki step.");
  const wikiError = prep?.wiki.error ?? null;
  const mapError = prep && prep.map.note !== "refused" ? prep.map.error : null;
  // The stored map's own build time, as core verified it; hidden while a Build or Refresh may replace it.
  const mapBuilt = mapRun.action === "refresh" ? null : mapBuiltText(mapRun.map, locale, t);

  let wikiAction: { label: MessageId; run: () => void; quiet?: boolean } | null = null;
  if (prep && prep.wiki.status === "attention") {
    wikiAction = PANEL_NOTES.has(prep.wiki.note)
      ? { label: "Open the Wiki Panel", run: onOpenWiki }
      : { label: prep.wiki.note === "incomplete" ? "Prepare This Project" : "Try Again", run: act(onPrepare) };
  } else if (prep?.wiki.status === "done" && !wikiOpen) {
    wikiAction = { label: "Search the Wiki", run: onOpenWiki, quiet: true };
  }

  let mapAction: { label: MessageId; run: () => void; disabled?: boolean } | null = null;
  if (prep && !prep.active && prep.wiki.status === "done") {
    if (prep.map.status === "attention" || (prep.map.status === "unavailable" && prep.map.note === "no-commit")) {
      // A map that is stored but not current, or not built yet, is brought up to date only on this explicit action.
      const label: MessageId = prep.map.note === "stale" || prep.map.note === "unconfirmed"
        ? "Refresh Impact Map"
        : prep.map.note === "missing" ? "Build Impact Map" : "Try Again";
      mapAction = { label, run: act(() => setup.retryMap(projectId)) };
    }
  } else if (prep?.map.status === "running" && mapRun.action === "refresh") {
    mapAction = {
      label: "Cancel",
      run: () => void cancelMapRun(transport, runs, projectId),
      disabled: mapRun.taskId === null || mapRun.cancelling,
    };
  }

  const canPrepare = overall === "none" || overall === "stopped";
  const announced = `${t("Wiki")}: ${t(STATUS[wikiStatus])}. ${t("Impact Map")}: ${t(STATUS[mapStatus])}.`;

  if (look === "ledger") {
    return (
      <section className="project-prep prep-ledger" ref={root} tabIndex={-1} aria-label={t("Project preparation")} data-prep={overall}>
        <ul className="ledger">
          <li data-step="wiki" data-status={wikiStatus}>
            <FeatureArt feature="wiki" size={30} />
            <div className="what">
              <strong>{t("Wiki")}</strong>
              <p>{wikiDetail}</p>
              {wikiError ? (
                <p className="prep-step-error">
                  <span translate="no">{wikiError.code}</span>: <CoreText text={wikiError.message} />
                </p>
              ) : null}
            </div>
            <div className="side">
              <Seal tone={TONE[wikiStatus]}>{t(STATUS[wikiStatus])}</Seal>
              {wikiAction ? (
                <button type="button" id={PREP_WIKI_ACTION_ID} className={wikiAction.quiet ? "more" : "btn"} onClick={wikiAction.run}>
                  {t(wikiAction.label)}
                  {wikiAction.quiet ? <Icon name="right" size={14} /> : null}
                </button>
              ) : null}
            </div>
          </li>
          <li data-step="impact-map" data-status={mapStatus}>
            <FeatureArt feature="impact" size={30} />
            <div className="what">
              <strong>{t("Impact Map")}</strong>
              <p>{mapDetail}</p>
              {mapBuilt ? <span className="path" data-map-built>{mapBuilt}</span> : null}
              {mapError ? (
                <p className="prep-step-error">
                  <span translate="no">{mapError.code}</span>: <CoreText text={mapError.message} />
                </p>
              ) : null}
            </div>
            <div className="side">
              <Seal tone={TONE[mapStatus]}>{t(STATUS[mapStatus])}</Seal>
              {mapAction ? (
                <button type="button" className="btn" data-prep-map-action aria-disabled={mapAction.disabled ? true : undefined}
                  onClick={mapAction.disabled ? undefined : mapAction.run}>
                  {t(mapAction.label)}
                </button>
              ) : onOpenMap && mapStatus === "done" ? (
                <button type="button" className="more" data-prep-map-open onClick={onOpenMap}>
                  {t("Open Impact Map")}
                  <Icon name="right" size={14} />
                </button>
              ) : null}
            </div>
          </li>
          {children}
        </ul>
        {canPrepare ? (
          <div className="actions">
            <button type="button" className="btn btn-primary" data-prep-start onClick={act(onPrepare)}>
              {t("Prepare This Project")}
            </button>
          </div>
        ) : null}
        <p className="visually-hidden" role="status">
          {prep ? announced : ""}
        </p>
      </section>
    );
  }

  return (
    <section className="project-prep" ref={root} tabIndex={-1} aria-labelledby="project-prep-title" data-prep={overall}>
      <div className="project-prep-head">
        <h2 id="project-prep-title">{t("Project preparation")}</h2>
        <span className="chip" data-prep-overall={overall}>
          <span aria-hidden="true">{OVERALL_SIGN[overall]} </span>
          {t(OVERALL[overall])}
        </span>
        {canPrepare ? (
          <button type="button" className="tool-save" data-prep-start onClick={act(onPrepare)}>
            {t("Prepare This Project")}
          </button>
        ) : null}
      </div>
      <ol className="prep-steps">
        <li className="prep-step" data-step="wiki" data-status={wikiStatus}>
          <span className="prep-sign" aria-hidden="true">{SIGN[wikiStatus]}</span>
          <div className="prep-step-body">
            <p className="prep-step-title">
              <strong>{t("Wiki")}</strong> <span className="prep-step-status">{t(STATUS[wikiStatus])}</span>
            </p>
            <p className="prep-step-detail">{wikiDetail}</p>
            {wikiError ? (
              <p className="prep-step-error">
                <span translate="no">{wikiError.code}</span>: <CoreText text={wikiError.message} />
              </p>
            ) : null}
          </div>
          {wikiAction ? (
            <button
              type="button"
              id={PREP_WIKI_ACTION_ID}
              className={wikiAction.quiet ? undefined : "tool-save"}
              onClick={wikiAction.run}
            >
              {t(wikiAction.label)}
            </button>
          ) : null}
        </li>
        <li className="prep-step" data-step="impact-map" data-status={mapStatus}>
          <span className="prep-sign" aria-hidden="true">{SIGN[mapStatus]}</span>
          <div className="prep-step-body">
            <p className="prep-step-title">
              <strong>{t("Impact Map")}</strong> <span className="prep-step-status">{t(STATUS[mapStatus])}</span>
            </p>
            <p className="prep-step-detail">{mapDetail}</p>
            {mapBuilt ? <p className="prep-step-meta muted" data-map-built>{mapBuilt}</p> : null}
            {mapError ? (
              <p className="prep-step-error">
                <span translate="no">{mapError.code}</span>: <CoreText text={mapError.message} />
              </p>
            ) : null}
          </div>
          {mapAction ? (
            <button
              type="button"
              className={mapAction.label === "Cancel" ? undefined : "tool-save"}
              aria-disabled={mapAction.disabled ? true : undefined}
              onClick={mapAction.disabled ? undefined : mapAction.run}
            >
              {t(mapAction.label)}
            </button>
          ) : null}
        </li>
      </ol>
      <p className="visually-hidden" role="status">
        {prep ? announced : ""}
      </p>
    </section>
  );
}
