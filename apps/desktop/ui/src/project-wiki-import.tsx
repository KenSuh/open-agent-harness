// 한국어: 기존 문서 통합 — 위키가 준비된 뒤 프로젝트 안 문서 이름만 찾고, 찾은 전체나 일부를 골라 실행 가능한 에이전트와 Jev 참여를 확인한 뒤 «통합 시작» 한 번으로 백그라운드 통합을 시작하며, 실제 진행 단계·개수와 저장된 노트를 보여 준다. 다른 프로젝트의 답은 쓰지 않는다.
import { useEffect, useId, useRef, useState, type FormEvent } from "react";
import type {
  AgentId,
  ErrorDto,
  Progress,
  ProjectWikiDto,
  TaskEvent,
  WikiImportInput,
  WikiImportJev,
  WikiImportOptionsReply,
  WikiImportReply,
  WikiImportRunDto,
  WikiImportScanReply,
} from "./contract";
import { CoreText, rich, useI18n, type MessageId, type Translate } from "./i18n";
import { toErrorDto, type Transport } from "./transport/types";

type Action = WikiImportInput["action"];
type ReplyOf<A extends Action> = Extract<WikiImportReply, { action: A }>;
type Options = Omit<WikiImportOptionsReply, never>;
type RunAgent = { readonly id: AgentId; readonly name: string };

type Stage =
  | { readonly kind: "idle" }
  | { readonly kind: "scanned"; readonly scan: WikiImportScanReply }
  | { readonly kind: "choose"; readonly scan: WikiImportScanReply; readonly paths: readonly string[] }
  | {
      readonly kind: "running";
      readonly scan: WikiImportScanReply;
      readonly paths: readonly string[];
      readonly agent: RunAgent;
      readonly jev: WikiImportJev;
      readonly taskId: string | null;
      /** The newest progress event of this run; null until the backend sends one. */
      readonly progress: Progress | null;
      readonly stopping: boolean;
    }
  | { readonly kind: "done"; readonly scan: WikiImportScanReply; readonly paths: readonly string[]; readonly result: WikiImportRunDto };

type Busy = "scan" | "options";

/** What went wrong, and which way out fits it. A stopped run has no error of its own. */
interface Problem {
  readonly error: ErrorDto | null;
  readonly message?: MessageId;
  readonly retry: "scan" | "options" | null;
}

const BUSY: Record<Busy, MessageId> = {
  scan: "Finding documents…",
  options: "Checking which agents can run here…",
};

/** The backend's progress phases; any other phase is shown as plain work in progress, never as a finished step. */
const PHASES: Record<string, MessageId> = {
  "wiki-read": "Reading the documents",
  "wiki-agent": "The agent is analyzing",
  "wiki-jev": "Jev is classifying",
  "wiki-write": "Saving wiki notes",
};

const JEV_CHOICE: Record<WikiImportJev, MessageId> = {
  ready: "Jev takes part: it receives only short excerpts and the proposed topic to classify.",
  off: "Jev is off for this project. Nothing is sent to Jev.",
  unavailable: "Jev is unavailable right now, so this run goes without it.",
};

const JEV_RESULT: Record<WikiImportRunDto["jev"], MessageId> = {
  used: "Jev classified the excerpts.",
  off: "Jev was not used on this run.",
  unavailable: "Jev could not be used or returned an error, so no Jev result is included. The integration itself completed.",
};

const mismatch: ErrorDto = {
  code: "UI_PROJECT_CHANGED",
  message: "The answer was for another project or plan, so it was not used.",
  hint: null,
};

const wrongResult: ErrorDto = {
  code: "UI_PROJECT_CHANGED",
  message: "The result was for another project, so it is not shown.",
  hint: null,
};

function phaseLabel(progress: Progress | null, t: Translate): string {
  if (!progress) return t("Starting the integration…");
  const known = PHASES[progress.phase];
  return known ? t(known) : t("Working…");
}

function observed(progress: Progress | null, t: Translate): string {
  if (!progress) return t("Waiting for the first update…");
  return progress.total === null ? t("{done} so far", { done: progress.done }) : t("{done} of {total}", { done: progress.done, total: progress.total });
}

