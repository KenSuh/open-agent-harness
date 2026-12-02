// 한국어: Explore 화면 — GitHub 스킬 폴더·저장소·SKILL.md 링크를 읽어 저장소에서는 스킬 폴더를 고르게 하고, 검토 결과(고정 커밋·라이선스·게이트 사유)와 설치 위치(사용자 스킬·프로젝트)·대상 폴더·검토한 출처를 보여 준 뒤 확인을 받아서만 쓴다. 검토 데이터는 전부 텍스트로만 그린다.
import { useEffect, useId, useState, type FormEvent, type ReactNode } from "react";
import type {
  AgentId,
  AgentStatusDto,
  ErrorDto,
  GateReasonDto,
  Progress,
  ProjectDto,
  ProjectSkillEngine,
  ReviewResultDto,
  SkillCandidatesDto,
  SkillDestinationDto,
  SkillScope,
} from "./contract";
import {
  confirmInstall,
  confirmUserInstall,
  isInstallable,
  needsAcknowledgement,
  userWriteKey,
  writeKey,
  type Confirmation,
} from "./confirmation";
import { AGENT_LABELS } from "./agentIdentity";
import { parseSource, shortRef, type GitHubSource, type SourceProblem } from "./githubSource";
import { CoreText, rich, useT, type MessageId, type Translate } from "./i18n";
import { availability, checkCandidates, usePluginAvailability, type PluginAvailabilityStore } from "./pluginAvailability";
import { toErrorDto, type Transport } from "./transport/types";
import type { Operation, SkillConfirmations } from "./useApply";
import type { useReview } from "./useReview";

type Review = ReturnType<typeof useReview>;

/** A sentence of the app in the current language, its values in place; a value is shown as it came and never translated. */
export function placed(t: Translate, id: MessageId, values: Readonly<Record<string, ReactNode>> = {}): ReactNode[] {
  return rich(
    t(id),
    Object.fromEntries(
      Object.entries(values).map(([name, value]) => [
        name,
        typeof value === "string" || typeof value === "number" ? <span translate="no">{value}</span> : value,
      ]),
    ),
  );
}

/** A word core sends from a known set, in the current language; any other word as it came. */
function Word({ word, known }: { word: string; known: Readonly<Record<string, MessageId>> }) {
  const t = useT();
  const id = Object.hasOwn(known, word) ? known[word] : undefined;
  return id ? <>{t(id)}</> : <span translate="no">{word}</span>;
}

const DECISION: Readonly<Record<string, MessageId>> = { pass: "pass", warn: "warn", block: "block" };
const RECORD_STATUS: Readonly<Record<string, MessageId>> = { reviewed: "reviewed", rejected: "rejected" };
const ELIGIBILITY: Readonly<Record<string, MessageId>> = {
  eligible: "eligible",
  "eligible-by-choice": "eligible-by-choice",
  excluded: "excluded",
  unknown: "unknown",
};

export function Reason({ reason }: { reason: GateReasonDto }) {
  const t = useT();
  const lines = reason.lines ?? [];
  return (
    <li className="gate-reason" data-kind={reason.kind}>
      <strong translate="no">{reason.kind}</strong>{" "}
      <span>
        <CoreText text={reason.detail} />
      </span>
      {lines.length > 0 ? (
        <span className="muted">
          {" ("}
          {placed(t, lines.length === 1 ? "SKILL.md line {lines}" : "SKILL.md lines {lines}", { lines: lines.join(", ") })}
          {")"}
        </span>
      ) : null}
    </li>
  );
}

/** Repository, nested folder and pinned commit shown together as rows of an enclosing `dl`. */
export function SourceFacts({ source }: { source: ReviewResultDto["record"]["source"] }) {
  const t = useT();
  return (
    <>
      <dt>{t("GitHub repository")}</dt>
      <dd>
        <span translate="no">{source.locator}</span>
      </dd>
      <dt>{t("Folder in repository")}</dt>
      <dd>
        <code>{source.path}</code>
      </dd>
      <dt>{t("Pinned commit")}</dt>
      <dd>{source.commit ? <code>{source.commit}</code> : t("Not pinned")}</dd>
    </>
  );
}

export const HEADLINE = {
  pass: "Review passed",
  warn: "Review passed with warnings",
  block: "Quarantined: the gate blocked this skill",
} as const;

function ErrorBox({ error }: { error: ErrorDto }) {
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
    </div>
  );
}

