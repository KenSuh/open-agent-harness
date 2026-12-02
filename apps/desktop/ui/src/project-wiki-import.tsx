// 한국어: 기존 문서 통합 — 위키가 준비된 뒤 프로젝트 안 Markdown·텍스트 문서의 이름만 찾고, 고른 묶음은 미리 보기를 누를 때만 읽으며, 적용을 눌러야 원문 출처를 남긴 위키 노트를 쓴다. 에이전트 정리는 글 요청만 만들고 아무것도 보내거나 실행하지 않는다.
import { useEffect, useId, useRef, useState, type FormEvent } from "react";
import type {
  AgentId,
  AgentStatusDto,
  ErrorDto,
  ProjectWikiDto,
  WikiImportApplyReply,
  WikiImportInput,
  WikiImportPlanReply,
  WikiImportReply,
  WikiImportRow,
  WikiImportScanReply,
} from "./contract";
import { CoreText, useI18n, type MessageId } from "./i18n";
import { toErrorDto, type Transport } from "./transport/types";

type Action = WikiImportInput["action"];
type ReplyOf<A extends Action> = Extract<WikiImportReply, { action: A }>;

/** A preview of one batch: exactly the paths and draft it was made from, and the local preview an agent request names. */
interface Preview {
  readonly scan: WikiImportScanReply;
  readonly plan: WikiImportPlanReply;
  readonly paths: readonly string[];
  readonly draft: string | null;
  /** The preview made without a draft for these paths; an agent request is prepared against it. */
  readonly local: WikiImportPlanReply;
}

type Stage =
  | { readonly kind: "idle" }
  | { readonly kind: "scanned"; readonly scan: WikiImportScanReply }
  | ({ readonly kind: "preview" } & Preview)
  | { readonly kind: "applied"; readonly scan: WikiImportScanReply; readonly result: WikiImportApplyReply };

type Busy = "scan" | "plan" | "agent" | "apply";

/** What went wrong with the last request, and which way out fits it. */
interface Problem {
  readonly error: ErrorDto;
  readonly message?: MessageId;
  readonly retry: "scan" | "preview" | "draft" | null;
}

const BUSY: Record<Busy, MessageId> = {
  scan: "Finding documents…",
  plan: "Reading the selected documents on this computer…",
  agent: "Preparing the request text…",
  apply: "Writing the wiki note…",
};

/** Codes that mean the documents, the wiki or the plan changed after the preview was made. */
const STALE = new Set(["OAH_PLAN_STALE", "OAH_CONFIG_CHANGED", "OAH_WIKI_IMPORT_STALE"]);

const mismatch: ErrorDto = {
  code: "UI_PROJECT_CHANGED",
  message: "The answer was for another project or plan, so it was not used.",
  hint: null,
};

