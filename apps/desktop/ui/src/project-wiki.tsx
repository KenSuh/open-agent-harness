// 한국어: 프로젝트 위키 패널 — 위키 카드에서 열 때만 개요를 읽고, 설정·복사는 미리보기 계획 하나를 확인한 뒤에만 적용하며, 본문 검색 결과를 파일·줄로 보인다. 프로젝트가 바뀌거나 단계가 지난 뒤 온 응답은 버린다.
import { useEffect, useImperativeHandle, useRef, useState, type FormEvent, type Ref } from "react";
import type {
  ErrorDto,
  Progress,
  ProjectWikiDto,
  TaskEvent,
  TaskId,
  ToolsBackupDto,
  WikiActionReq,
  WikiApplyDto,
  WikiApplyReq,
  WikiCandidateDto,
  WikiCopyBlock,
  WikiFileAction,
  WikiItemStatus,
  WikiPlanDto,
  WikiSearchDto,
  WikiSkipReason,
} from "./contract";
import { CoreText, rich, useT, type MessageId, type Translate } from "./i18n";
import { WikiNoteExplorer } from "./project-explorer";
import { showValue } from "./project-tools-settings";
import { toErrorDto, type Transport } from "./transport/types";

/** The preview the user is looking at and the request it answers; an apply is built from this alone. */
interface Review {
  readonly request: WikiActionReq;
  readonly plan: WikiPlanDto;
  /** The separate acknowledgement of this plan's settings upgrade; it never carries over to another plan. */
  readonly acknowledged: boolean;
}

type Retry = { readonly kind: "overview" } | { readonly kind: "preview"; readonly request: WikiActionReq };

interface Failure {
  readonly lead: string;
  readonly error: ErrorDto | null;
  readonly retry: Retry | null;
}

type Phase =
  | { readonly name: "overview" }
  | { readonly name: "review"; readonly review: Review }
  | {
      readonly name: "apply";
      readonly review: Review;
      /** Known once the start answered; Stop needs it. */
      readonly taskId: TaskId | null;
      readonly progress: Progress | null;
      readonly stopping: boolean;
    }
  | { readonly name: "result"; readonly review: Review; readonly result: WikiApplyDto };

interface PanelState {
  readonly overview: ProjectWikiDto | null;
  /** The folder the user picked among the ones found; `null` leaves the choice to core. */
  readonly choice: string | null;
  readonly busy: "overview" | "preview" | null;
  readonly phase: Phase;
  readonly failure: Failure | null;
}

interface SearchState {
  readonly query: string;
  readonly busy: boolean;
  /** The text the shown result is for. */
  readonly searched: string;
  readonly result: WikiSearchDto | null;
  readonly error: ErrorDto | null;
  readonly note: string | null;
}

const OVERVIEW: Phase = { name: "overview" };
const INITIAL: PanelState = { overview: null, choice: null, busy: "overview", phase: OVERVIEW, failure: null };
const NO_SEARCH: SearchState = { query: "", busy: false, searched: "", result: null, error: null, note: null };
const TITLE_ID = "project-wiki-title";
const ACK_ID = "project-wiki-upgrade-ack";
const QUERY_ID = "project-wiki-query";

/** The codes that mean the reviewed plan no longer matches the project; a new preview is the only way on. */
const STALE_CODES = new Set(["OAH_PLAN_STALE", "OAH_CONFIG_CHANGED", "OAH_CONFIG_UPGRADE_REQUIRED"]);
const STOPPED = "OAH_WIKI_STOPPED";

const FILE_ACTION: Record<WikiFileAction, MessageId> = {
  create: "Create",
  keep: "Keep: already there, not changed",
  blocked: "Blocked: the name is taken by something that is not a file",
  copy: "Copy",
  same: "Keep: the same contents are already there",
};

const BLOCK_REASON: Record<WikiCopyBlock, MessageId> = {
  link: "It is a link, or it is on another disk.",
  "not-portable": "The name does not work on every system.",
  "case-collision": "Two names differ only by upper and lower case.",
  oversized: "It is over the size limit.",
  "too-deep": "It is too many folders deep.",
  unreadable: "It cannot be read.",
  conflict: "The destination has something else under this name, and nothing is replaced.",
  "link-leaves-wiki": "A link in it leaves the wiki folder and would point somewhere else from the new place.",
};

const SKIP_REASON: Record<WikiSkipReason, MessageId> = {
  link: "a link",
  "not-portable": "a name that does not work on every system",
  oversized: "too large",
  "not-text": "not text",
  unreadable: "cannot be read",
  "too-deep": "too many folders deep",
};

const ITEM_STATUS: Record<WikiItemStatus, MessageId> = {
  created: "Created",
  kept: "Kept as it was",
  failed: "Failed",
  pending: "Not started",
};

const KEY_LABEL: Record<string, MessageId> = {
  "wiki.dir": "Wiki folder",
  "impact.wiki_dirs": "Wiki folders the Impact Map reads",
};

const KEPT_REASON: Record<string, MessageId> = {
  "explicit-wiki-dirs": "The Impact Map has its own list of wiki folders, so the new wiki folder does not replace it.",
};

const BACKUP_TEXT: Record<ToolsBackupDto["state"], MessageId> = {
  write: "The file as it is now will be kept as {path}",
  reuse: "A backup with the same contents already exists and is kept: {path}",
  conflict: "Another file is already at the backup path. Move it away, then preview again: {path}",
};

const PROGRESS_TEXT: Record<string, MessageId> = {
  verify: "Checking that nothing changed since the preview…",
  "write-files": "Writing files…",
  "save-settings": "Saving the setting…",
};