function ReviewResult({ result }: { result: ReviewResultDto }) {
  const t = useT();
  const { record, gate } = result;
  const quarantined = gate.result === "block";
  const reasons = gate.reasons ?? [];
  const headline: MessageId | undefined = HEADLINE[gate.result];
  return (
    <section
      className={quarantined ? "review-result quarantine" : "review-result"}
      aria-label={quarantined ? t("Quarantine") : t("Review result")}
      data-result={gate.result}
      data-quarantined={quarantined ? "true" : "false"}
    >
      <h2>{headline ? t(headline) : placed(t, "Gate result: {result}", { result: String(gate.result) })}</h2>
      {quarantined ? <p>{t("No install is offered for this folder.")}</p> : null}
      {result.unchanged ? <p className="muted">{t("Same as the previous review of this commit.")}</p> : null}
      <dl className="agent-facts">
        <dt>{t("Skill")}</dt>
        <dd>{record.frontmatter.name != null ? <span translate="no">{record.frontmatter.name}</span> : t("(no name)")}</dd>
        <SourceFacts source={record.source} />
        <dt>{t("License")}</dt>
        <dd>
          {record.license.expression != null ? <span translate="no">{record.license.expression}</span> : t("Unknown")} (
          <Word word={record.license.eligibility} known={ELIGIBILITY} />)
        </dd>
        <dt>{t("Decision")}</dt>
        <dd>
          <Word word={gate.result} known={DECISION} />
        </dd>
        <dt>{t("Review status")}</dt>
        <dd>
          <Word word={record.status} known={RECORD_STATUS} />
          {record.reason ? (
            <>
              : <CoreText text={record.reason} />
            </>
          ) : null}
        </dd>
      </dl>
      <h3>{t("Reasons")}</h3>
      {reasons.length === 0 ? (
        <p className="muted">{t("The gate returned no reasons.")}</p>
      ) : (
        <ul className="gate-reasons">
          {reasons.map((reason, index) => (
            <Reason key={`${index}:${reason.kind}`} reason={reason} />
          ))}
        </ul>
      )}
    </section>
  );
}

const ENGINES = ["claude", "codex"] as const;
const SCOPES = ["project", "user"] as const;
const ENGINE_LABEL: Record<ProjectSkillEngine, string> = { claude: "Claude Code", codex: "Codex" };
const SCOPE_LABEL: Record<SkillScope, MessageId> = { project: "This project only", user: "Your user skills (all projects)" };

export function WarningList({ result }: { result: ReviewResultDto }) {
  const t = useT();
  const reasons = result.gate.reasons ?? [];
  return (
    <div className="gate-warnings" aria-label={t("Review warnings")}>
      {result.record.license.eligibility === "eligible-by-choice" ? (
        <p>{placed(t, "License: {license} is eligible by your choice only.", { license: result.record.license.expression ?? t("Unknown") })}</p>
      ) : null}
      {reasons.length > 0 ? (
        <ul className="gate-reasons">
          {reasons.map((reason, index) => (
            <Reason key={`${index}:${reason.kind}`} reason={reason} />
          ))}
        </ul>
      ) : null}
    </div>
  );
}

/** The single status line of a write: the write in progress, then its confirmed outcome. */
function writeAnnouncement(t: Translate, name: string, operation: Operation | undefined): ReactNode {
  if (operation === undefined || operation.phase === "failed") return null;
  const update = operation.confirmation.operation === "update";
  if (operation.phase === "applying") return placed(t, update ? "Updating {name}…" : "Installing {name}…", { name });
  if (operation.result.status === "unchanged") {
    return update ? placed(t, "{name} is already current.", { name }) : t("Already installed; nothing changed.");
  }
  return update ? placed(t, "Updated {name}.", { name }) : placed(t, "Installed {name}. It now appears in Skill Management.", { name });
}

type Destinations =
  | { readonly status: "loading" }
  | { readonly status: "ready"; readonly rows: readonly SkillDestinationDto[] }
  | { readonly status: "failed"; readonly error: ErrorDto };