/** The read-only wiki overview confirms a wiki in use for this project: the same answer the preparation's wiki step accepts as ready. */
function confirmsReady(overview: ProjectWikiDto, projectId: string): boolean {
  return overview.project_id === projectId && overview.settings_error === null && overview.target.state === "ready" && overview.target.dir !== null && overview.target.error === null;
}

/**
 * For a project with no preparation result this session: whether the read-only wiki overview confirms the wiki is ready.
 * It is read once per project when `check` turns on, never again on a timer; until it answers ready, the answer is false.
 */
export function useWikiConfirmed(transport: Transport, projectId: string, check: boolean): boolean {
  const [confirmed, setConfirmed] = useState<string | null>(null);
  const known = confirmed === projectId;
  useEffect(() => {
    if (!check || known) return;
    let live = true;
    transport.projectWikiOverview({ project_id: projectId, input: {} }).then(
      (overview) => {
        if (live && confirmsReady(overview, projectId)) setConfirmed(projectId);
      },
      () => {
        // Not confirmed: the preparation's own action stays the way in.
      },
    );
    return () => {
      live = false;
    };
  }, [transport, projectId, check, known]);
  return check && known;
}

/**
 * Project Tools' optional existing-document integration. Nothing is read until the person opens it (file names only).
 * The whole found list or a part of it is chosen, then a runnable agent; Start Integration is the one approval that
 * starts the bounded background run, Jev included when it is ready. Progress, the result and failures come only from
 * the run's own task events, and every answer must be for this project and for the newest request.
 */
