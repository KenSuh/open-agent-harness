import { useEffect, useId, useRef, useState, type ReactNode } from "react";
import type { AgentId, AgentStatusDto, CustomLabelDto, ErrorDto, InstalledSkillDto, ReviewResultDto } from "./contract";
import { isManagedSkill, judgeUpdate, updateBasis, userWriteKey, writeKey, type ManagedSkill, type UpdateBasis, type UpdateVerdict } from "./confirmation";
import { HEADLINE, Reason, SourceFacts, WarningList } from "./explore";
import {
  DialKitControlDeck,
  InstalledSkillActions,
  ItemLabelBar,
  UsageTelemetryStrip,
  collectDistinctLabels,
  filterAndSortItems,
  skillMetaKey,
  useLabelOverrides,
  type UsageFilterMode,
} from "./installedManagement";
import { reviewOnce } from "./reviewOnce";
import { AGENT_LABELS, AGENT_ORDER } from "./agentIdentity";
import { placed } from "./explore";
import { CoreText, rich, useT, type Translate } from "./i18n";
import { toErrorDto, type Transport } from "./transport/types";
import type { Load } from "./useController";
import type { Operation, SkillConfirmations } from "./useApply";

/** A check belongs to the exact basis (selection, folder and receipt revision) that started it. */
type Check =
  | { readonly phase: "idle" }
  | { readonly phase: "checking"; readonly basis: UpdateBasis; readonly token: number }
  | { readonly phase: "result"; readonly basis: UpdateBasis; readonly result: ReviewResultDto }
  | { readonly phase: "failed"; readonly basis: UpdateBasis; readonly error: ErrorDto };

const IDLE: Check = { phase: "idle" };

const AGENT_FILTERS = AGENT_ORDER.map((id) => [id, AGENT_LABELS[id]] as const);