/** Core's reading of every place this review could go; read when the panel opens and again on request. */
function useDestinations(transport: Transport, reviewId: string, enabled: boolean) {
  const [destinations, setDestinations] = useState<Destinations>({ status: "loading" });
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    if (!enabled) return;
    let current = true;
    transport.skillDestinations({ review_id: reviewId }).then(
      (rows) => {
        if (current) setDestinations({ status: "ready", rows });
      },
      (error: unknown) => {
        if (current) setDestinations({ status: "failed", error: toErrorDto(error) });
      },
    );
    return () => {
      current = false;
    };
  }, [transport, reviewId, enabled, attempt]);
  const retry = () => {
    setDestinations({ status: "loading" });
    setAttempt((n) => n + 1);
  };
  return [destinations, retry] as const;
}

function InstallPanel({
  result,
  project,
  agents,
  confirmations,
  transport,
}: {
  result: ReviewResultDto;
  project: ProjectDto | null;
  agents: readonly AgentStatusDto[] | null;
  confirmations: SkillConfirmations;
  transport: Transport;
}) {
  const t = useT();
  const { record, gate } = result;
  const name = record.frontmatter.name;
  const [destinations, retry] = useDestinations(transport, record.id, isInstallable(result) && Boolean(name));
  const [scopeChoice, setScopeChoice] = useState<SkillScope | null>(null);
  const [choice, setChoice] = useState<ProjectSkillEngine | null>(null);
  // The writes that had already finished when the panel opened; the destination check keeps one only while its folder
  // still holds this review.
  const [prior] = useState(() => new Set(Object.values(confirmations.operations).filter((operation) => operation.phase !== "applying")));
  const warningsId = useId();
  const skillId = useId();

  const rows = destinations.status === "ready" ? destinations.rows : [];
  // A project row counts only when core checked the project open here.
  const rowOf = (scope: SkillScope, engine: ProjectSkillEngine) =>
    rows.find((row) => row.scope === scope && row.engine === engine && (scope === "user" || row.project === project?.id));
  // This review's writes: in a user folder under any selection, and the installs made here in the open project.
  const own = (operation: Operation) => {
    const sent = operation.confirmation;
    if (sent.name !== name || sent.candidate.review_id !== record.id) return false;
    return sent.scope === "user" || (sent.operation === "install" && sent.project === project?.id);
  };
  const { generation } = confirmations.selection;
  // A write in flight counts under any selection; a finished one under the selection that confirmed it (a user folder
  // belongs to every selection).
  const current = (operation: Operation) =>
    operation.phase === "applying" || operation.confirmation.scope === "user" || operation.confirmation.generation === generation;
  // A finished write whose folder no longer holds this review (removed in Installed, or replaced) is retired, so the
  // place can be confirmed again.
  const stale =
    destinations.status === "ready"
      ? Object.entries(confirmations.operations).flatMap(([destination, operation]) => {
          if (operation.phase !== "done" || !prior.has(operation) || !own(operation)) return [];
          const row = rowOf(operation.confirmation.scope, operation.confirmation.engine);
          return row?.state === "installed" && row.installed_review_id === record.id ? [] : [destination];
        })
      : [];
  const staleKey = JSON.stringify(stale);
  const { clear } = confirmations;
  useEffect(() => {
    for (const destination of JSON.parse(staleKey) as string[]) clear(destination);
  }, [staleKey, clear]);

  if (!isInstallable(result)) return null;
  if (!name) return <p className="muted">{t("This skill has no name, so it cannot be installed.")}</p>;

  const installed = new Set((agents ?? []).filter((agent) => agent.installed).map((agent) => agent.id as string));
  const compatible = (engine: ProjectSkillEngine) => gate.compatible === undefined || gate.compatible.includes(engine);

  /** Why `engine` cannot be chosen in `scope`; `null` when it can, or while the destinations are still read. */
  const refusal = (scope: SkillScope, engine: ProjectSkillEngine): ReactNode => {
    if (!installed.has(engine)) return placed(t, "{agent} is not installed on this computer.", { agent: ENGINE_LABEL[engine] });
    if (!compatible(engine)) return placed(t, "This review does not list {agent} as compatible.", { agent: ENGINE_LABEL[engine] });
    if (scope === "project" && !project) return t("Open a project to install this skill in it.");
    if (destinations.status !== "ready") return null;
    const row = rowOf(scope, engine);
    if (!row) return t("OAH could not check this destination. Check again.");
    if (row.state === "unavailable" || row.state === "occupied") {
      return row.reason ? <CoreText text={row.reason.message} /> : t("OAH cannot install here.");
    }
    // A project copy is updated from Installed, where its receipt is read with the project's inventory.
    if (row.state === "update" && scope === "project") {
      return t("An older review of this skill is installed in this project. Update it from Skill Management.");
    }
    return null;
  };
  const selectable = (scope: SkillScope, engine: ProjectSkillEngine) => destinations.status === "ready" && refusal(scope, engine) === null;

  // A write in flight pins its place and locks its folder. A finished write is only where the panel starts: another
  // place can be chosen and needs its own confirmation.
  const operations = Object.entries(confirmations.operations)
    .filter(([destination, operation]) => !stale.includes(destination) && own(operation) && current(operation))
    .map(([, operation]) => operation);
  const pinned = operations.find((operation) => operation.phase === "applying");
  const last = operations.find((operation) => operation.phase !== "applying");
  const anyIn = (scope: SkillScope) => ENGINES.some((engine) => selectable(scope, engine));
  const scope: SkillScope =
    pinned?.confirmation.scope ?? scopeChoice ?? last?.confirmation.scope ?? (project && (anyIn("project") || !anyIn("user")) ? "project" : "user");
  const engine: ProjectSkillEngine | null =
    pinned?.confirmation.engine ??
    (choice !== null && selectable(scope, choice) ? choice : null) ??
    // A finished write keeps its place as the start whatever the agent list says later; a failed one while it can be retried.
    (last?.confirmation.scope === scope && (last.phase === "done" || selectable(scope, last.confirmation.engine)) ? last.confirmation.engine : null) ??
    ENGINES.find((item) => selectable(scope, item)) ??
    null;
  const row = engine === null ? undefined : rowOf(scope, engine);
  const destination = engine === null ? null : scope === "user" ? userWriteKey(engine, name) : project ? writeKey(project.id, engine, name) : null;
  const operation = destination === null ? undefined : confirmations.operations[destination];
  const busy = operation?.phase === "applying";
  const here = operation && destination !== null && !stale.includes(destination) ? operation : undefined;

  // This review's write here, in flight or done under this selection, keeps the confirmation it was made with.
  let confirmation: Confirmation | null = here && own(here) && here.phase !== "failed" && current(here) ? here.confirmation : null;
  if (confirmation === null && engine !== null && selectable(scope, engine)) {
    const folder = row?.path ?? "";
    if (scope === "user") {
      confirmation = confirmUserInstall(generation, engine, folder, result, row?.state === "update" ? (row.installed_review_id ?? null) : null);
    } else if (project) {
      confirmation = confirmInstall({ project: project.id, generation }, engine, folder, result);
    }
  }
  // The outcome shown is this exact confirmation's; this review's write from an earlier selection only shows while it runs.
  const mine = here && (here.confirmation.key === confirmation?.key || (busy && own(here))) ? here : undefined;
  const done = mine?.phase === "done";
  const folder = mine?.confirmation.folder ?? confirmation?.folder ?? row?.path ?? "";
  const updating = (mine?.confirmation ?? confirmation)?.operation === "update";
  const ack = needsAcknowledgement(result);
  // The checkbox, the button and the request all read this confirmation's own acknowledgement.
  const acknowledged = confirmation !== null && confirmations.acknowledged(confirmation);
  const announcement = writeAnnouncement(t, name, mine);
  const agentsCanTakeIt = ENGINES.some((item) => installed.has(item) && compatible(item));
  const others = (agents ?? []).filter((agent) => agent.installed && agent.id !== "claude" && agent.id !== "codex").map((agent) => agent.name);
  return (
    <section className="install-panel" aria-label={t("Install skill")}>
      <h3>{t("Install")}</h3>
      <p className="muted" data-install-agents="">
        {t("OAH installs skills for Claude Code and Codex, whose skills folders it can check.")}
        {others.length > 0 ? <> {placed(t, "It does not install skills for {agents}.", { agents: others.join(", ") })}</> : null}
      </p>
      {!agentsCanTakeIt && !pinned ? (
        <p className="muted">{t("No compatible Claude Code or Codex is installed on this computer, so nothing can be installed.")}</p>
      ) : destinations.status === "loading" && !pinned ? (
        <p className="muted">{t("Checking where this skill can be installed…")}</p>
      ) : destinations.status === "failed" && !pinned ? (
        <>
          <ErrorBox error={destinations.error} />
          <button type="button" onClick={retry}>
            {t("Check again")}
          </button>
        </>
      ) : (
        <>
          <fieldset className="install-scope" disabled={busy} aria-describedby={skillId}>
            <legend>{t("Where to install")}</legend>
            {SCOPES.map((item) => (
              <label key={item}>
                <input
                  type="radio"
                  name="install-scope"
                  checked={scope === item}
                  disabled={item === "project" && !project}
                  onChange={() => setScopeChoice(item)}
                />{" "}
                {t(SCOPE_LABEL[item])}
                {item === "project" && !project ? <span className="muted"> — {t("Open a project to install this skill in it.")}</span> : null}
              </label>
            ))}
          </fieldset>
          <fieldset className="install-engine" disabled={busy} aria-describedby={skillId}>
            <legend>{t("Agent")}</legend>
            {ENGINES.map((item) => {
              const why = pinned && item === engine ? null : refusal(scope, item);
              return (
                <label key={item} data-engine={item}>
                  <input type="radio" name="install-engine" checked={engine === item} disabled={why !== null} onChange={() => setChoice(item)} />{" "}
                  {ENGINE_LABEL[item]}
                  {why !== null ? <span className="muted"> — {why}</span> : null}
                </label>
              );
            })}
          </fieldset>
          <dl className="agent-facts">
            <dt>{t("Skill")}</dt>
            <dd id={skillId}>
              <span translate="no">{name}</span>
            </dd>
            <dt>{t("Agent")}</dt>
            <dd>{engine === null ? "—" : ENGINE_LABEL[engine]}</dd>
            <dt>{t("Scope")}</dt>
            <dd>{t(SCOPE_LABEL[scope])}</dd>
            <dt>{t("Destination folder")}</dt>
            <dd>
              <code>{folder}</code>
            </dd>
            <SourceFacts source={record.source} />
          </dl>
          <p className="muted" data-install-copy="">
            {placed(
              t,
              "OAH copies only the reviewed folder {path} and the files in it. It does not install the plugin or repository around that folder, or any program the skill asks you to install.",
              { path: <code>{record.source.path}</code> },
            )}
          </p>
          {scope === "user" && engine === "codex" ? (
            <p className="muted" data-shared-folder="">
              {placed(t, "Codex reads {folder}, and other agents that read that folder can load the skill too.", { folder: <code>~/.agents/skills</code> })}
            </p>
          ) : null}
          {row?.state === "installed" && mine === undefined ? <p className="muted">{t("This review is already installed here.")}</p> : null}
          {updating && !done ? <p>{t("An older review of this skill is installed here. Confirming replaces it with this review.")}</p> : null}
          {ack ? (
            <div id={warningsId}>
              <WarningList result={result} />
              <label>
                <input
                  type="checkbox"
                  checked={acknowledged}
                  disabled={busy || done || confirmation === null}
                  aria-describedby={skillId}
                  onChange={(event) => confirmation && confirmations.acknowledge(confirmation, event.target.checked)}
                />{" "}
                {t("I have read these warnings.")}
              </label>
            </div>
          ) : null}
          <button
            type="button"
            aria-describedby={skillId}
            disabled={busy || done || confirmation === null || (ack && !acknowledged)}
            onClick={() => confirmation && void confirmations.apply(confirmation)}
          >
            {updating ? (busy ? t("Updating…") : t("Confirm update")) : busy ? t("Installing…") : t("Confirm install")}
          </button>
        </>
      )}
      <div className="apply-status" role="status" aria-live="polite" aria-atomic="true" aria-describedby={skillId}>
        {announcement ? <p>{announcement}</p> : null}
      </div>
      {mine?.phase === "failed" ? <ErrorBox error={mine.error} /> : null}
    </section>
  );
}