export function ProjectWikiImport({
  transport,
  projectId,
  ready,
  onWritten,
  onKeep,
}: {
  transport: Transport;
  projectId: string;
  /** Whether the project's wiki is in place; until then the import is described but cannot be opened. */
  ready: boolean;
  /** Notes were written: the cards are read once more. */
  onWritten: () => void;
  /** A run started here (true), or this section went away (false): the page is kept, hidden, while the person looks elsewhere. */
  onKeep?: (keep: boolean) => void;
}) {
  const { t, loose } = useI18n();
  const ids = useId();
  const titleId = `${ids}-title`;
  const bodyId = `${ids}-body`;
  const [open, setOpen] = useState(false);
  const [stage, setStage] = useState<Stage>({ kind: "idle" });
  const [folder, setFolder] = useState("");
  const [selected, setSelected] = useState<readonly string[]>([]);
  const [options, setOptions] = useState<Options | null>(null);
  const [agent, setAgent] = useState<AgentId | null>(null);
  const [busy, setBusy] = useState<Busy | null>(null);
  const [problem, setProblem] = useState<Problem | null>(null);
  /** Counts requests: an answer to anything but the newest one, or after the project changed, is dropped. */
  const seq = useRef(0);
  /** Counts integration runs: events of any run but the newest live one are dropped. */
  const runSeq = useRef(0);
  /** The live run: its task id once known, and whether a stop was asked for before the id came back. */
  const active = useRef<{ ticket: number; id: string | null; stop: boolean } | null>(null);
  const focusNext = useRef<string | null>(null);
  const keep = useRef(onKeep);
  useEffect(() => {
    keep.current = onKeep;
  });

  // Leaving (another project or another page) drops every late answer and asks this section's live run to stop,
  // so nothing keeps writing out of sight and nothing of it is shown elsewhere.
  useEffect(
    () => () => {
      seq.current += 1;
      runSeq.current += 1;
      const run = active.current;
      active.current = null;
      if (run?.id) void transport.taskCancel(run.id).catch(() => undefined);
      keep.current?.(false);
    },
    [transport, projectId],
  );

  // A step that replaces the view moves keyboard focus to the new view's heading.
  useEffect(() => {
    const target = focusNext.current;
    if (!target) return;
    focusNext.current = null;
    // A view that changed while the page is hidden takes no focus; nothing visible should lose it.
    const node = document.getElementById(target);
    if (node && !node.closest("[hidden]")) node.focus();
  });

  async function send<A extends Action>(input: Extract<WikiImportInput, { action: A }>, kind: Busy, retry: Problem["retry"]): Promise<ReplyOf<A> | null> {
    const mine = ++seq.current;
    setBusy(kind);
    setProblem(null);
    try {
      const reply = await transport.projectWikiImport({ project_id: projectId, input });
      if (mine !== seq.current) return null;
      setBusy(null);
      if (reply.project_id !== projectId || reply.action !== input.action) {
        setProblem({ error: mismatch, message: "The answer was for another project or plan, so it was not used.", retry });
        return null;
      }
      return reply as ReplyOf<A>;
    } catch (raw) {
      if (mine !== seq.current) return null;
      setBusy(null);
      setProblem({ error: toErrorDto(raw), message: kind === "options" ? "The agent options could not be read." : undefined, retry });
      return null;
    }
  }

  const scan = async (scope: string) => {
    const value = scope.trim();
    const reply = await send({ action: "scan", folder: value === "" ? null : value }, "scan", "scan");
    if (!reply) return;
    const { project_id: _project, ...found } = reply;
    // A complete list starts with every document chosen; a partial one chooses nothing, so it is never taken for the whole.
    setSelected(found.truncated ? [] : found.paths);
    setStage({ kind: "scanned", scan: found });
  };

  const readOptions = async () => {
    const reply = await send({ action: "options" }, "options", "options");
    if (!reply) return;
    const { project_id: _project, ...found } = reply;
    setOptions(found);
    // A choice that is still runnable stays; a single runnable agent is the choice.
    setAgent((now) => (now && found.agents.some((row) => row.id === now) ? now : found.agents.length === 1 ? found.agents[0]!.id : null));
  };

  const integrate = (scanReply: WikiImportScanReply, paths: readonly string[]) => {
    setStage({ kind: "choose", scan: scanReply, paths });
    setOptions(null);
    focusNext.current = `${ids}-choice`;
    void readOptions();
  };

  const toggle = () => {
    if (stage.kind === "running") return;
    if (open) {
      seq.current += 1;
      setOpen(false);
      setBusy(null);
      setProblem(null);
      setStage({ kind: "idle" });
      setSelected([]);
      setOptions(null);
      return;
    }
    setOpen(true);
    void scan(folder);
  };

  const backToSelection = (scanReply: WikiImportScanReply, paths: readonly string[]) => {
    seq.current += 1;
    setBusy(null);
    setProblem(null);
    setSelected(paths);
    setStage({ kind: "scanned", scan: scanReply });
    focusNext.current = `${ids}-selection`;
  };

  const cancel = async (id: string, ticket: number) => {
    try {
      await transport.taskCancel(id);
    } catch (raw) {
      if (ticket !== runSeq.current) return;
      if (active.current) active.current.stop = false;
      setStage((now) => (now.kind === "running" ? { ...now, stopping: false } : now));
      setProblem({ error: toErrorDto(raw), message: "The stop request did not go through.", retry: null });
    }
  };

  const start = async (scanReply: WikiImportScanReply, paths: readonly string[], chosen: RunAgent, jev: WikiImportJev) => {
    const ticket = ++runSeq.current;
    seq.current += 1;
    active.current = { ticket, id: null, stop: false };
    let settled = false;
    setBusy(null);
    setProblem(null);
    setStage({ kind: "running", scan: scanReply, paths, agent: chosen, jev, taskId: null, progress: null, stopping: false });
    focusNext.current = `${ids}-progress`;
    keep.current?.(true);
    const end = () => {
      settled = true;
      runSeq.current += 1;
      active.current = null;
    };
    // A run that did not finish goes back to the choice with the same documents and agent chosen.
    const back = (next: Problem) => {
      end();
      setStage({ kind: "choose", scan: scanReply, paths });
      setProblem(next);
      focusNext.current = `${ids}-choice`;
    };
    const onEvent = (event: TaskEvent<WikiImportRunDto>) => {
      if (settled || ticket !== runSeq.current) return;
      switch (event.event) {
        case "progress":
          setStage((now) => (now.kind === "running" ? { ...now, progress: event.data } : now));
          return;
        case "done": {
          const result = event.data;
          if (result.project_id !== projectId) {
            back({ error: wrongResult, message: "The result was for another project, so it is not shown. Your selection is kept.", retry: null });
            return;
          }
          end();
          setStage({ kind: "done", scan: scanReply, paths, result });
          focusNext.current = `${ids}-result`;
          if (result.changed) onWritten();
          return;
        }
        case "failed":
          back({ error: event.data, message: "The integration did not finish. Your selection is kept.", retry: null });
          return;
        case "cancelled":
          back({ error: null, message: "The integration was stopped. Your selection is kept.", retry: null });
      }
    };
    try {
      const id = await transport.startProjectWikiImport(
        { project_id: projectId, input: { folder: scanReply.folder, paths: [...paths], agent: chosen.id, approved: true, jev } },
        onEvent,
      );
      if (settled) return;
      if (ticket !== runSeq.current || active.current?.ticket !== ticket) {
        // The section went away before the task id came back: stop the run it started.
        void transport.taskCancel(id).catch(() => undefined);
        return;
      }
      active.current.id = id;
      setStage((now) => (now.kind === "running" ? { ...now, taskId: id } : now));
      if (active.current.stop) void cancel(id, ticket);
    } catch (raw) {
      if (settled || ticket !== runSeq.current) return;
      back({ error: toErrorDto(raw), message: "The integration did not start. Your selection is kept.", retry: null });
    }
  };

  const stop = () => {
    const run = active.current;
    if (!run || run.stop) return;
    run.stop = true;
    setProblem(null);
    setStage((now) => (now.kind === "running" ? { ...now, stopping: true } : now));
    if (run.id) void cancel(run.id, run.ticket);
  };

  const shown = open && ready;
  const isBusy = busy !== null;
  const running = stage.kind === "running";
  const status = running ? phaseLabel(stage.progress, t) : busy ? t(BUSY[busy]) : "";

  return (
    <section className="wiki-import" aria-labelledby={titleId} data-wiki-import={ready ? (shown ? stage.kind : "closed") : "unavailable"}>
      <div className="wiki-import-head">
        <h2 id={titleId}>{t("Import existing documents")}</h2>
        {ready ? (
          <button
            type="button"
            aria-expanded={shown}
            aria-controls={bodyId}
            aria-disabled={running ? true : undefined}
            onClick={toggle}
            data-wiki-import-toggle
          >
            {shown ? t("Close Import") : t("Find Documents")}
          </button>
        ) : null}
      </div>
      <p className="muted">
        {ready
          ? t("Optional: an agent organizes project documents into wiki notes that link to each original.")
          : t("Available once the wiki is ready.")}
      </p>
      {shown ? (
        <div id={bodyId} className="wiki-import-body">
          <p className="visually-hidden" role="status">
            {status}
          </p>
          {busy ? (
            <p className="muted" aria-hidden="true">
              {t(BUSY[busy])}
            </p>
          ) : null}
          {stage.kind === "scanned" ? (
            <Selection
              ids={ids}
              scan={stage.scan}
              folder={folder}
              selected={selected}
              busy={isBusy}
              onFolder={setFolder}
              onScan={(event) => {
                event.preventDefault();
                if (!isBusy) void scan(folder);
              }}
              onSelect={setSelected}
              onIntegrate={() => {
                if (!isBusy && selected.length > 0) integrate(stage.scan, selected);
              }}
            />
          ) : stage.kind === "choose" ? (
            <Choice
              ids={ids}
              scan={stage.scan}
              count={stage.paths.length}
              options={options}
              agent={agent}
              busy={isBusy}
              onAgent={setAgent}
              onCheckAgain={() => {
                if (!isBusy) void readOptions();
              }}
              onStart={(chosen) => {
                if (!isBusy && options) void start(stage.scan, stage.paths, chosen, options.jev);
              }}
              onBack={() => backToSelection(stage.scan, stage.paths)}
            />
          ) : stage.kind === "running" ? (
            <div className="wiki-import-progress" data-phase={stage.progress?.phase ?? "starting"}>
              <h3 id={`${ids}-progress`} tabIndex={-1}>
                {phaseLabel(stage.progress, t)}
              </h3>
              <p className="wiki-import-observed" data-import-observed>
                {observed(stage.progress, t)}
              </p>
              {stage.progress && stage.progress.total !== null ? (
                <progress max={Math.max(stage.progress.total, 1)} value={Math.min(stage.progress.done, stage.progress.total)} aria-label={phaseLabel(stage.progress, t)} />
              ) : (
                <progress aria-label={phaseLabel(stage.progress, t)} />
              )}
              <ul className="wiki-import-facts">
                <li>{t("Documents: {count}", { count: stage.paths.length })}</li>
                <li>
                  {t("Agent:")} <span translate="no">{stage.agent.name}</span>
                </li>
                <li>{t(stage.jev === "ready" ? "Jev: taking part" : "Jev: not taking part")}</li>
              </ul>
              <p className="muted">{t("The integration runs in the background. Stopping keeps your selection.")}</p>
              <div className="tool-settings-actions">
                <button type="button" aria-disabled={stage.stopping} onClick={stop} data-import-stop>
                  {stage.stopping ? t("Stopping…") : t("Stop")}
                </button>
              </div>
            </div>
          ) : stage.kind === "done" ? (
            <Result
              ids={ids}
              result={stage.result}
              excluded={stage.scan.paths.filter((path) => !stage.paths.includes(path))}
              busy={isBusy}
              onAgain={() => {
                if (!isBusy) void scan(stage.scan.folder ?? "");
              }}
            />
          ) : null}
          {problem ? (
            <div className="error-box wiki-import-problem" role="alert">
              <p>
                {problem.message ? <strong>{t(problem.message)}</strong> : null}
                {problem.error ? (
                  <>
                    {" "}
                    <span translate="no">{problem.error.code}</span>: <CoreText text={problem.error.message} />
                    {problem.error.hint ? <span> {loose(problem.error.hint)}</span> : null}
                  </>
                ) : null}
              </p>
              {problem.retry ? (
                <div className="tool-settings-actions">
                  <button
                    type="button"
                    aria-disabled={isBusy}
                    onClick={() => {
                      if (isBusy) return;
                      if (problem.retry === "scan") void scan(folder);
                      else void readOptions();
                    }}
                  >
                    {problem.retry === "scan" ? t("Find Again") : t("Check Again")}
                  </button>
                </div>
              ) : null}
            </div>
          ) : null}
        </div>
      ) : null}
    </section>
  );
}