const WHOLE = new Intl.NumberFormat();
const BYTES = new Intl.NumberFormat(undefined, { style: "unit", unit: "byte", unitDisplay: "long" });
const KILOBYTES = new Intl.NumberFormat(undefined, { style: "unit", unit: "kilobyte", maximumFractionDigits: 1 });
const MEGABYTES = new Intl.NumberFormat(undefined, { style: "unit", unit: "megabyte", maximumFractionDigits: 1 });

export function showBytes(bytes: number): string {
  if (bytes < 1024) return BYTES.format(bytes);
  if (bytes < 1024 * 1024) return KILOBYTES.format(bytes / 1024);
  return MEGABYTES.format(bytes / (1024 * 1024));
}

/** A sentence with a count in it: the sentence for one, or the sentence for any other number with that number. */
function counted(t: Translate, count: number, one: MessageId, many: MessageId): string {
  return count === 1 ? t(one) : t(many, { count: WHOLE.format(count) });
}

function wrongProject(t: Translate): ErrorDto {
  return {
    code: "UI_PROJECT_CHANGED",
    message: t("The answer was for another project, so it is not used."),
    hint: null,
  };
}

/** Why a plan cannot be applied as it is, or "ready". */
export function gateOf(plan: WikiPlanDto): "ready" | "blocked" | "nothing" | "backup-conflict" {
  if (plan.blocked_total > 0 || plan.files.some((file) => file.action === "blocked")) return "blocked";
  if (plan.writes === 0 && (plan.settings?.changes.length ?? 0) === 0) return "nothing";
  if (plan.settings?.backup?.state === "conflict") return "backup-conflict";
  return "ready";
}

/** The native request, built from the reviewed plan alone: its request with its date, its ID, its acknowledged upgrade. */
export function wikiApplyRequestFor(review: Review): WikiApplyReq {
  const { plan } = review;
  const request: WikiActionReq = review.request.action === "setup" ? { ...review.request, today: plan.today } : review.request;
  const req: WikiApplyReq = { request, plan_id: plan.plan_id };
  if (plan.settings?.upgrade && review.acknowledged) req.approve_upgrade = plan.settings.upgrade.fingerprint;
  return req;
}

/** The folder the buttons act on: the user's pick, else the only folder found, else the folder in use when it was found. */
function pickedOf(overview: ProjectWikiDto, choice: string | null): string | null {
  if (choice !== null) return choice;
  const only = overview.candidates.length === 1 ? overview.candidates[0] : undefined;
  if (only) return only.dir;
  const inUse = overview.target.dir;
  return inUse !== null && overview.candidates.some((candidate) => candidate.dir === inUse) ? inUse : null;
}

function traitsOf(candidate: WikiCandidateDto, t: Translate): string {
  const traits: string[] = [];
  if (candidate.standard) traits.push(t("a standard location"));
  if (candidate.obsidian) traits.push(t("an Obsidian vault"));
  if (candidate.index) traits.push(t("has index.md"));
  if (candidate.log) traits.push(t("has log.md"));
  return traits.join(", ");
}

function ErrorText({ error }: { error: ErrorDto }) {
  return (
    <span>
      {error.code}: {error.message}
      {error.hint ? " " + error.hint : ""}
    </span>
  );
}

function Dir({ children }: { children: string }) {
  return <code translate="no">{children}</code>;
}

function TargetText({ overview }: { overview: ProjectWikiDto }) {
  const t = useT();
  const { target, candidates, configured } = overview;
  const dir = target.dir ?? "";
  switch (target.state) {
    case "ready":
      return <p>{rich(t("The wiki is in {dir} and has every standard file."), { dir: <Dir>{dir}</Dir> })}</p>;
    case "incomplete":
      return (
        <p>
          {rich(t("The wiki folder is {dir}."), { dir: <Dir>{dir}</Dir> })}
          {target.creates > 0
            ? " " + counted(
                t,
                target.creates,
                "Setup adds 1 standard file it does not have and changes none that are there.",
                "Setup adds {count} standard files it does not have and changes none that are there.",
              )
            : ""}
          {target.sets_dir ? " " + t("Setup saves this folder in the project's settings.") : ""}
        </p>
      );
    case "none":
      return (
        <p>
          {rich(
            counted(
              t,
              target.creates,
              "No wiki folder was found. Setup creates {dir} with 1 standard file.",
              "No wiki folder was found. Setup creates {dir} with {count} standard files.",
            ),
            { dir: <Dir>{dir}</Dir> },
          )}
        </p>
      );
    case "choose":
      return <p>{t("More than one folder looks like the wiki. Choose the one to use.")}</p>;
    case "configured-missing":
      return (
        <p>
          {rich(t("The settings name {dir}, which is not in the project. Nothing is created in its place."), {
            dir: <Dir>{configured?.dir ?? dir}</Dir>,
          })}{" "}
          {candidates.length > 0
            ? t("Choose a folder that was found, or change the folder in the wiki settings.")
            : t("Create that folder, or change the folder in the wiki settings.")}
        </p>
      );
    case "unavailable":
      return (
        <p className="status-error">
          {t("The wiki folder cannot be used.")} {target.error ? <ErrorText error={target.error} /> : null}
        </p>
      );
  }
}