/** Rows grouped by topic, in the order each topic first appears. */
function groupsOf(rows: readonly WikiImportRow[]): [string, WikiImportRow[]][] {
  const groups = new Map<string, WikiImportRow[]>();
  for (const row of rows) {
    const list = groups.get(row.topic);
    if (list) list.push(row);
    else groups.set(row.topic, [row]);
  }
  return Array.from(groups);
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
 * Project Tools' optional existing-document import. Nothing is read until the person opens it (file names only),
 * a batch's text is read only on Preview, and only Apply after that preview writes: one new wiki note and its index
 * entry. Every answer must be for this project and for the newest request; anything else is dropped.
 */
export function ProjectWikiImport({
  transport,
  projectId,
  ready,
  onWritten,
}: {
  transport: Transport;
  projectId: string;
  /** Whether the project's wiki is in place; until then the import is described but cannot be opened. */
  ready: boolean;
  /** A note was written: the cards are read once more. */
  onWritten: () => void;
}) {
  const { t, loose } = useI18n();
  const ids = useId();
  const titleId = `${ids}-title`;
  const bodyId = `${ids}-body`;
  const [open, setOpen] = useState(false);
  const [stage, setStage] = useState<Stage>({ kind: "idle" });
  const [folder, setFolder] = useState("");
  const [selected, setSelected] = useState<readonly string[]>([]);
  const [busy, setBusy] = useState<Busy | null>(null);
  const [problem, setProblem] = useState<Problem | null>(null);
  /** Counts requests: an answer to anything but the newest one, or after the project changed, is dropped. */
  const seq = useRef(0);
  const focusNext = useRef<string | null>(null);

  // The agent hand-off, behind its own disclosure.
  const [agentOpen, setAgentOpen] = useState(false);
  const [agents, setAgents] = useState<readonly AgentStatusDto[] | null>(null);
  const [agentsError, setAgentsError] = useState<ErrorDto | null>(null);
  const [agent, setAgent] = useState<AgentId | null>(null);
  const [consent, setConsent] = useState(false);
  const [request, setRequest] = useState<{ planId: string; agent: AgentId; prompt: string } | null>(null);
  const [draftText, setDraftText] = useState("");
  const [copyNote, setCopyNote] = useState<MessageId | null>(null);

  useEffect(
    () => () => {
      seq.current += 1;
    },
    [projectId],
  );

  // A step that replaces the view moves keyboard focus to the new view's heading.
  useEffect(() => {
    const target = focusNext.current;
    if (!target) return;
    focusNext.current = null;
    document.getElementById(target)?.focus();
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
      const error = toErrorDto(raw);
      if (STALE.has(error.code)) {
        setProblem({ error, message: "The documents or the wiki changed after the preview. Preview again to see them as they are now.", retry: "preview" });
      } else if (retry === "draft") {
        setProblem({ error, message: "The pasted draft could not be used. Your selection is kept.", retry });
      } else {
        setProblem({ error, retry });
      }
      return null;
    }
  }

  const resetAgent = () => {
    setRequest(null);
    setDraftText("");
    setCopyNote(null);
    setConsent(false);
  };

  const scan = async (scope: string) => {
    const value = scope.trim();
    const reply = await send({ action: "scan", folder: value === "" ? null : value }, "scan", "scan");
    if (!reply) return;
    const { project_id: _project, ...found } = reply;
    // A partial or long list preselects nothing; a short complete one starts with every document chosen.
    setSelected(found.truncated || found.needs_selection ? [] : found.paths.slice(0, found.batch_limit));
    setStage({ kind: "scanned", scan: found });
    resetAgent();
  };

  const toggle = () => {
    if (busy === "apply") return;
    if (open) {
      seq.current += 1;
      setOpen(false);
      setBusy(null);
      setProblem(null);
      setStage({ kind: "idle" });
      setSelected([]);
      setAgentOpen(false);
      resetAgent();
      return;
    }
    setOpen(true);
    void scan(folder);
  };

  const preview = async (scanReply: WikiImportScanReply, paths: readonly string[], draft: string | null, local: WikiImportPlanReply | null) => {
    const reply = await send(
      { action: "plan", folder: scanReply.folder, paths: [...paths], draft },
      "plan",
      draft === null ? "preview" : "draft",
    );
    if (!reply) return;
    const { project_id: _project, ...plan } = reply;
    setStage({ kind: "preview", scan: scanReply, plan, paths, draft, local: draft === null ? plan : (local ?? plan) });
    focusNext.current = `${ids}-preview`;
  };

  const apply = async (shown: Preview) => {
    const reply = await send(
      {
        action: "apply",
        folder: shown.scan.folder,
        paths: [...shown.paths],
        draft: shown.draft,
        plan_id: shown.plan.plan_id,
        approved: true,
      },
      "apply",
      null,
    );
    if (!reply) return;
    const { project_id: _project, ...result } = reply;
    setStage({ kind: "applied", scan: shown.scan, result });
    setAgentOpen(false);
    resetAgent();
    focusNext.current = `${ids}-result`;
    if (result.changed) onWritten();
  };

  const backToSelection = (scanReply: WikiImportScanReply, paths: readonly string[]) => {
    seq.current += 1;
    setBusy(null);
    setProblem(null);
    setSelected(paths);
    setStage({ kind: "scanned", scan: scanReply });
    setAgentOpen(false);
    resetAgent();
    focusNext.current = `${ids}-selection`;
  };

  const openAgents = async () => {
    const next = !agentOpen;
    setAgentOpen(next);
    if (!next || agents !== null) return;
    const mine = seq.current;
    try {
      const roster = await transport.agentsList();
      if (mine !== seq.current) return;
      setAgents(roster);
      setAgentsError(null);
    } catch (raw) {
      if (mine !== seq.current) return;
      setAgentsError(toErrorDto(raw));
    }
  };

  const prepareRequest = async (shown: Preview) => {
    if (!agent || !consent) return;
    const reply = await send(
      { action: "agent-request", folder: shown.scan.folder, paths: [...shown.paths], plan_id: shown.local.plan_id, agent, approved: true },
      "agent",
      null,
    );
    if (!reply) return;
    setRequest({ planId: shown.local.plan_id, agent: reply.agent, prompt: reply.prompt });
    setCopyNote(null);
  };

  const copyRequest = async (text: string) => {
    try {
      if (!navigator.clipboard?.writeText) throw new Error("no clipboard");
      await navigator.clipboard.writeText(text);
      setCopyNote("Request copied. Submit it in the agent, then paste its JSON answer below.");
    } catch {
      setCopyNote("Copying is not available here. Select the request text and copy it yourself.");
    }
  };

  const shown = open && ready;
  const isBusy = busy !== null;

  return (
    <section className="wiki-import" aria-labelledby={titleId} data-wiki-import={ready ? (shown ? stage.kind : "closed") : "unavailable"}>
      <div className="wiki-import-head">
        <h2 id={titleId}>{t("Import existing documents")}</h2>
        {ready ? (
          <button
            type="button"
            aria-expanded={shown}
            aria-controls={bodyId}
            aria-disabled={busy === "apply" ? true : undefined}
            onClick={toggle}
            data-wiki-import-toggle
          >
            {shown ? t("Close Import") : t("Find Documents")}
          </button>
        ) : null}
      </div>
      <p className="muted">
        {ready
          ? t("Optional: gather documents into one wiki note that links to each original.")
          : t("Available once the wiki is ready.")}
      </p>
      {shown ? (
        <div id={bodyId} className="wiki-import-body">
          <p className="visually-hidden" role="status">
            {busy ? t(BUSY[busy]) : ""}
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
              onPreview={() => {
                if (!isBusy && selected.length > 0) void preview(stage.scan, selected, null, null);
              }}
            />
          ) : stage.kind === "preview" ? (
            <>
              <PreviewView
                ids={ids}
                preview={stage}
                busy={isBusy}
                onApply={() => {
                  if (!isBusy) void apply(stage);
                }}
                onBack={() => backToSelection(stage.scan, stage.paths)}
                onLocal={() => {
                  if (!isBusy) void preview(stage.scan, stage.paths, null, null);
                }}
              />
              <div className="wiki-import-agent">
                <button
                  type="button"
                  className="wiki-import-disclosure"
                  aria-expanded={agentOpen}
                  aria-controls={`${ids}-agent`}
                  onClick={() => void openAgents()}
                >
                  {t("Organize with an agent (optional)")}
                </button>
                {agentOpen ? (
                  <div id={`${ids}-agent`} className="wiki-import-agent-body">
                    <p className="muted">
                      {t("Copy a request with short excerpts into an agent you use, then paste its JSON answer here. OAH sends nothing and starts no agent.")}
                    </p>
                    {agentsError ? (
                      <p className="status-error" role="alert">
                        {t("The agent list could not be read.")} <span translate="no">{agentsError.code}</span>: <CoreText text={agentsError.message} />
                      </p>
                    ) : agents === null ? (
                      <p className="muted">{t("Looking for signed-in agents…")}</p>
                    ) : (
                      <AgentHandoff
                        ids={ids}
                        agents={agents.filter((row) => row.installed && row.sign_in === "signed-in")}
                        agent={agent}
                        consent={consent}
                        count={stage.paths.length}
                        busy={isBusy}
                        request={request && request.planId === stage.local.plan_id && request.agent === agent ? request.prompt : null}
                        draftText={draftText}
                        copyNote={copyNote}
                        onAgent={(id) => {
                          setAgent(id);
                          setConsent(false);
                          setCopyNote(null);
                        }}
                        onConsent={setConsent}
                        onPrepare={() => {
                          if (!isBusy) void prepareRequest(stage);
                        }}
                        onCopy={(text) => void copyRequest(text)}
                        onDraft={setDraftText}
                        onPreviewDraft={() => {
                          if (!isBusy && draftText.trim() !== "") void preview(stage.scan, stage.paths, draftText, stage.local);
                        }}
                      />
                    )}
                  </div>
                ) : null}
              </div>
            </>
          ) : stage.kind === "applied" ? (
            <div className="wiki-import-result" data-changed={stage.result.changed ? "" : undefined}>
              <h3 id={`${ids}-result`} tabIndex={-1}>
                {stage.result.changed ? t("Added to the wiki") : t("Already in the wiki")}
              </h3>
              <p>
                {stage.result.changed
                  ? t("The note is listed in the wiki index.")
                  : t("This note already holds these documents. Nothing was written.")}
              </p>
              <ul className="wiki-import-facts">
                <li>
                  {t("Note:")} <code translate="no">{stage.result.note_path}</code>
                </li>
                <li>
                  {t("Index:")} <code translate="no">{stage.result.index_path}</code>
                </li>
                <li>{t("Original documents: {count}", { count: stage.result.count })}</li>
              </ul>
              <p className="muted">{t("The original documents were not changed.")}</p>
              <div className="tool-settings-actions">
                <button type="button" className="tool-save" aria-disabled={isBusy} onClick={() => {
                  if (!isBusy) void scan(stage.scan.folder ?? "");
                }}>
                  {t("Import Another Batch")}
                </button>
              </div>
            </div>
          ) : null}
          {problem ? (
            <div className="error-box wiki-import-problem" role="alert">
              <p>
                {problem.message ? <strong>{t(problem.message)}</strong> : null}{" "}
                <span translate="no">{problem.error.code}</span>: <CoreText text={problem.error.message} />
                {problem.error.hint ? <span> {loose(problem.error.hint)}</span> : null}
              </p>
              <ProblemActions
                problem={problem}
                stage={stage}
                busy={isBusy}
                onScan={() => void scan(folder)}
                onPreview={(shownPreview) => {
                  // The old draft and request were made from the earlier sources: the same paths are read locally again and
                  // the hand-off starts over, so a person can ask the agent again if they want.
                  resetAgent();
                  void preview(shownPreview.scan, shownPreview.paths, null, null);
                }}
                onDraftAgain={(shownPreview) => void preview(shownPreview.scan, shownPreview.paths, draftText, shownPreview.local)}
                onLocal={(shownPreview) => void preview(shownPreview.scan, shownPreview.paths, null, null)}
              />
            </div>
          ) : null}
        </div>
      ) : null}
    </section>
  );
}