function Selection({
  ids,
  scan,
  folder,
  selected,
  busy,
  onFolder,
  onScan,
  onSelect,
  onIntegrate,
}: {
  ids: string;
  scan: WikiImportScanReply;
  folder: string;
  selected: readonly string[];
  busy: boolean;
  onFolder: (value: string) => void;
  onScan: (event: FormEvent<HTMLFormElement>) => void;
  onSelect: (paths: readonly string[]) => void;
  onIntegrate: () => void;
}) {
  const { t } = useI18n();
  const chosen = new Set(selected);
  const count = scan.paths.length;
  const all = count > 0 && selected.length === count;
  const flip = (path: string, on: boolean) => {
    // Kept in list order, so the run reads the same however it was picked.
    if (on) onSelect(scan.paths.filter((item) => item === path || chosen.has(item)));
    else onSelect(selected.filter((item) => item !== path));
  };
  return (
    <div className="wiki-import-selection">
      <form className="wiki-import-scope" onSubmit={onScan}>
        <label htmlFor={`${ids}-folder`}>{t("Folder in the project (optional)")}</label>
        <input
          id={`${ids}-folder`}
          type="text"
          value={folder}
          spellCheck={false}
          autoComplete="off"
          translate="no"
          onChange={(event) => onFolder(event.currentTarget.value)}
        />
        <button type="submit" aria-disabled={busy}>
          {t("Find Again")}
        </button>
      </form>
      <h3 id={`${ids}-selection`} tabIndex={-1}>
        {scan.truncated ? t("Documents shown: {count}", { count }) : t("Documents found: {count}", { count })}{" "}
        <span className="muted">
          ({scan.folder ? <code translate="no">{scan.folder}</code> : t("whole project")}
          {scan.truncated ? `, ${t("partial list")}` : ""})
        </span>
      </h3>
      {scan.truncated ? (
        <p className="notice" data-import-partial>
          {t("The search stopped early, so this list is only part of this folder. Nothing is selected. Select from the documents shown, or narrow the folder to see the rest.")}
        </p>
      ) : null}
      {count === 0 ? (
        <p className="muted">{t("No Markdown or text documents were found here. Try another folder.")}</p>
      ) : (
        <>
          <div className="wiki-import-tally">
            <p className="wiki-import-count" data-import-count aria-live="polite">
              {scan.truncated
                ? t("Selected: {count} of {total} shown", { count: selected.length, total: count })
                : t("Selected: {count} of {total}", { count: selected.length, total: count })}
            </p>
            <div className="wiki-import-select">
              <button type="button" aria-disabled={all} onClick={() => (all ? undefined : onSelect(scan.paths))} data-import-select-all>
                {scan.truncated ? t("Select All Shown ({count})", { count }) : t("Select All ({count})", { count })}
              </button>
              <button type="button" aria-disabled={selected.length === 0} onClick={() => (selected.length === 0 ? undefined : onSelect([]))} data-import-clear>
                {t("Clear Selection")}
              </button>
            </div>
          </div>
          <fieldset className="wiki-import-list">
            <legend className="visually-hidden">{t("Documents")}</legend>
            <ul>
              {scan.paths.map((path) => (
                <li key={path}>
                  <label>
                    <input type="checkbox" checked={chosen.has(path)} onChange={(event) => flip(path, event.currentTarget.checked)} />{" "}
                    <code translate="no">{path}</code>
                  </label>
                </li>
              ))}
            </ul>
          </fieldset>
        </>
      )}
      <div className="tool-settings-actions">
        <button type="button" className="tool-save" aria-disabled={busy || selected.length === 0} onClick={onIntegrate} data-import-integrate>
          {t("Integrate Selected ({count})", { count: selected.length })}
        </button>
      </div>
      <p className="muted">{t("Only file names are listed. Nothing is read or sent until you start the integration.")}</p>
    </div>
  );
}