function OverviewView({
  overview,
  picked,
  onChoose,
}: {
  overview: ProjectWikiDto;
  picked: string | null;
  onChoose: (dir: string) => void;
}) {
  const t = useT();
  const { candidates, problems } = overview;
  const only = candidates.length === 1 ? candidates[0] : undefined;
  return (
    <div className="tool-review">
      <TargetText overview={overview} />
      {overview.settings_error ? (
        <p className="status-error">
          {t("The project's settings could not be read.")} <ErrorText error={overview.settings_error} />
        </p>
      ) : null}
      {only ? (
        <p>
          {rich(t("Found: {dir} {traits}"), {
            dir: <Dir>{only.dir}</Dir>,
            traits: <span className="muted">({traitsOf(only, t)})</span>,
          })}
        </p>
      ) : null}
      {candidates.length > 1 ? (
        <fieldset className="wiki-choice">
          <legend>{t("Folders that look like a wiki")}</legend>
          {candidates.map((candidate) => (
            <label className="tool-check" key={candidate.dir}>
              <input
                type="radio"
                name="project-wiki-folder"
                value={candidate.dir}
                checked={picked === candidate.dir}
                onChange={() => onChoose(candidate.dir)}
              />
              <span>
                <Dir>{candidate.dir}</Dir> <span className="muted">({traitsOf(candidate, t)})</span>
              </span>
            </label>
          ))}
        </fieldset>
      ) : null}
      {problems.length > 0 ? (
        <div className="wiki-block">
          <p>
            <strong>{t("Cannot be used")}</strong>
          </p>
          <ul>
            {problems.map((problem) => (
              <li key={problem.dir}>
                <Dir>{problem.dir}</Dir>: <ErrorText error={problem.error} />
              </li>
            ))}
          </ul>
        </div>
      ) : null}
      {overview.truncated ? (
        <p className="muted">{t("The project has too many folders to look through all of them, so a wiki folder may be missing here.")}</p>
      ) : null}
    </div>
  );
}

function PlanLead({ plan }: { plan: WikiPlanDto }) {
  const t = useT();
  const dir = <Dir>{plan.dir}</Dir>;
  if (plan.mode === "copy") {
    return (
      <p>
        {rich(t("Copies {source} to {dir}. {source} stays as it is, and nothing in {dir} is replaced."), {
          source: <Dir>{plan.source ?? ""}</Dir>,
          dir,
        })}
      </p>
    );
  }
  if (plan.mode === "create") {
    return <p>{rich(t("Creates the wiki folder {dir} with the standard files."), { dir })}</p>;
  }
  return (
    <p>
      {rich(t("Uses {dir} where it is and adds the standard files it does not have. Files that are there are not changed."), { dir })}
    </p>
  );
}

function PlanSettings({ review, acknowledge }: { review: Review; acknowledge: (value: boolean) => void }) {
  const t = useT();
  const { plan } = review;
  const { settings } = plan;
  if (!settings) {
    return <p>{t("The project's settings are not changed.")}</p>;
  }
  return (
    <div className="wiki-block">
      <h5>{t("Then the Project's Settings")}</h5>
      <p>
        {rich(t("File: {path} {where}. It is saved only after every file above is in place."), {
          path: <Dir>{settings.config_path}</Dir>,
          where: <span className="muted">({t("in the project")})</span>,
        })}
      </p>
      <table className="tool-plan">
        <caption>{t("What saving changes")}</caption>
        <thead>
          <tr>
            <th scope="col">{t("Setting")}</th>
            <th scope="col">{t("Before")}</th>
            <th scope="col">{t("After")}</th>
          </tr>
        </thead>
        <tbody>
          {settings.changes.map((change) => (
            <tr key={change.key} data-key={change.key}>
              <th scope="row">
                {KEY_LABEL[change.key] ? <span>{t(KEY_LABEL[change.key]!)} </span> : null}
                <code translate="no">{change.key}</code>
              </th>
              <td translate="no">{showValue(change.before, t)}</td>
              <td translate="no">{showValue(change.after, t)}</td>
            </tr>
          ))}
        </tbody>
      </table>
      {settings.kept.length > 0 ? (
        <div className="tool-kept">
          <p>
            <strong>{t("Left as they are")}</strong>
          </p>
          <ul>
            {settings.kept.map((kept) => (
              <li key={kept.key + ":" + kept.reason} data-key={kept.key}>
                {rich(t("{key} stays {value}."), {
                  key: <code translate="no">{kept.key}</code>,
                  value: <span translate="no">{showValue(kept.value, t)}</span>,
                })}{" "}
                {KEPT_REASON[kept.reason] ? t(KEPT_REASON[kept.reason]!) : kept.reason}
              </li>
            ))}
          </ul>
        </div>
      ) : null}
      {settings.upgrade ? (
        <div className="tool-upgrade">
          <p>
            <strong>{t("Saving also upgrades the settings file.")}</strong>
          </p>
          <p>
            <CoreText text={settings.upgrade.message} />
          </p>
          {settings.backup ? (
            <p>{rich(t(BACKUP_TEXT[settings.backup.state]), { path: <Dir>{settings.backup.path}</Dir> })}</p>
          ) : null}
          {settings.backup?.state === "conflict" ? null : (
            <label className="tool-check" htmlFor={ACK_ID}>
              <input
                id={ACK_ID}
                type="checkbox"
                checked={review.acknowledged}
                onChange={(event) => acknowledge(event.target.checked)}
              />
              {t("I understand: upgrade this project's settings file and save")}
            </label>
          )}
        </div>
      ) : null}
    </div>
  );
}