/** The ways out of a problem: find again, preview the same documents locally again, or for a draft, try it again or organize locally. */
function ProblemActions({
  problem,
  stage,
  busy,
  onScan,
  onPreview,
  onDraftAgain,
  onLocal,
}: {
  problem: Problem;
  stage: Stage;
  busy: boolean;
  onScan: () => void;
  onPreview: (preview: Preview) => void;
  onDraftAgain: (preview: Preview) => void;
  onLocal: (preview: Preview) => void;
}) {
  const { t } = useI18n();
  const guard = (run: () => void) => () => {
    if (!busy) run();
  };
  if (problem.retry === "scan") {
    return (
      <div className="tool-settings-actions">
        <button type="button" aria-disabled={busy} onClick={guard(onScan)}>
          {t("Find Again")}
        </button>
      </div>
    );
  }
  if (stage.kind !== "preview") return null;
  if (problem.retry === "preview") {
    return (
      <div className="tool-settings-actions">
        <button type="button" className="tool-save" aria-disabled={busy} onClick={guard(() => onPreview(stage))}>
          {t("Preview Again")}
        </button>
      </div>
    );
  }
  if (problem.retry === "draft") {
    return (
      <div className="tool-settings-actions">
        <button type="button" aria-disabled={busy} onClick={guard(() => onDraftAgain(stage))}>
          {t("Try the Draft Again")}
        </button>
        <button type="button" aria-disabled={busy} onClick={guard(() => onLocal(stage))}>
          {t("Use Local Organization")}
        </button>
      </div>
    );
  }
  return null;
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
  onPreview,
}: {
  ids: string;
  scan: WikiImportScanReply;
  folder: string;
  selected: readonly string[];
  busy: boolean;
  onFolder: (value: string) => void;
  onScan: (event: FormEvent<HTMLFormElement>) => void;
  onSelect: (paths: readonly string[]) => void;
  onPreview: () => void;
}) {
  const { t } = useI18n();
  const chosen = new Set(selected);
  const limit = scan.batch_limit;
  const full = selected.length >= limit;
  const count = scan.paths.length;
  const flip = (path: string, on: boolean) => {
    if (on) {
      if (chosen.has(path) || full) return;
      // Kept in list order, so the batch reads the same however it was picked.
      onSelect(scan.paths.filter((item) => item === path || chosen.has(item)));
    } else {
      onSelect(selected.filter((item) => item !== path));
    }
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
        {scan.folder ? (
          <>
            {t("Documents found: {count}", { count })} <span className="muted">(<code translate="no">{scan.folder}</code>)</span>
          </>
        ) : (
          <>
            {t("Documents found: {count}", { count })} <span className="muted">({t("whole project")})</span>
          </>
        )}
      </h3>
      {scan.truncated ? (
        <p className="notice" data-import-partial>
          {t("The search stopped early, so this list is only part of this folder. Nothing is selected. Choose documents for one batch, or narrow the folder to see the rest.")}
        </p>
      ) : scan.needs_selection ? (
        <p className="muted" data-import-choose>
          {t("Choose the documents for one batch.")}
        </p>
      ) : null}
      {count === 0 ? (
        <p className="muted">{t("No Markdown or text documents were found here. Try another folder.")}</p>
      ) : (
        <fieldset className="wiki-import-list">
          <legend className="visually-hidden">{t("Documents")}</legend>
          <ul>
            {scan.paths.map((path) => {
              const on = chosen.has(path);
              return (
                <li key={path}>
                  <label>
                    <input type="checkbox" checked={on} disabled={!on && full} onChange={(event) => flip(path, event.currentTarget.checked)} />{" "}
                    <code translate="no">{path}</code>
                  </label>
                </li>
              );
            })}
          </ul>
        </fieldset>
      )}
      <p className="wiki-import-count" data-import-count aria-live="polite">
        {t("Selected: {count} of up to {limit}", { count: selected.length, limit })}
        {full ? ` ${t("The batch is full. Clear a document to choose another.")}` : ""}
      </p>
      <div className="tool-settings-actions">
        <button type="button" className="tool-save" aria-disabled={busy || selected.length === 0} onClick={onPreview}>
          {t("Preview Selected ({count})", { count: selected.length })}
        </button>
        {selected.length > 0 ? (
          <button type="button" onClick={() => onSelect([])}>
            {t("Clear Selection")}
          </button>
        ) : null}
      </div>
      <p className="muted">{t("Preview reads the text of the selected documents on this computer. Nothing is written until you apply.")}</p>
    </div>
  );
}