/** How the text in the box will be read, before anything is sent: the folder or repository, and the ref a link named. */
function SourceReading({ source }: { source: GitHubSource }) {
  const t = useT();
  const repo = <code>{source.repo}</code>;
  const ref = source.ref === null ? null : <code>{source.ref}</code>;
  if (source.kind === "repository") {
    return ref === null
      ? placed(t, "Looks for skill folders in {repo} at the default branch's current commit.", { repo })
      : placed(t, "Looks for skill folders in {repo}. The link names {ref}; OAH goes on only if it is the default branch's current commit.", { repo, ref });
  }
  const path = <code>{source.path}</code>;
  return ref === null
    ? placed(t, "Reviews the folder {path} of {repo} at the default branch's current commit.", { path, repo })
    : placed(t, "Reviews the folder {path} of {repo}. The link names {ref}; OAH reviews it only if it is the default branch's current commit.", {
        path,
        repo,
        ref,
      });
}

function ProgressText({ progress }: { progress: Progress | null }) {
  if (!progress) return null;
  return <span translate="no">{` ${progress.phase} ${progress.done}${progress.total === null ? "" : ` / ${progress.total}`}`}</span>;
}

/**
 * The agents that can open the repository as a plugin. The tree's manifests only name candidates: each candidate is asked
 * once, read-only, for this exact repository, and a choice appears only when its answer holds an installed row or an
 * install offer. Agents with nothing to offer are left out, and the card is left out when none has anything.
 */