function PlanView({ review, acknowledge }: { review: Review; acknowledge: (value: boolean) => void }) {
  const t = useT();
  const { plan } = review;
  const copy = plan.action === "copy";
  return (
    <div className="tool-review">
      <PlanLead plan={plan} />
      {plan.folders.length > 0 ? (
        <p>
          {t("Folders to create:")}{" "}
          {plan.folders.map((folder, index) => (
            <span key={folder}>
              {index > 0 ? ", " : ""}
              <Dir>{folder}</Dir>
            </span>
          ))}
        </p>
      ) : null}
      {plan.files.length > 0 ? (
        <div className="wiki-scroll" role="region" tabIndex={0} aria-label={t("Files of the plan")}>
          <table className="tool-plan">
            <caption>
              {rich(counted(t, plan.writes, "Files in {dir}: 1 file is written", "Files in {dir}: {count} files are written"), {
                dir: <Dir>{plan.dir}</Dir>,
              })}
            </caption>
            <thead>
              <tr>
                <th scope="col">{t("File")}</th>
                <th scope="col">{t("What happens")}</th>
                {copy ? <th scope="col">{t("Size")}</th> : null}
              </tr>
            </thead>
            <tbody>
              {plan.files.map((file) => (
                <tr key={file.path} data-file={file.path} data-action={file.action}>
                  <th scope="row">
                    <code translate="no">{file.path}</code>
                  </th>
                  <td>{t(FILE_ACTION[file.action])}</td>
                  {copy ? <td className="wiki-number">{file.bytes === null ? "" : showBytes(file.bytes)}</td> : null}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      ) : null}
      {plan.blocked_total > 0 ? (
        <div className="wiki-block wiki-blocked">
          <p>
            <strong>
              {rich(
                counted(
                  t,
                  plan.blocked_total,
                  "1 thing stops the copy. Fix them in {source}, then preview again.",
                  "{count} things stop the copy. Fix them in {source}, then preview again.",
                ),
                { source: <Dir>{plan.source ?? ""}</Dir> },
              )}
            </strong>
          </p>
          <ul>
            {plan.blocked.map((blocked) => (
              <li key={blocked.path + ":" + blocked.reason + ":" + String(blocked.line)}>
                <code translate="no">
                  {blocked.path}
                  {blocked.line === null ? "" : ":" + String(blocked.line)}
                </code>{" "}
                {BLOCK_REASON[blocked.reason] ? t(BLOCK_REASON[blocked.reason]) : blocked.reason}
                {blocked.target ? (
                  <span>
                    {" "}
                    {rich(t("Link: {target}"), { target: <code translate="no">{blocked.target}</code> })}
                  </span>
                ) : null}
              </li>
            ))}
          </ul>
          {plan.blocked_total > plan.blocked.length ? (
            <p className="muted">{t("Only the first {count} are listed.", { count: WHOLE.format(plan.blocked.length) })}</p>
          ) : null}
        </div>
      ) : null}
      {plan.left.length > 0 ? (
        <div className="wiki-block">
          <p>
            <strong>{t("Not copied on purpose")}</strong>
          </p>
          <ul>
            {plan.left.map((path) => (
              <li key={path}>
                <code translate="no">{path}</code>
              </li>
            ))}
          </ul>
        </div>
      ) : null}
      {plan.unresolved_total > 0 ? (
        <div className="wiki-block">
          <p>
            <strong>{counted(t, plan.unresolved_total, "1 link already leads nowhere.", "{count} links already lead nowhere.")}</strong>{" "}
            {t("The copy does not change that.")}
          </p>
          <ul>
            {plan.unresolved_links.map((link) => (
              <li key={link.file + ":" + String(link.line) + ":" + link.target}>
                {rich(t("{from} to {target}"), {
                  from: (
                    <code translate="no">
                      {link.file}:{link.line}
                    </code>
                  ),
                  target: <code translate="no">{link.target}</code>,
                })}
              </li>
            ))}
          </ul>
        </div>
      ) : null}
      <PlanSettings review={review} acknowledge={acknowledge} />
    </div>
  );
}

function settingsResultText(result: WikiApplyDto, t: Translate): string {
  const { settings } = result;
  switch (settings.state) {
    case "unchanged":
      return t("The project's settings were not changed.");
    case "saved":
      return (
        t("Saved the wiki folder to {path}.", { path: settings.config_path }) +
        (settings.upgraded
          ? " " + (settings.backup
              ? t("The file was upgraded; the original is kept as {backup}.", { backup: settings.backup })
              : t("The file was upgraded."))
          : "")
      );
    case "skipped":
      return t("The project's settings were not saved, because not every file is in place.");
    case "stale":
      return t("The project's settings were not saved: the settings file changed after the preview. The files stay.");
    case "failed":
      return t("The project's settings were not saved. The files stay.");
  }
}

function ResultView({ result }: { result: WikiApplyDto }) {
  const t = useT();
  const { counts, stop, settings } = result;
  const tally = [
    counted(t, counts.created, "1 file created", "{count} files created"),
    t("{count} kept", { count: WHOLE.format(counts.kept) }),
    ...(counts.failed > 0 ? [t("{count} failed", { count: WHOLE.format(counts.failed) })] : []),
    ...(counts.pending > 0 ? [t("{count} not started", { count: WHOLE.format(counts.pending) })] : []),
  ];
  return (
    <div className="tool-review">
      <p>
        <strong>{result.complete ? t("Done.") : t("Not finished.")}</strong>{" "}
        {result.complete ? (
          <span>{rich(t("The wiki is in {dir}."), { dir: <Dir>{result.dir}</Dir> })}</span>
        ) : (
          t("Nothing was undone or replaced. Preview again to see what is left.")
        )}
      </p>
      <p className="wiki-number">{tally.join(", ")}.</p>
      {stop ? (
        <p className={stop.code === STOPPED ? undefined : "status-error"}>
          {stop.code === STOPPED ? (
            t("Stopped at your request. The files already written stay; the rest were not started.")
          ) : (
            <ErrorText error={stop} />
          )}
        </p>
      ) : null}
      {result.items.length > 0 ? (
        <div className="wiki-scroll" role="region" tabIndex={0} aria-label={t("Result for each file")}>
          <table className="tool-plan">
            <caption>{rich(t("Files in {dir}"), { dir: <Dir>{result.dir}</Dir> })}</caption>
            <thead>
              <tr>
                <th scope="col">{t("File")}</th>
                <th scope="col">{t("Result")}</th>
              </tr>
            </thead>
            <tbody>
              {result.items.map((item) => (
                <tr key={item.path} data-file={item.path} data-status={item.status}>
                  <th scope="row">
                    <code translate="no">{item.path}</code>
                  </th>
                  <td>{t(ITEM_STATUS[item.status])}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      ) : null}
      <p className={settings.error ? "status-error wiki-settings-result" : "wiki-settings-result"}>
        {settingsResultText(result, t)}
        {settings.error ? (
          <span>
            {" "}
            <ErrorText error={settings.error} />
          </span>
        ) : null}
      </p>
    </div>
  );
}

function SearchView({
  dir,
  search,
  onQuery,
  onSubmit,
  onOpen,
}: {
  dir: string;
  search: SearchState;
  onQuery: (query: string) => void;
  onSubmit: () => void;
  /** Opens a note of `dir` in the note explorer. */
  onOpen: (note: string) => void;
}) {
  const t = useT();
  const { result } = search;
  const submit = (event: FormEvent) => {
    event.preventDefault();
    onSubmit();
  };
  const inFiles = result ? counted(t, result.files_searched, "1 file", "{count} files") : "";
  return (
    <div className="wiki-block wiki-search">
      <h5>{t("Search the Wiki Text")}</h5>
      <form className="wiki-search-form" role="search" onSubmit={submit}>
        <label htmlFor={QUERY_ID}>{rich(t("Text to find in {dir}"), { dir: <Dir>{dir}</Dir> })}</label>
        <div className="wiki-search-row">
          <input
            id={QUERY_ID}
            type="search"
            name="wiki-query"
            autoComplete="off"
            value={search.query}
            aria-describedby={QUERY_ID + "-help"}
            onChange={(event) => onQuery(event.target.value)}
          />
          <button type="submit" aria-disabled={search.busy}>
            {t("Search")}
          </button>
        </div>
        <span id={QUERY_ID + "-help"} className="muted">
          {t("Looks through the Markdown files on this computer. Nothing is sent anywhere and no index is made.")}
        </span>
      </form>
      <div className="tool-settings-actions">
        <button type="button" onClick={() => onOpen("index.md")}>
          {rich(t("Open {path}"), { path: <code translate="no">index.md</code> })}
        </button>
      </div>
      <p className="wiki-search-status" role="status">
        {search.busy
          ? t("Searching…")
          : search.note
            ? search.note
            : result
              ? result.hits.length === 0
                ? t("No match for “{query}” in {files}.", { query: search.searched, files: inFiles })
                : t("{matches} for “{query}” in {files}.", {
                    matches: counted(t, result.hits.length, "1 match", "{count} matches"),
                    query: search.searched,
                    files: inFiles,
                  }) + (result.truncated ? " " + t("More exist; add a word to narrow the search.") : "")
              : ""}
      </p>
      {search.error ? (
        <p className="status-error" role="alert">
          {t("The search did not run.")} <ErrorText error={search.error} />
        </p>
      ) : null}
      {result && result.hits.length > 0 ? (
        <ul className="wiki-hits">
          {result.hits.map((hit) => (
            <li key={hit.file + ":" + String(hit.line)}>
              <span>
                {hit.open !== null ? (
                  <button type="button" className="wiki-hit-open" onClick={() => onOpen(hit.open!)}>
                    <code translate="no">
                      {hit.file}:{hit.line}
                    </code>
                  </button>
                ) : (
                  <code translate="no">
                    {hit.file}:{hit.line}
                  </code>
                )}
                {hit.heading ? <span className="muted"> {t("under “{heading}”", { heading: hit.heading })}</span> : null}
              </span>
              <span className="wiki-hit-context">{hit.context}</span>
            </li>
          ))}
        </ul>
      ) : null}
      {result && result.skipped_total > 0 ? (
        <div className="wiki-block">
          <p className="muted">{counted(t, result.skipped_total, "1 entry was not searched:", "{count} entries were not searched:")}</p>
          <ul className="muted">
            {result.skipped.map((skip) => (
              <li key={skip.path}>
                <code translate="no">{skip.path}</code> ({SKIP_REASON[skip.reason] ? t(SKIP_REASON[skip.reason]) : skip.reason})
              </li>
            ))}
          </ul>
        </div>
      ) : null}
    </div>
  );
}

function Title({ phase }: { phase: Phase }) {
  const t = useT();
  if (phase.name === "overview") return <>{t("Project Wiki Setup & Search")}</>;
  if (phase.name === "result") return <>{phase.result.complete ? t("Wiki Result: Done") : t("Wiki Result: Not Finished")}</>;
  const { plan } = phase.review;
  const now = phase.name === "apply";
  const dir = <span translate="no">{plan.dir}</span>;
  if (plan.mode === "copy") {
    return (
      <>
        {rich(now ? t("Now: Copy {source} to {dir}") : t("Review: Copy {source} to {dir}"), {
          source: <span translate="no">{plan.source ?? ""}</span>,
          dir,
        })}
      </>
    );
  }
  const title: MessageId = plan.mode === "create"
    ? now ? "Now: Create the Wiki in {dir}" : "Review: Create the Wiki in {dir}"
    : now ? "Now: Set Up the Wiki in {dir}" : "Review: Set Up the Wiki in {dir}";
  return <>{rich(t(title), { dir })}</>;
}

function applyLabel(plan: WikiPlanDto, t: Translate): string {
  if (plan.writes === 0) return plan.settings?.upgrade ? t("Upgrade and Save the Setting") : t("Save the Wiki Setting");
  return plan.action === "copy"
    ? counted(t, plan.writes, "Copy 1 File", "Copy {count} Files")
    : counted(t, plan.writes, "Create 1 File", "Create {count} Files");
}

/**
 * The Project Wiki panel inside its card. Opening it reads the folders once; nothing is written until one previewed
 * plan is confirmed. Every step is numbered: an answer is used only while its step is still the newest, so a later
 * step, a closed panel and another project all make a late answer a no-op.
 */
export interface WikiPanelHandle {
  /** Closes the panel unless it is writing files; says whether it closed. */
  close(): boolean;
}

export function ProjectWikiPanel({
  transport,
  projectId,
  onChanged,
  onApplied,
  onClose,
  indexRequest = 0,
  ref,
}: {
  transport: Transport;
  projectId: string;
  /** Files or settings may have changed: the cards are checked again. */
  onChanged: () => void;
  /** An apply of the reviewed plan finished for this project; `complete` says whether everything is in place. */
  onApplied?: (result: WikiApplyDto) => void;
  onClose: () => void;
  /** A new non-zero number asks for the wiki's `index.md`; without a usable one the panel itself is shown. */
  indexRequest?: number;
  ref?: Ref<WikiPanelHandle>;
}) {
  const t = useT();
  const [state, setState] = useState<PanelState>(INITIAL);
  const [search, setSearch] = useState<SearchState>(NO_SEARCH);
  /** The note open in the explorer, for the wiki folder it was opened from. */
  const [reading, setReading] = useState<{ dir: string; note: string } | null>(null);
  const [wantsIndex, setWantsIndex] = useState(false);
  const step = useRef(0);
  const askedIndex = useRef(0);
  const searchStep = useRef(0);
  const panel = useRef<HTMLElement>(null);
  const { overview, phase, busy, failure } = state;
  const writing = phase.name === "apply";
  /** The one way the panel closes, from its own button or from the page: never while files are being written. */
  const close = (): boolean => {
    if (writing) return false;
    onClose();
    return true;
  };
  useImperativeHandle(ref, () => ({ close }));

  const settle = (ticket: number, update: (now: PanelState) => PanelState) => {
    if (ticket !== step.current) return;
    setState(update);
  };

  const readOverview = async () => {
    const ticket = ++step.current;
    setState((now) => ({ ...now, busy: "overview", phase: OVERVIEW, failure: null }));
    try {
      const answer = await transport.projectWikiOverview({ project_id: projectId, input: {} });
      if (answer.project_id !== projectId) throw wrongProject(t);
      settle(ticket, (now) => ({
        ...now,
        overview: answer,
        busy: null,
        choice: answer.candidates.some((candidate) => candidate.dir === now.choice) ? now.choice : null,
      }));
    } catch (raw) {
      settle(ticket, (now) => ({
        ...now,
        overview: null,
        busy: null,
        failure: {
          lead: t("The wiki folders could not be checked. Nothing was changed."),
          error: toErrorDto(raw),
          retry: { kind: "overview" },
        },
      }));
    }
  };

  useEffect(() => {
    void readOverview();
    return () => {
      // A closed panel or another project: nothing in flight may land.
      step.current += 1;
      searchStep.current += 1;
    };
    // The panel is mounted for one project and one transport, and reads once when it opens.
  }, [transport, projectId]);

  // A step or a wait replaces the panel's contents and the button that was pressed, so focus goes to the panel.
  const phaseName = phase.name;
  const waiting = busy !== null;
  useEffect(() => {
    // The person may have gone on to the Impact Map explorer while this was loading.
    if (!document.activeElement?.closest(".impact-explorer")) panel.current?.focus();
  }, [phaseName, waiting]);

  useEffect(() => {
    if (indexRequest === 0 || indexRequest === askedIndex.current) return;
    askedIndex.current = indexRequest;
    panel.current?.scrollIntoView?.({ block: "start" });
    panel.current?.focus({ preventScroll: true });
    // A preview being made, reviewed or applied is kept as it is.
    if (phase.name === "review" || phase.name === "apply" || busy === "preview") return;
    setReading(null);
    setWantsIndex(true);
    // The folders are read again, so an index made since the last look is found.
    if (busy === null) void readOverview();
    // Only a new request acts; the panel's state is read as it is at that moment.
  }, [indexRequest]);

  const preview = async (request: WikiActionReq) => {
    if (busy || phase.name === "apply") return;
    const ticket = ++step.current;
    setState((now) => ({ ...now, busy: "preview", phase: OVERVIEW, failure: null }));
    try {
      const plan = await transport.projectWikiPlan({ project_id: projectId, input: request });
      if (plan.project_id !== projectId) throw wrongProject(t);
      settle(ticket, (now) => ({ ...now, busy: null, phase: { name: "review", review: { request, plan, acknowledged: false } } }));
    } catch (raw) {
      settle(ticket, (now) => ({
        ...now,
        busy: null,
        failure: {
          lead: t("The preview could not be made. Nothing was written."),
          error: toErrorDto(raw),
          retry: { kind: "preview", request },
        },
      }));
    }
  };

  const apply = async () => {
    if (busy || phase.name !== "review") return;
    const { review } = phase;
    if (gateOf(review.plan) !== "ready") return;
    if (review.plan.settings?.upgrade && !review.acknowledged) {
      setState((now) => ({ ...now, failure: { lead: t("Tick the upgrade box to continue."), error: null, retry: null } }));
      return;
    }
    const input = wikiApplyRequestFor(review);
    const ticket = ++step.current;
    setState((now) => ({ ...now, failure: null, phase: { name: "apply", review, taskId: null, progress: null, stopping: false } }));
    const onEvent = (event: TaskEvent<WikiApplyDto>) => {
      if (ticket !== step.current) return;
      if (event.event === "progress") {
        setState((now) => (now.phase.name === "apply" ? { ...now, phase: { ...now.phase, progress: event.data } } : now));
        return;
      }
      // A terminal event ends this step: nothing else of it may land.
      step.current += 1;
      if (event.event === "done") {
        const result = event.data;
        if (result.project_id !== projectId || result.plan_id !== input.plan_id) {
          setState((now) => ({
            ...now,
            overview: null,
            phase: OVERVIEW,
            failure: {
              lead: t("The answer did not match the reviewed plan, so the result is unknown."),
              error: { code: "UI_APPLY_RESPONSE_MISMATCH", message: t("Look again to see what the project has now."), hint: null },
              retry: { kind: "overview" },
            },
          }));
        } else {
          setState((now) => ({ ...now, failure: null, phase: { name: "result", review, result } }));
          onApplied?.(result);
        }
        onChanged();
      } else if (event.event === "failed") {
        const error = event.data;
        const stale = STALE_CODES.has(error.code);
        setState((now) =>
          stale
            ? {
                ...now,
                // A plan the project has moved on from is never offered again, and neither is the old overview.
                overview: null,
                phase: OVERVIEW,
                failure: {
                  lead: t("Not applied: the project changed after the preview. Preview again."),
                  error,
                  retry: { kind: "preview", request: review.request },
                },
              }
            : { ...now, phase: { name: "review", review }, failure: { lead: t("Not applied."), error, retry: null } },
        );
      } else {
        setState((now) => ({
          ...now,
          phase: { name: "review", review },
          failure: { lead: t("Stopped before any file was written."), error: null, retry: null },
        }));
      }
    };
    try {
      const taskId = await transport.startProjectWikiApply({ project_id: projectId, input }, onEvent);
      settle(ticket, (now) => (now.phase.name === "apply" ? { ...now, phase: { ...now.phase, taskId } } : now));
    } catch (raw) {
      settle(ticket, (now) => ({
        ...now,
        phase: { name: "review", review },
        failure: { lead: t("Not started. Nothing was written."), error: toErrorDto(raw), retry: null },
      }));
    }
  };

  const stop = async () => {
    if (phase.name !== "apply" || phase.taskId === null || phase.stopping) return;
    const ticket = step.current;
    const { taskId } = phase;
    setState((now) => (now.phase.name === "apply" ? { ...now, phase: { ...now.phase, stopping: true } } : now));
    try {
      await transport.taskCancel(taskId);
    } catch (raw) {
      settle(ticket, (now) =>
        now.phase.name === "apply"
          ? {
              ...now,
              phase: { ...now.phase, stopping: false },
              failure: { lead: t("The stop request did not go through."), error: toErrorDto(raw), retry: null },
            }
          : now,
      );
    }
  };

  const acknowledge = (value: boolean) => {
    setState((now) =>
      now.phase.name === "review"
        ? { ...now, failure: null, phase: { name: "review", review: { ...now.phase.review, acknowledged: value } } }
        : now,
    );
  };

  const back = () => {
    if (busy || phase.name === "apply") return;
    if (phase.name === "result") {
      void readOverview();
      return;
    }
    step.current += 1;
    setState((now) => ({ ...now, phase: OVERVIEW, failure: null }));
  };

  const choose = (dir: string) => {
    if (busy) return;
    // A search result is for the folder it searched.
    searchStep.current += 1;
    setSearch((now) => ({ ...NO_SEARCH, query: now.query }));
    setState((now) => ({ ...now, choice: dir, failure: null }));
  };

  const retry = () => {
    if (!failure?.retry || busy) return;
    if (failure.retry.kind === "overview") void readOverview();
    else void preview(failure.retry.request);
  };

  const picked = overview ? pickedOf(overview, state.choice) : null;
  const found = overview !== null && picked !== null && overview.candidates.some((candidate) => candidate.dir === picked);
  const inUse = overview && (overview.target.state === "ready" || overview.target.state === "incomplete") ? overview.target.dir : null;
  const searchDir = found ? picked : inUse;

  useEffect(() => {
    if (!wantsIndex || busy !== null) return;
    setWantsIndex(false);
    if (!overview || searchDir === null) return;
    const { state: target } = overview.target;
    // A setting that leads nowhere shows its recovery, not another folder's notes.
    if (target === "configured-missing" || target === "unavailable") return;
    const candidate = overview.candidates.find((item) => item.dir === searchDir);
    if (candidate ? candidate.index : target === "ready") setReading({ dir: searchDir, note: "index.md" });
  }, [wantsIndex, busy, overview, searchDir]);

  const runSearch = async () => {
    if (search.busy || searchDir === null) return;
    const query = search.query.trim();
    if (query === "") {
      searchStep.current += 1;
      setSearch((now) => ({ ...NO_SEARCH, query: now.query, note: t("Enter the text to find.") }));
      document.getElementById(QUERY_ID)?.focus();
      return;
    }
    const ticket = ++searchStep.current;
    setSearch((now) => ({ ...now, busy: true, error: null, note: null }));
    try {
      const result = await transport.projectWikiSearch({
        project_id: projectId,
        // A folder that was found is named; otherwise core searches the folder in use.
        input: { dir: found ? picked : null, query, max_hits: null },
      });
      if (result.project_id !== projectId) throw wrongProject(t);
      if (ticket !== searchStep.current) return;
      setSearch((now) => ({ ...now, busy: false, searched: query, result }));
    } catch (raw) {
      if (ticket !== searchStep.current) return;
      setSearch((now) => ({ ...now, busy: false, result: null, error: toErrorDto(raw) }));
    }
  };

  const showOverview = phase.name === "overview" && overview !== null && busy === null;
  // Setup acts on the picked folder, else on the folder core would use when that is one it can set up.
  const setupDir = !overview
    ? null
    : found
      ? picked
      : overview.target.state === "none" || overview.target.state === "incomplete"
        ? overview.target.dir
        : null;
  const canSetup = showOverview && setupDir !== null && !(overview.target.state === "ready" && setupDir === overview.target.dir);
  const canCopy = showOverview && found && picked !== overview.default_dir;
  const gate = phase.name === "review" ? gateOf(phase.review.plan) : null;
  const needsAck = phase.name === "review" && phase.review.plan.settings?.upgrade ? !phase.review.acknowledged : false;
  const progress = phase.name === "apply" ? phase.progress : null;

  return (
    <section className="tool-settings wiki-panel" ref={panel} tabIndex={-1} aria-labelledby={TITLE_ID} data-phase={phase.name}>
      <h4 id={TITLE_ID}>
        <Title phase={phase} />
      </h4>
      {showOverview ? <OverviewView overview={overview} picked={picked} onChoose={choose} /> : null}
      {showOverview && (canSetup || canCopy) ? (
        <div className="tool-settings-actions">
          {canSetup ? (
            <button
              type="button"
              onClick={() => void preview({ action: "setup", selected: found ? picked : null, today: null })}
            >
              {t("Preview Setup")}
            </button>
          ) : null}
          {canCopy && picked !== null ? (
            <button type="button" onClick={() => void preview({ action: "copy", source: picked })}>
              {rich(t("Preview Copy to {dir}"), { dir: <span translate="no">{overview.default_dir}</span> })}
            </button>
          ) : null}
        </div>
      ) : null}
      {showOverview && overview.target.state === "choose" && picked === null ? (
        <p className="muted">{t("Choose a folder to set up, copy or search.")}</p>
      ) : null}
      {phase.name === "review" ? <PlanView review={phase.review} acknowledge={acknowledge} /> : null}
      {phase.name === "apply" ? (
        <div className="wiki-progress">
          {progress && progress.phase === "write-files" && progress.total !== null ? (
            <>
              <progress value={progress.done} max={Math.max(progress.total, 1)} aria-label={t("Files written")} />
              <span className="wiki-number">
                {t("{done} of {total}", { done: WHOLE.format(progress.done), total: WHOLE.format(progress.total) })}
              </span>
            </>
          ) : null}
        </div>
      ) : null}
      {phase.name === "result" ? <ResultView result={phase.result} /> : null}
      <div className="tool-settings-feedback" role="status">
        {busy ? (
          <p>{busy === "overview" ? t("Looking for wiki folders… Nothing is changed.") : t("Working out what would change… Nothing is written yet.")}</p>
        ) : phase.name === "apply" ? (
          <p>
            {phase.stopping
              ? t("Stopping before the next file…")
              : t(PROGRESS_TEXT[progress?.phase ?? "verify"] ?? "Working…")}
          </p>
        ) : null}
        {!busy && failure ? (
          <p className={failure.error ? "status-error" : undefined}>
            {failure.lead}
            {failure.error ? (
              <span>
                {" "}
                <ErrorText error={failure.error} />
              </span>
            ) : null}
          </p>
        ) : !busy && gate === "ready" ? (
          <p>{t("Nothing is written yet. Files are written first; nothing that is there is replaced.")}</p>
        ) : !busy && gate === "nothing" ? (
          <p>{t("Nothing to do: every file is in place and the settings already lead to this folder.")}</p>
        ) : !busy && gate === "blocked" ? (
          <p>{t("This plan cannot be applied until what blocks it is fixed.")}</p>
        ) : !busy && gate === "backup-conflict" ? (
          <p>{t("This plan cannot be applied until the file at the backup path is moved away.")}</p>
        ) : null}
        {!busy && failure?.retry ? (
          <button type="button" onClick={retry}>
            {failure.retry.kind === "overview" ? t("Look Again") : t("Preview Again")}
          </button>
        ) : null}
      </div>
      {showOverview && searchDir !== null && reading?.dir === searchDir ? (
        <WikiNoteExplorer
          key={searchDir}
          transport={transport}
          projectId={projectId}
          dir={searchDir}
          note={reading.note}
          onClose={() => setReading(null)}
        />
      ) : showOverview && searchDir !== null ? (
        <SearchView
          dir={searchDir}
          search={search}
          onQuery={(query) => setSearch((now) => ({ ...now, query, note: null }))}
          onSubmit={() => void runSearch()}
          onOpen={(note) => setReading({ dir: searchDir, note })}
        />
      ) : null}
      <div className="tool-settings-actions">
        {phase.name === "review" && gate === "ready" ? (
          <button type="button" className="tool-save" aria-disabled={needsAck} onClick={() => void apply()}>
            {applyLabel(phase.review.plan, t)}
          </button>
        ) : null}
        {phase.name === "apply" ? (
          <button type="button" aria-disabled={phase.taskId === null || phase.stopping} onClick={() => void stop()}>
            {t("Stop Before the Next File")}
          </button>
        ) : null}
        {phase.name === "result" && !phase.result.complete ? (
          <button
            type="button"
            onClick={() => {
              const { request } = phase.review;
              void preview(request.action === "setup" ? { ...request, today: null } : request);
            }}
          >
            {t("Preview Again")}
          </button>
        ) : null}
        {phase.name === "review" || phase.name === "result" ? (
          <button type="button" onClick={back}>
            {t("Back to the Wiki Overview")}
          </button>
        ) : null}
        {showOverview ? (
          <button type="button" onClick={() => void readOverview()}>
            {t("Look Again")}
          </button>
        ) : null}
        <button
          type="button"
          aria-disabled={phase.name === "apply"}
          onClick={() => void close()}
        >
          {t("Close")}
        </button>
      </div>
    </section>
  );
}