function PreviewView({
  ids,
  preview,
  busy,
  onApply,
  onBack,
  onLocal,
}: {
  ids: string;
  preview: Preview;
  busy: boolean;
  onApply: () => void;
  onBack: () => void;
  onLocal: () => void;
}) {
  const { t } = useI18n();
  const { plan, draft } = preview;
  const groups = groupsOf(plan.rows);
  return (
    <div className="wiki-import-preview" data-draft={draft === null ? undefined : ""}>
      <h3 id={`${ids}-preview`} tabIndex={-1}>
        {t("Preview before applying")}
      </h3>
      <p data-import-summary>{t("Documents: {count} · Topics: {topics}", { count: plan.rows.length, topics: groups.length })}</p>
      <p className="muted">
        {draft === null ? t("Organized locally on this computer.") : t("Organized from the agent's pasted draft, checked by OAH.")}
      </p>
      <ul className="wiki-import-facts">
        <li>
          {plan.already_imported ? t("Already in the wiki:") : t("New note:")} <code translate="no">{plan.note_path}</code>
        </li>
        <li>
          {t("Listed in:")} <code translate="no">{plan.index_path}</code>
        </li>
      </ul>
      {plan.already_imported ? (
        <p className="notice">{t("This batch is already in the wiki. Applying again writes nothing.")}</p>
      ) : null}
      <div className="wiki-import-groups">
        {groups.map(([topic, rows]) => (
          <section key={topic} className="wiki-import-group">
            <h4>{topic}</h4>
            <ul>
              {rows.map((row) => (
                <li key={row.path}>
                  <strong>{row.title}</strong> <code translate="no">{row.path}</code>
                  {row.summary ? <p className="muted">{row.summary}</p> : null}
                </li>
              ))}
            </ul>
          </section>
        ))}
      </div>
      <p className="muted">{t("Apply writes only the new note and its index entry. The original documents stay as they are.")}</p>
      <div className="tool-settings-actions">
        <button type="button" className="tool-save" aria-disabled={busy} onClick={onApply} data-import-apply>
          {plan.already_imported ? t("Confirm Without Changes") : t("Apply to the Wiki")}
        </button>
        <button type="button" aria-disabled={busy} onClick={onBack}>
          {t("Back to Selection")}
        </button>
        {draft !== null ? (
          <button type="button" aria-disabled={busy} onClick={onLocal}>
            {t("Use Local Organization")}
          </button>
        ) : null}
      </div>
    </div>
  );
}