function PluginChoice({
  found,
  agents,
  projectId,
  transport,
  store,
  onOpen,
}: {
  found: SkillCandidatesDto;
  agents: readonly AgentStatusDto[] | null;
  projectId: string | null;
  transport: Transport;
  store: PluginAvailabilityStore;
  onOpen: (agent: AgentId, listing: SkillCandidatesDto) => void;
}) {
  const t = useT();
  const headingId = useId();
  const version = usePluginAvailability(store);
  const repository = found.repo;
  const candidates = checkCandidates(found.plugin_agents, agents);
  const asked = candidates.join(",");
  // One check per candidate for this listing and project; re-renders, the Skill/Plugin tabs, returning to the page and
  // focus never ask again. A new submission of the repository is a new listing and is checked afresh, and a finished write
  // makes an earlier answer missing again.
  useEffect(() => {
    if (asked !== "") store.verify(transport, found, projectId, asked.split(",") as AgentId[]);
  }, [store, transport, found, projectId, asked, version]);
  const states = candidates.map((id) => ({ id, state: availability(store.get(found, projectId, id)) }));
  const verified = states.filter((item) => item.state === "verified").map((item) => item.id);
  const checking = states.some((item) => item.state === "checking");
  const failed = states.filter((item) => item.state === "failed").map((item) => item.id);
  if (verified.length === 0 && !checking && failed.length === 0) return null;
  return (
    <section className="plugin-choice" data-plugin-choice="" aria-labelledby={headingId}>
      <h2 id={headingId} tabIndex={-1}>
        {placed(t, "Open {repo} as a plugin", { repo: repository })}
      </h2>
      {verified.length > 0 ? (
        <>
          <p className="muted">
            {t("These agents reported this exact repository as installed or ready to install. Choosing one shows that answer. Nothing is installed or changed until you confirm.")}
          </p>
          <div className="plugin-actions" role="group" aria-label={t("Agents that can open this repository as a plugin")}>
            {verified.map((id) => (
              <button key={id} type="button" data-plugin-agent={id} aria-describedby={headingId} onClick={() => onOpen(id, found)}>
                <span translate="no">{AGENT_LABELS[id]}</span>
              </button>
            ))}
          </div>
        </>
      ) : null}
      <div className="apply-status" role="status" aria-live="polite" aria-atomic="true">
        {checking ? <p className="muted" data-plugin-checking="">{placed(t, "Checking which agents can open {repo} as a plugin…", { repo: repository })}</p> : null}
      </div>
      {failed.length > 0 ? (
        <div className="notice notice-warning" data-plugin-check-failed="">
          <ul>
            {failed.map((id) => (
              <li key={id}>{placed(t, "{agent} could not be checked.", { agent: AGENT_LABELS[id] })}</li>
            ))}
          </ul>
          <button type="button" onClick={() => failed.forEach((id) => store.check(transport, found, projectId, id))}>
            {t("Check again")}
          </button>
        </div>
      ) : null}
      {verified.length > 0 && found.candidates.length > 0 ? (
        <p className="muted">{t("This repository also has skill folders. Choose a plugin above, or review one skill folder below.")}</p>
      ) : null}
    </section>
  );
}