function Choice({
  ids,
  scan,
  count,
  options,
  agent,
  busy,
  onAgent,
  onCheckAgain,
  onStart,
  onBack,
}: {
  ids: string;
  scan: WikiImportScanReply;
  count: number;
  options: Options | null;
  agent: AgentId | null;
  busy: boolean;
  onAgent: (id: AgentId) => void;
  onCheckAgain: () => void;
  onStart: (agent: RunAgent) => void;
  onBack: () => void;
}) {
  const { t } = useI18n();
  const chosen = options?.agents.find((row) => row.id === agent) ?? null;
  const none = options !== null && options.agents.length === 0;
  const canStart = !busy && chosen !== null;
  const confirmId = `${ids}-confirm`;
  return (
    <div className="wiki-import-choice">
      <h3 id={`${ids}-choice`} tabIndex={-1}>
        {t("Choose an agent to integrate with")}
      </h3>
      {none ? (
        <div className="notice" data-import-no-agent>
          <p>
            {rich(t("No agent can run this integration yet. It runs with a signed-in Claude Code or Codex. Install one of them and sign in (run {command} for Claude Code or {codexCommand} for Codex in a terminal), then check again. The agent sidebar shows whether each is installed and signed in."), { command: <code>claude auth login</code>, codexCommand: <code>codex login</code> })}
          </p>
          <div className="tool-settings-actions">
            <button type="button" aria-disabled={busy} onClick={onCheckAgain}>
              {t("Check Again")}
            </button>
          </div>
        </div>
      ) : options ? (
        <fieldset className="wiki-import-agents">
          <legend>{t("Agent")}</legend>
          {options.agents.map((row) => (
            <label key={row.id} className="wiki-import-agent-choice">
              <input type="radio" name={`${ids}-agent-choice`} value={row.id} checked={agent === row.id} onChange={() => onAgent(row.id)} />{" "}
              <span translate="no">{row.name}</span>
            </label>
          ))}
        </fieldset>
      ) : null}
      {options ? (
        <p className="wiki-import-jev" data-import-jev={options.jev}>
          {t(JEV_CHOICE[options.jev])}
        </p>
      ) : null}
      <ul className="wiki-import-facts" data-import-scope>
        <li>
          {t("Scope:")} {scan.folder ? <code translate="no">{scan.folder}</code> : t("whole project")}
          {scan.truncated ? ` (${t("partial list")})` : ""}
        </li>
        <li>{t("Documents: {count}", { count })}</li>
      </ul>
      <p id={confirmId} className="muted" data-import-confirm>
        {chosen && options
          ? `${t("Start Integration sends the text of {count} documents to {agent} in bounded batches for analysis, then saves wiki notes. The original documents are not changed.", { count, agent: chosen.name })}${options.jev === "ready" ? ` ${t("Jev receives only short excerpts and the proposed topic.")}` : ""}`
          : none || !options
            ? ""
            : t("Choose an agent to start.")}
      </p>
      <div className="tool-settings-actions">
        <button
          type="button"
          className="tool-save"
          aria-disabled={!canStart}
          aria-describedby={confirmId}
          onClick={() => {
            if (canStart && chosen) onStart(chosen);
          }}
          data-import-start
        >
          {t("Start Integration")}
        </button>
        <button type="button" onClick={onBack}>
          {t("Back to Selection")}
        </button>
      </div>
    </div>
  );
}