function ErrorLines({ error }: { error: ErrorDto }) {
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

function reviewedLine(t: Translate, result: ReviewResultDto): ReactNode {
  const known = HEADLINE[result.gate.result];
  const headline = known ? t(known) : placed(t, "Gate result: {result}", { result: String(result.gate.result) });
  return placed(t, "New revision reviewed. {headline}.", { headline: <>{headline}</> });
}

/** The single current status line: a write in progress or finished owns it ahead of any check. */
function updateAnnouncement(
  t: Translate,
  skill: InstalledSkillDto,
  check: Check,
  verdict: UpdateVerdict | null,
  update: Operation | undefined,
): ReactNode {
  if (update?.phase === "applying") return placed(t, "Applying the update to {name}…", { name: skill.name });
  if (update?.phase === "done") return update.result.status === "unchanged" ? t("Already current; nothing changed.") : t("Updated.");
  if (check.phase === "checking") return placed(t, "Checking {name} for updates…", { name: skill.name });
  if (check.phase !== "result" || verdict === null) return null;
  switch (verdict.kind) {
    case "current":
      return t("Up to date. The current review matches the installed one.");
    case "mismatch":
      return t("Update not applicable. The review does not match the installed copy. The installed copy is unchanged.");
    case "blocked":
      return t("Update blocked. The installed copy is unchanged.");
    case "incompatible":
      return placed(t, "Update not compatible with {agent}. The installed copy is unchanged.", { agent: AGENT_LABELS[skill.engine] });
    case "reviewed":
      return reviewedLine(t, check.result);
  }
}

/** Explicit update check for a managed project or user row; nothing is written until the apply click. */
function ManagedUpdate({
  skill,
  project,
  transport,
  confirmations,
  nameId,
}: {
  skill: ManagedSkill;
  /** The open project; a user row's check and write do not depend on it. */
  project: string | null;
  transport: Transport;
  confirmations: SkillConfirmations;
  nameId: string;
}) {
  const t = useT();
  const [check, setCheck] = useState<Check>(IDLE);
  const running = useRef<string | null>(null); // basis key of the check in flight
  const tokens = useRef(0);
  const { generation } = confirmations.selection;
  // A user copy's slot never equals a project copy's, so a same-name copy in the other place keeps its own lock and outcome.
  const destination = skill.scope === "user" ? userWriteKey(skill.engine, skill.name) : writeKey(project ?? "", skill.engine, skill.name);
  const basis = updateBasis({ project, generation }, skill, skill.scope === "project" ? confirmations.acquired[destination] : undefined);
  // A changed selection or receipt leaves the check behind: it shows nothing and confirms nothing.
  const current: Check = check.phase !== "idle" && basis !== null && check.basis.key === basis.key ? check : IDLE;
  const result = current.phase === "result" ? current.result : null;
  const verdict = current.phase === "result" ? judgeUpdate(current.basis, current.result) : null;
  const confirmation = verdict?.kind === "reviewed" ? verdict.confirmation : null;
  const operation = confirmations.operations[destination];
  const update = operation?.confirmation.operation === "update" ? operation : undefined;
  const busy = operation?.phase === "applying";
  const mine = confirmation !== null && update?.confirmation.key === confirmation.key ? update : undefined;
  const done = mine?.phase === "done";
  const failure = update?.phase === "failed" && (mine === update || current.phase === "idle") ? update : undefined;
  const acknowledged = confirmation !== null && confirmations.acknowledged(confirmation);
  const announcement = updateAnnouncement(t, skill, current, verdict, update);

  const runCheck = () => {
    if (basis === null || running.current === basis.key) return;
    const started = basis;
    const token = ++tokens.current;
    running.current = started.key;
    confirmations.clear(started.destination); // a fresh check supersedes the old apply error and outcome
    setCheck({ phase: "checking", basis: started, token });
    const settle = (next: Check) => {
      if (running.current === started.key) running.current = null;
      setCheck((previous) => (previous.phase === "checking" && previous.token === token ? next : previous));
    };
    // The source is the receipt's own repository and folder, fixed when the check starts. A user copy is reviewed under
    // the user skills' policy, which core's user install applies, even while a project is open.
    const { repo, path } = started.acquired.acquisition;
    reviewOnce(transport, repo, path, started.place.scope === "user" ? "user" : undefined).then(
      (value) => settle({ phase: "result", basis: started, result: value }),
      (error) => settle({ phase: "failed", basis: started, error: toErrorDto(error) }),
    );
  };

  return (
    <div className="managed-update" role="group" aria-labelledby={nameId}>
      <button type="button" aria-describedby={nameId} onClick={runCheck} disabled={basis === null || current.phase === "checking" || busy}>
        {current.phase === "checking" ? t("Checking…") : t("Check for update")}
      </button>
      {current.phase === "failed" ? <ErrorLines error={current.error} /> : null}
      {result && verdict?.kind === "blocked" ? (
        <div className="review-result quarantine" aria-label={t("Update blocked")}>
          <p>{t("Blocked: the newest review of this skill cannot be applied. The installed copy is unchanged.")}</p>
          <ul className="gate-reasons">
            {(result.gate.reasons ?? []).map((reason, index) => (
              <Reason key={`${index}:${reason.kind}`} reason={reason} />
            ))}
          </ul>
        </div>
      ) : null}
      {result && verdict?.kind === "mismatch" ? (
        <div className="review-result" aria-label={t("Update not applicable")}>
          <p>{t("This review cannot update the installed copy: it names a different skill, repository or folder than the one installed. The installed copy is unchanged.")}</p>
          <dl className="agent-facts">
            <SourceFacts source={result.record.source} />
          </dl>
        </div>
      ) : null}
      {result && verdict?.kind === "incompatible" ? (
        <div className="review-result" aria-label={t("Update not compatible")}>
          <p>
            {placed(t, "This update cannot be applied: the new review is not compatible with {agent}, the agent this copy belongs to. The installed copy is unchanged.", {
              agent: AGENT_LABELS[skill.engine],
            })}
          </p>
          <dl className="agent-facts">
            <SourceFacts source={result.record.source} />
          </dl>
        </div>
      ) : null}
      {result && confirmation ? (
        <div className="review-result" aria-label={t("New revision reviewed")}>
          <p>{reviewedLine(t, result)}</p>
          <dl className="agent-facts">
            <SourceFacts source={result.record.source} />
          </dl>
          {confirmation.warnings ? (
            <>
              <WarningList result={result} />
              <label>
                <input
                  type="checkbox"
                  checked={acknowledged}
                  disabled={busy || done}
                  aria-describedby={nameId}
                  onChange={(event) => confirmations.acknowledge(confirmation, event.target.checked)}
                />{" "}
                {t("I have read these warnings.")}
              </label>
            </>
          ) : null}
          <button
            type="button"
            aria-describedby={nameId}
            disabled={busy || done || (confirmation.warnings && !acknowledged)}
            onClick={() => void confirmations.apply(confirmation)}
          >
            {busy ? t("Applying…") : t("Apply update")}
          </button>
        </div>
      ) : null}
      {failure ? <ErrorLines error={failure.error} /> : null}
      <div className="apply-status" role="status" aria-live="polite" aria-atomic="true" aria-label={t("Update status for {name}", { name: skill.name })}>
        {announcement ? <p>{announcement}</p> : null}
      </div>
    </div>
  );
}

function InstalledRow({ skill, children }: { skill: InstalledSkillDto; children: (nameId: string) => ReactNode }) {
  const nameId = useId();
  return (
    <li className="agent-card" data-skill={skill.name}>
      {children(nameId)}
    </li>
  );
}

export function InstalledView({
  transport,
  confirmations,
  initialAgent,
  projectRevision,
  inventoryRevision,
  onFindSkills,
}: {
  transport: Transport;
  confirmations: SkillConfirmations;
  /** The roster; every one of the seven agents has its filter whatever it says, so the list keeps one shape. */
  agents: readonly AgentStatusDto[];
  initialAgent?: AgentId;
  projectRevision: number;
  /** Bumped by the controller after a confirmed install or update; a bump re-reads the real inventory. */
  inventoryRevision: number;
  /** Opens discovery on skills. */
  onFindSkills?: () => void;
}) {
  const t = useT();
  const [load, setLoad] = useState<Load<InstalledSkillDto[]>>({ status: "loading" });
  const [read, setRead] = useState(0);
  const [filter, setFilter] = useState<AgentId | "all">(initialAgent ?? "all");
  const [usageFilter, setUsageFilter] = useState<UsageFilterMode>("all");
  const [labelFilter, setLabelFilter] = useState<string | null>(null);
  const { beginRead, recordSaved, reconcileRead, labelsFor } = useLabelOverrides();
  const [managementNotice, setManagementNotice] = useState<{ generation: number; text: string } | null>(null);
  // A re-read keeps the rows (and their live status regions) mounted; only the first read replaces the view.
  const [reading, setReading] = useState(false);
  const { observe } = confirmations;
  const { project, generation } = confirmations.selection;
  const projectOpen = project !== null;

  useEffect(() => {
    let current = true;
    const readSeq = beginRead();
    setReading(true);
    setLoad((previous) => (previous.status === "ready" || previous.status === "loading" ? previous : { status: "loading" }));
    transport.skillsInstalled().then(
      (value) => {
        if (!current) return;
        // The owner sees the receipts first, so a confirmation built on a replaced one is void before this read renders.
        if (project !== null) observe(project, generation, value);
        setReading(false);
        reconcileRead(readSeq);
        setLoad({ status: "ready", value });
      },
      (error) => {
        if (!current) return;
        setReading(false);
        setLoad({ status: "error", error: toErrorDto(error) });
      },
    );
    return () => {
      current = false;
    };
  }, [transport, read, projectRevision, inventoryRevision, observe, project, generation, beginRead, reconcileRead]);

  const refresh = () => setRead((previous) => previous + 1);
  const inventory = load.status === "ready" ? load.value : [];
  const agentFilters = AGENT_FILTERS.map(([id, label]) => ({
    id,
    label,
    rows: inventory.filter((skill) => skill.engine === id || skill.compatible_agents?.includes(id)),
  }));
  const all = { id: "all", label: t("All"), rows: inventory } as const;
  const selected = agentFilters.find(({ id }) => id === filter) ?? all;
  const visibleRows = selected.id === "all" ? selected.rows : [
    ...selected.rows.filter((skill) => skill.engine === selected.id),
    ...selected.rows.filter((skill) => skill.engine !== selected.id),
  ];
  const labelsOf = (skill: InstalledSkillDto): readonly CustomLabelDto[] =>
    labelsFor(skillMetaKey(skill), skill.labels);
  const distinctLabels = collectDistinctLabels(visibleRows, labelsOf);
  const recentCount = visibleRows.filter((skill) => typeof skill.usage?.last_used_at === "string" && skill.usage.last_used_at.length > 0).length;
  const unusedCount = visibleRows.filter((skill) => skill.usage !== null && skill.usage !== undefined && skill.usage.count === 0).length;
  const filteredRows = filterAndSortItems(visibleRows, {
    usageFilter,
    labelFilter,
    getUsage: (skill) => skill.usage,
    getLabels: labelsOf,
    getName: (skill) => skill.name,
  });
  const maxUsage = visibleRows.reduce((max, skill) => Math.max(max, skill.usage?.count ?? 0), 1);
  if (load.status === "ready" && selected.id !== filter) setFilter(selected.id);

  return (
    <div className="installed">
      <div className="installed-controls">
        <p className="muted">
          {projectOpen
            ? t("Showing skills in this project and your user folders.")
            : t("Showing user skills. Open a project to see its skills.")}
        </p>
        <div className="plugin-actions">
          {onFindSkills ? (
            <button type="button" onClick={onFindSkills}>
              {t("Find skills")}
            </button>
          ) : null}
          <button type="button" onClick={refresh} disabled={load.status === "loading" || reading}>
            {t("Refresh inventory")}
          </button>
        </div>
      </div>
      {managementNotice?.generation === generation ? <p className="muted" role="status">{managementNotice.text}</p> : null}
      <details className="agent-card installed-help">
        <summary>{t("Manage skills with the source CLI")}</summary>
        <p>
          {rich(
            t("Get the full Python CLI with {sh} (macOS) or {ps} (Windows) from the OAH release. Run the commands below from your project folder. Updates apply to OAH toolkit copies."),
            { sh: <code>install.sh</code>, ps: <code>install.ps1</code> },
          )}
        </p>
        <dl className="agent-facts">
          <dt>{t("Install in this project")}</dt>
          <dd><code>oah skills install NAME</code></dd>
          <dt>{t("Install for your user")}</dt>
          <dd><code>oah skills install NAME --global</code></dd>
          <dt>{t("Update project copies")}</dt>
          <dd><code>oah skills update --project</code></dd>
          <dt>{t("Update user copies")}</dt>
          <dd><code>oah skills update --global</code></dd>
        </dl>
        <p>
          {rich(
            t("If {oah} runs the desktop helper, use {uv} in place of {oah}. Use the absolute path to your OAH source checkout or unpacked source archive."),
            { oah: <code>oah</code>, uv: <code>uv tool run --from "/path/to/open-agent-harness" oah</code> },
          )}
        </p>
      </details>
      {load.status === "loading" || (reading && load.status === "ready") ? <p className="muted" role="status">{t("Reading installed skills…")}</p> : null}
      {load.status === "error" ? (
        <div className="error-box" role="alert">
          <strong>{load.error.code}</strong>
          <p>{load.error.message}</p>
          {load.error.hint ? <p>{load.error.hint}</p> : null}
        </div>
      ) : null}
      {load.status === "ready" ? (
        <>
          <div className="installed-filters" role="group" aria-label={t("Filter installed skills by agent")}>
            {[all, ...agentFilters].map(({ id, label, rows }) => (
              <button key={id} type="button" aria-pressed={selected.id === id} onClick={() => setFilter(id)}>
                <span translate="no">{label}</span> {rows.length.toLocaleString()}
              </button>
            ))}
          </div>
          {visibleRows.length > 0 ? (
            <DialKitControlDeck
              usageFilter={usageFilter}
              onUsageFilter={setUsageFilter}
              usageAriaLabel={t("Filter skills by usage")}
              totalCount={visibleRows.length}
              recentCount={recentCount}
              unusedCount={unusedCount}
              distinctLabels={distinctLabels}
              labelFilter={labelFilter}
              onLabelFilter={setLabelFilter}
            />
          ) : null}
          {selected.rows.length === 0 ? (
            <p className="empty" role="status">
              {selected.id === "all"
                ? projectOpen ? t("No skills installed in this project or your user folders.") : t("No skills installed in your user folders.")
                : placed(t, projectOpen ? "No {agent} skills found in this project or your user folders." : "No {agent} skills found in your user folders.", { agent: selected.label })}
            </p>
          ) : filteredRows.length === 0 ? (
            <div className="dk-filtered-empty">
              <p className="empty" role="status">
                {t("No skills match the selected usage or label filter.")}
              </p>
              <button
                type="button"
                onClick={() => {
                  setUsageFilter("all");
                  setLabelFilter(null);
                }}
              >
                {t("Reset filters")}
              </button>
            </div>
          ) : (
            <ul className="installed-list" aria-label={t("Installed skills")}>
              {filteredRows.map((skill) => {
                const key = skillMetaKey(skill);
                const labels = labelsOf(skill);
                return (
                <InstalledRow key={JSON.stringify([skill.scope, skill.engine, skill.location])} skill={skill}>
                  {(nameId) => (
                    <>
                      <div className="installed-heading">
                        <strong id={nameId}>{skill.name}</strong>
                        <span className="muted">
                          {selected.id !== "all" && selected.id !== skill.engine ? `${t("Shared from")} ` : ""}
                          {AGENT_LABELS[skill.engine]} · {skill.scope === "project" ? t("Project") : t("User")}
                        </span>
                      </div>
                      {skill.summary ? (
                        <p className="dk-summary" title={skill.summary}>
                          {skill.summary}
                        </p>
                      ) : null}
                      <UsageTelemetryStrip nameId={nameId} usage={skill.usage} maxCount={maxUsage} />
                      <ItemLabelBar
                        metaKey={key}
                        kind="skill"
                        nameId={nameId}
                        labels={labels}
                        transport={transport}
                        onSaved={(next) => recordSaved(key, next)}
                      />
                      <code className="muted">{skill.location}</code>
                      {(selected.id === "all" || selected.id === skill.engine) && isManagedSkill(skill) && (skill.scope === "user" || project !== null) ? (
                        <ManagedUpdate skill={skill} project={project} transport={transport} confirmations={confirmations} nameId={nameId} />
                      ) : null}
                      <InstalledSkillActions key={generation} target={{ project, location: skill.location }}
                        name={skill.name} transport={transport} labels={AGENT_LABELS}
                        onRegistered={(source) => {
                          setManagementNotice({ generation, text: source.updates_in_oah
                            ? t("Git source registered for {name}. You can now check for updates.", { name: skill.name })
                            : t("Git source registered for {name}.", { name: skill.name }) });
                          refresh();
                        }}
                        onRemoved={(archive) => {
                          setManagementNotice({ generation, text: t("Removed {name}. Recover it from {archive}.", { name: skill.name, archive }) });
                          refresh();
                        }} />
                    </>
                  )}
                </InstalledRow>
                );
              })}
            </ul>
          )}
        </>
      ) : null}
    </div>
  );
}