function SkillFolders({ found, review, onChoose }: { found: SkillCandidatesDto; review: Review; onChoose: (path: string) => void }) {
  const t = useT();
  const baseId = useId();
  const busy = review.state.phase === "running" || review.discovery.phase === "running";
  const target = review.state.phase === "idle" ? null : review.state.target;
  const chosen = target && target.repo === found.repo && target.ref === found.commit ? target.path : null;
  return (
    <section className="skill-folders" aria-label={t("Skill folders found")}>
      <h2 tabIndex={-1}>{placed(t, "Skill folders in {repo}", { repo: found.repo })}</h2>
      <p className="muted">
        {placed(t, "Listed at commit {commit}, the default branch's current commit. Each review checks that it is still current.", {
          commit: <code>{shortRef(found.commit)}</code>,
        })}
      </p>
      {found.incomplete ? (
        <p className="notice" data-incomplete="">
          {t("GitHub listed only part of this repository, so some skill folders may be missing. A review here may also stop because the repository is too large.")}
        </p>
      ) : null}
      {found.limited ? (
        <p className="notice" data-limited="">
          {placed(t, "Only the first {count} folders are listed.", { count: found.candidates.length + found.unavailable.length })}
        </p>
      ) : null}
      {found.candidates.length === 0 ? (
        <p className="empty">
          {found.unavailable.length === 0
            ? t("No skill folders were found: no folder in this repository holds a SKILL.md file.")
            : t("No folder here can be reviewed.")}
        </p>
      ) : (
        <>
          <p>{found.candidates.length === 1 ? t("One skill folder was found.") : t("Choose the skill folder to review.")}</p>
          <ul className="skill-candidates">
            {found.candidates.map((path, index) => (
              <li key={path} data-candidate={path} aria-current={chosen === path ? "true" : undefined}>
                <code id={`${baseId}-${index}`}>{path}</code>{" "}
                <button
                  type="button"
                  disabled={busy}
                  aria-describedby={`${baseId}-${index}`}
                  onClick={() => onChoose(path)}
                >
                  {t("Review this folder")}
                </button>
              </li>
            ))}
          </ul>
        </>
      )}
      {found.unavailable.length > 0 ? (
        <>
          <h3>{t("Folders OAH cannot review")}</h3>
          <ul className="skill-unavailable">
            {found.unavailable.map((item) => (
              <li key={item.path} data-unavailable={item.path}>
                {item.path === "" ? t("(repository root)") : <code>{item.path}</code>}
                {" — "}
                <CoreText text={item.reason} />
              </li>
            ))}
          </ul>
        </>
      ) : null}
    </section>
  );
}