/** A collapsed list of actual paths, shown on request. */
function PathList({ title, paths, kind }: { title: MessageId; paths: readonly string[]; kind: "saved" | "reused" | "not-selected" }) {
  const { t } = useI18n();
  if (paths.length === 0) return null;
  return (
    <>
      <h4>{t(title)}</h4>
      <ul className="wiki-import-facts wiki-import-notes" data-import-list={kind}>
        {paths.map((path) => (
          <li key={path}>
            <code translate="no">{path}</code>
          </li>
        ))}
      </ul>
    </>
  );
}

/**
 * The finished run: how many notes were saved and reused, from core's per-note outcome, and which found documents
 * were not selected. The actual paths stay collapsed until asked for.
 */
function Result({
  ids,
  result,
  excluded,
  busy,
  onAgain,
}: {
  ids: string;
  result: WikiImportRunDto;
  /** Documents the scan found that the person did not select for this run. */
  excluded: readonly string[];
  busy: boolean;
  onAgain: () => void;
}) {
  const { t } = useI18n();
  return (
    <div className="wiki-import-result" data-changed={result.changed ? "" : undefined}>
      <h3 id={`${ids}-result`} tabIndex={-1}>
        {result.changed ? t("Documents integrated: {count}", { count: result.documents }) : t("Documents checked: {count}", { count: result.documents })}
      </h3>
      <p data-import-outcome>
        {t("Wiki notes: {count} — saved {saved}, reused {reused}", { count: result.notes.length, saved: result.saved.length, reused: result.reused.length })}
      </p>
      {!result.changed ? (
        <p>{t("The wiki already had these notes. Nothing new was written.")}</p>
      ) : result.saved.length === 0 ? (
        <p>{t("No wiki note was saved. Only the index was updated.")}</p>
      ) : null}
      {excluded.length > 0 ? <p data-import-excluded-count>{t("Found but not selected: {count}", { count: excluded.length })}</p> : null}
      {result.notes.length > 0 ? (
        <details className="quiet-details" data-import-notes>
          <summary>{t("Show note paths")}</summary>
          <PathList title="Saved notes" paths={result.saved} kind="saved" />
          <PathList title="Reused notes" paths={result.reused} kind="reused" />
        </details>
      ) : null}
      {excluded.length > 0 ? (
        <details className="quiet-details" data-import-excluded>
          <summary>{t("Show documents not selected")}</summary>
          <PathList title="Not selected" paths={excluded} kind="not-selected" />
        </details>
      ) : null}
      <p>
        {t("Index:")} <code translate="no">{result.index_path}</code>
      </p>
      <p data-import-jev-result={result.jev}>{t(JEV_RESULT[result.jev])}</p>
      <p className="muted">{t("The original documents were not changed.")}</p>
      <div className="tool-settings-actions">
        <button type="button" className="tool-save" aria-disabled={busy} onClick={onAgain}>
          {t("Integrate More Documents")}
        </button>
      </div>
    </div>
  );
}