function AgentHandoff({
  ids,
  agents,
  agent,
  consent,
  count,
  busy,
  request,
  draftText,
  copyNote,
  onAgent,
  onConsent,
  onPrepare,
  onCopy,
  onDraft,
  onPreviewDraft,
}: {
  ids: string;
  agents: readonly AgentStatusDto[];
  agent: AgentId | null;
  consent: boolean;
  count: number;
  busy: boolean;
  request: string | null;
  draftText: string;
  copyNote: MessageId | null;
  onAgent: (id: AgentId) => void;
  onConsent: (on: boolean) => void;
  onPrepare: () => void;
  onCopy: (text: string) => void;
  onDraft: (text: string) => void;
  onPreviewDraft: () => void;
}) {
  const { t } = useI18n();
  if (agents.length === 0) {
    return <p className="muted">{t("No installed agent is signed in. Local organization works without one.")}</p>;
  }
  const chosen = agents.find((row) => row.id === agent) ?? null;
  return (
    <div className="wiki-import-handoff">
      <fieldset>
        <legend>{t("Agent")}</legend>
        {agents.map((row) => (
          <label key={row.id} className="wiki-import-agent-choice">
            <input type="radio" name={`${ids}-agent-choice`} checked={agent === row.id} onChange={() => onAgent(row.id)} />{" "}
            <span translate="no">{row.name}</span>
          </label>
        ))}
      </fieldset>
      {chosen ? (
        <>
          <label className="wiki-import-consent">
            <input type="checkbox" checked={consent} onChange={(event) => onConsent(event.currentTarget.checked)} />{" "}
            {t("Prepare short excerpts of the selected documents ({count}) as text for {agent}.", { count, agent: chosen.name })}
          </label>
          <div className="tool-settings-actions">
            <button type="button" aria-disabled={busy || !consent} onClick={consent ? onPrepare : undefined}>
              {t("Prepare Request")}
            </button>
          </div>
        </>
      ) : null}
      {chosen && request !== null ? (
        <>
          <label htmlFor={`${ids}-request`}>{t("Request for {agent}", { agent: chosen.name })}</label>
          <textarea id={`${ids}-request`} readOnly rows={6} value={request} translate="no" />
          <div className="tool-settings-actions">
            <button type="button" onClick={() => onCopy(request)}>
              {t("Copy Request")}
            </button>
          </div>
          <p className="muted" role="status">
            {copyNote ? t(copyNote) : ""}
          </p>
          <label htmlFor={`${ids}-draft`}>{t("The agent's JSON answer")}</label>
          <textarea
            id={`${ids}-draft`}
            rows={6}
            value={draftText}
            spellCheck={false}
            translate="no"
            onChange={(event) => onDraft(event.currentTarget.value)}
          />
          <div className="tool-settings-actions">
            <button type="button" className="tool-save" aria-disabled={busy || draftText.trim() === ""} onClick={onPreviewDraft}>
              {t("Preview the Draft")}
            </button>
          </div>
        </>
      ) : null}
    </div>
  );
}