/** The places a problem sentence names, each shown as it is typed. */
const PROBLEM_VALUES = {
  format: <code>owner/repo/folder</code>,
  tree: <code>…/tree/…</code>,
  blob: <code>…/blob/…/SKILL.md</code>,
  prefix: <code>https://github.com/</code>,
};

export function ExploreView({
  review,
  project,
  agents,
  confirmations,
  transport,
  pluginChecks,
  onOpenPlugin,
}: {
  review: Review;
  project: ProjectDto | null;
  agents: readonly AgentStatusDto[] | null;
  confirmations: SkillConfirmations;
  transport: Transport;
  /** The window's exact-repository plugin checks; the plugin choices and the plugin result page read the same answers. */
  pluginChecks: PluginAvailabilityStore;
  /** One explicit click on a verified agent of a plugin repository: the Plugins tab shows that agent's answer for the exact repository. */
  onOpenPlugin: (agent: AgentId, listing: SkillCandidatesDto) => void;
}) {
  const t = useT();
  const { state, discovery, submit, discover, cancel, cancelError } = review;
  const [input, setInput] = useState("");
  const [invalid, setInvalid] = useState<SourceProblem | null>(null);
  const inputId = useId();
  const hintId = useId();
  const readingId = useId();
  const active = state.phase === "running" ? state : discovery.phase === "running" ? discovery : null;
  const reading = parseSource(input);
  const shown = input.trim() !== "" && reading.ok ? reading.source : null;

  /**
   * A review the person starts retires the finished writes of earlier reviews of the same source (any folder of a
   * repository being searched), so the new review's places can be confirmed again. A write in flight is kept.
   */
  const retire = (repo: string, path: string | null) => {
    const same = repo.toLowerCase();
    for (const [destination, operation] of Object.entries(confirmations.operations)) {
      const { candidate } = operation.confirmation;
      if (operation.phase !== "applying" && candidate.repo.toLowerCase() === same && (path === null || candidate.path === path)) {
        confirmations.clear(destination);
      }
    }
  };

  const onSubmit = (event: FormEvent) => {
    event.preventDefault();
    if (active) return;
    const parsed = parseSource(input);
    if (!parsed.ok) {
      setInvalid(parsed.message);
      return;
    }
    setInvalid(null);
    const { source } = parsed;
    if (source.kind === "repository") {
      retire(source.repo, null);
      void discover({ repo: source.repo, ref: source.ref });
    } else {
      retire(source.repo, source.path);
      void submit({ repo: source.repo, path: source.path, ref: source.ref });
    }
  };

  const choose = (found: SkillCandidatesDto, path: string) => {
    if (active) return;
    retire(found.repo, path);
    void submit({ repo: found.repo, path, ref: found.commit }, true);
  };

  return (
    <div className="explore">
      <form className="review-form" aria-label={t("Review a GitHub skill")} onSubmit={onSubmit} noValidate>
        <label htmlFor={inputId}>{t("GitHub skill folder or link")}</label>
        <div className="review-form-row">
          <input
            id={inputId}
            type="text"
            value={input}
            placeholder={t("owner/repo/folder or a GitHub link")}
            autoComplete="off"
            autoCapitalize="off"
            spellCheck={false}
            aria-describedby={shown ? `${hintId} ${readingId}` : hintId}
            aria-invalid={invalid ? true : undefined}
            onChange={(event) => setInput(event.target.value)}
          />
          <button type="submit" disabled={active !== null}>
            {t("Review")}
          </button>
          {active ? (
            <button type="button" disabled={active.id === null || active.cancelling} onClick={() => void cancel()}>
              {t("Cancel")}
            </button>
          ) : null}
        </div>
        <p id={hintId} className="muted">
          {placed(
            t,
            "Paste a GitHub link to a repository, a skill folder or its SKILL.md, or type {format}; nested folders are fine. Reviewing never installs anything; installing needs a separate confirmation.",
            { format: <code>owner/repo/folder</code> },
          )}
        </p>
        {shown ? (
          <p id={readingId} className="muted" data-source-reading="">
            <SourceReading source={shown} />
          </p>
        ) : null}
        {invalid ? (
          <p className="error-box" role="alert">
            {placed(t, invalid, PROBLEM_VALUES)}
          </p>
        ) : null}
      </form>

      <div role="status" aria-label={t("Review status")}>
        {state.phase === "running" ? (
          <p>
            {placed(t, state.target.ref ? "Reviewing {source} at {ref}…" : "Reviewing {source}…", {
              source: `${state.target.repo}/${state.target.path}`,
              ref: shortRef(state.target.ref ?? ""),
            })}
            <ProgressText progress={state.progress} />
          </p>
        ) : null}
        {state.phase === "cancelled" ? <p>{t("Review cancelled.")}</p> : null}
        {discovery.phase === "running" ? (
          <p>
            {placed(t, discovery.target.ref ? "Looking for skill folders in {repo} at {ref}…" : "Looking for skill folders in {repo}…", {
              repo: discovery.target.repo,
              ref: discovery.target.ref ?? "",
            })}
            <ProgressText progress={discovery.progress} />
          </p>
        ) : null}
        {discovery.phase === "cancelled" ? <p>{t("Search for skill folders cancelled.")}</p> : null}
      </div>
      {cancelError ? (
        <p className="error-box" role="alert">
          <strong translate="no">{cancelError.code}</strong> <CoreText text={cancelError.message} />
        </p>
      ) : null}
      {discovery.phase === "failed" && !invalid ? <ErrorBox error={discovery.error} /> : null}
      {discovery.phase === "done" ? <PluginChoice found={discovery.found} agents={agents} projectId={project?.id ?? null} transport={transport} store={pluginChecks} onOpen={onOpenPlugin} /> : null}
      {discovery.phase === "done" ? (
        <SkillFolders found={discovery.found} review={review} onChoose={(path) => choose(discovery.found, path)} />
      ) : null}
      {state.phase === "failed" && !invalid ? <ErrorBox error={state.error} /> : null}
      {state.phase === "done" ? <ReviewResult result={state.result} /> : null}
      {state.phase === "done" ? (
        <InstallPanel
          key={`${project?.id ?? ""}:${state.result.record.id}`}
          result={state.result}
          project={project}
          agents={agents}
          confirmations={confirmations}
          transport={transport}
        />
      ) : null}
      {state.phase === "idle" && discovery.phase === "idle" ? (
        <p className="empty">{t("Paste a GitHub link or enter a skill folder to review it. Nothing to show yet.")}</p>
      ) : null}
    </div>
  );
}
