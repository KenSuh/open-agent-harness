// 한국어: 프로젝트 탐색기 — 위키 노트나 영향 지도 대상 하나를 중심에 두고 주변 관계를 확정·불확실 묶음으로 나눠 보인다. 명시적 요청마다 제한된 이웃 하나만 받고, 다른 프로젝트나 지난 요청의 답은 버린다.
import { useEffect, useId, useRef, useState, type FormEvent, type ReactNode } from "react";
import type {
  ErrorDto,
  ImpactBinding,
  ImpactLayer,
  ImpactMapReason,
  ImpactMapState,
  ImpactQueryDto,
  ImpactQueryGroup,
  ImpactQueryRowDto,
  WikiBacklinkDto,
  WikiNoteDto,
  WikiNoteLinkDto,
} from "./contract";
import { CoreText, rich, useI18n, useT, type MessageId, type Translate } from "./i18n";
import { REFUSALS, startMapRun, useMapRun, type MapRuns } from "./project-impact-map";
import { toErrorDto, type Transport } from "./transport/types";

/** Items a group shows at first and adds with each "Show more". */
const STEP = 20;
/** Dots the neighbourhood picture draws at most; the lists below it hold every relation. */
const DOTS = 24;

type Tone = "confirmed" | "linked" | "uncertain" | "broken";

export interface GlyphGroup {
  readonly key: string;
  readonly count: number;
  readonly tone: Tone;
}

/**
 * The neighbourhood at a glance: the focal item on the left and one dot per relation on an arc, solid for confirmed
 * and linked relations, dashed for uncertain or broken ones. Decorative: every relation is in the lists below it.
 */
export function NeighborhoodGlyph({ groups }: { groups: readonly GlyphGroup[] }) {
  const total = groups.reduce((sum, group) => sum + group.count, 0);
  const shown = Math.min(total, DOTS);
  // Every group that has relations gets at least one dot; the rest are shared by size.
  const present = groups.filter((group) => group.count > 0);
  const dots: Tone[] = [];
  let left = shown - present.length;
  for (const group of present) {
    const share = total === 0 ? 0 : Math.floor((group.count - 1) * (left / Math.max(total - present.length, 1)));
    const count = Math.min(group.count, 1 + share);
    for (let index = 0; index < count; index += 1) dots.push(group.tone);
  }
  while (dots.length < shown && present.length > 0) dots.push(present[dots.length % present.length]!.tone);
  left = Math.max(total - dots.length, 0);
  const focal = { x: 34, y: 66 };
  const points = dots.map((tone, index) => {
    const angle = dots.length === 1 ? 0 : -1.25 + (2.5 * index) / (dots.length - 1);
    return { tone, x: Math.round(focal.x + 70 + 230 * Math.cos(angle)), y: Math.round(focal.y + 56 * Math.sin(angle)) };
  });
  return (
    <svg className="explorer-glyph" viewBox="0 0 360 132" aria-hidden="true" focusable="false" data-dots={points.length}>
      {points.map((point, index) => (
        <line key={"l" + String(index)} className={"glyph-edge glyph-" + point.tone} x1={focal.x} y1={focal.y} x2={point.x} y2={point.y} />
      ))}
      {points.map((point, index) => (
        <circle key={"c" + String(index)} className={"glyph-node glyph-" + point.tone} cx={point.x} cy={point.y} r={5} />
      ))}
      <circle className="glyph-focal" cx={focal.x} cy={focal.y} r={13} />
      {left > 0 ? (
        <text className="glyph-more" x={352} y={128} textAnchor="end">
          +{left}
        </text>
      ) : null}
    </svg>
  );
}

/** The groups as chips under the picture: name and count, the same order as the lists. */
function Legend({ groups, labels }: { groups: readonly GlyphGroup[]; labels: Record<string, string> }) {
  return (
    <ul className="explorer-legend">
      {groups.map((group) => (
        <li key={group.key} data-tone={group.tone}>
          <span className={"legend-mark glyph-" + group.tone} aria-hidden="true" />
          {labels[group.key]} <span className="explorer-count">{group.count}</span>
        </li>
      ))}
    </ul>
  );
}

/**
 * One group of relations: a heading with its count, a scrollable list that shows {@link STEP} more at a time, and
 * what the answer itself left out. Every item is reached by Tab; its button selects it and shows its evidence.
 */
function EvidenceGroup<T>({
  id,
  title,
  tone,
  total,
  items,
  keyOf,
  render,
  selected,
  onSelect,
  card,
  after,
}: {
  id: string;
  title: string;
  tone: Tone;
  /** How many the answer knows; more than `items` when a bound or a page left some out. */
  total: number;
  items: readonly T[];
  keyOf: (item: T) => string;
  render: (item: T) => ReactNode;
  selected: string | null;
  onSelect: (key: string | null) => void;
  card: (item: T) => ReactNode;
  after?: ReactNode;
}) {
  const t = useT();
  const [limit, setLimit] = useState(STEP);
  if (total === 0 && items.length === 0) return null;
  const visible = items.slice(0, limit);
  const heading = id + "-heading";
  return (
    <section className="explorer-group" data-tone={tone} aria-labelledby={heading} data-group={id}>
      <h6 id={heading}>
        {title} <span className="explorer-count">{total}</span>
      </h6>
      <ul className="explorer-items">
        {visible.map((item) => {
          const key = keyOf(item);
          const open = selected === key;
          return (
            <li key={key} data-selected={open || undefined}>
              <button type="button" className="explorer-item" aria-expanded={open} onClick={() => onSelect(open ? null : key)}>
                {render(item)}
              </button>
              {open ? <div className="explorer-card">{card(item)}</div> : null}
            </li>
          );
        })}
      </ul>
      {items.length > limit ? (
        <button type="button" className="explorer-more" onClick={() => setLimit((now) => now + STEP)}>
          {t("Show {count} more", { count: String(Math.min(STEP, items.length - limit)) })}
        </button>
      ) : null}
      {after}
    </section>
  );
}

function ErrorLine({ error }: { error: ErrorDto }) {
  return (
    <span>
      <span translate="no">{error.code}</span>: <CoreText text={error.message} />
      {error.hint ? (
        <>
          {" "}
          <CoreText text={error.hint} />
        </>
      ) : null}
    </span>
  );
}

const fold = (text: string) => text.normalize("NFC").toLocaleLowerCase();

/** Whether any of the texts holds the filter, in any case and either Unicode form. */
function matches(filter: string, ...texts: (string | null | undefined)[]): boolean {
  const wanted = fold(filter.trim());
  return wanted === "" || texts.some((text) => text !== null && text !== undefined && fold(text).includes(wanted));
}

function FilterField({ id, value, onChange, label }: { id: string; value: string; onChange: (value: string) => void; label: string }) {
  return (
    <div className="explorer-filter">
      <label htmlFor={id}>{label}</label>
      <input id={id} type="search" autoComplete="off" value={value} onChange={(event) => onChange(event.target.value)} />
    </div>
  );
}

// ---------------------------------------------------------------------------------------------------------------
// Wiki notes
// ---------------------------------------------------------------------------------------------------------------

interface NoteAnswer {
  readonly path: string;
  readonly busy: boolean;
  readonly note: WikiNoteDto | null;
  readonly error: ErrorDto | null;
}

const LINK_STATE: Record<WikiNoteLinkDto["state"], MessageId> = {
  note: "A note of this wiki.",
  file: "A file of this wiki that is not a note, such as an attachment.",
  folder: "A folder of this wiki.",
  ambiguous: "More than one file has this name, so OAH does not choose one.",
  missing: "No file of the wiki has this name or path. Create the note or fix the link.",
  outside: "The path leaves the wiki folder, so it is not followed.",
};

function Where({ path, line }: { path: string; line: number | null }) {
  return (
    <code translate="no">
      {path}
      {line === null ? "" : ":" + String(line)}
    </code>
  );
}

function LinkCard({ link, onOpen }: { link: WikiNoteLinkDto; onOpen: (path: string) => void }) {
  const t = useT();
  return (
    <>
      <p>
        {t(LINK_STATE[link.state])}{" "}
        {rich(t("Written as {target} on line {line}."), { target: <code translate="no">{link.target}</code>, line: String(link.line) })}
        {link.count > 1 ? " " + t("The note links here {count} times.", { count: String(link.count) }) : ""}
      </p>
      {link.open !== null ? (
        <button type="button" className="tool-save" onClick={() => onOpen(link.open!)}>
          {t("Open this note")}
        </button>
      ) : null}
      {link.state === "ambiguous" ? (
        <>
          <p>{t("Files with this name:")}</p>
          <ul className="explorer-candidates">
            {link.candidates.map((candidate) => (
              <li key={candidate.path}>
                {candidate.open !== null ? (
                  <button type="button" onClick={() => onOpen(candidate.open!)}>
                    {rich(t("Open {path}"), { path: <code translate="no">{candidate.path}</code> })}
                  </button>
                ) : (
                  <code translate="no">{candidate.path}</code>
                )}
              </li>
            ))}
          </ul>
          {link.candidates_total > link.candidates.length ? (
            <p className="muted">{t("And {count} more.", { count: String(link.candidates_total - link.candidates.length) })}</p>
          ) : null}
        </>
      ) : null}
    </>
  );
}

function BacklinkCard({ link, onOpen }: { link: WikiBacklinkDto; onOpen: (path: string) => void }) {
  const t = useT();
  return (
    <>
      <p>
        {link.state === "confirmed"
          ? t("This note links here on line {line}.", { line: String(link.line) })
          : t("This note links on line {line} to a name that more than one file has, so it may mean this note or another.", { line: String(link.line) })}
      </p>
      {link.open !== null ? (
        <button type="button" className="tool-save" onClick={() => onOpen(link.open!)}>
          {t("Open this note")}
        </button>
      ) : null}
    </>
  );
}

/**
 * The note explorer of the Project Wiki panel: the open note above its links and the notes that link to it. Opening
 * a related note puts it in the middle; Back returns along the way taken. One request is in flight at a time and an
 * answer for an older step or another project is dropped.
 */
export function WikiNoteExplorer({
  transport,
  projectId,
  dir,
  note,
  onClose,
}: {
  transport: Transport;
  projectId: string;
  /** The wiki folder to read; `null` reads the one in use. */
  dir: string | null;
  note: string;
  onClose: () => void;
}) {
  const t = useT();
  const ids = useId();
  const [trail, setTrail] = useState<readonly string[]>([note]);
  const [attempt, setAttempt] = useState(0);
  const [answer, setAnswer] = useState<NoteAnswer>({ path: note, busy: true, note: null, error: null });
  const [selected, setSelected] = useState<string | null>(null);
  const [filter, setFilter] = useState("");
  const ticket = useRef(0);
  const focal = useRef<HTMLHeadingElement>(null);
  const current = trail[trail.length - 1] ?? note;

  useEffect(() => {
    const mine = ++ticket.current;
    setAnswer({ path: current, busy: true, note: null, error: null });
    setSelected(null);
    transport.projectWikiNote({ project_id: projectId, input: { dir, note: current } }).then(
      (dto) => {
        if (mine !== ticket.current) return;
        if (dto.project_id !== projectId) {
          setAnswer({ path: current, busy: false, note: null, error: { code: "UI_PROJECT_CHANGED", message: t("The answer was for another project, so it is not used."), hint: null } });
          return;
        }
        setAnswer({ path: current, busy: false, note: dto, error: null });
      },
      (raw: unknown) => {
        if (mine !== ticket.current) return;
        setAnswer({ path: current, busy: false, note: null, error: toErrorDto(raw) });
      },
    );
    return () => {
      ticket.current += 1;
    };
  }, [transport, projectId, dir, current, attempt, t]);

  // A new focal note takes keyboard focus, so a drill-down lands on what was opened.
  const ready = answer.note?.path ?? null;
  useEffect(() => {
    if (ready !== null && !document.activeElement?.closest(".impact-explorer")) focal.current?.focus();
  }, [ready]);

  const open = (path: string) => {
    setFilter("");
    setTrail((now) => (now[now.length - 1] === path ? now : [...now, path]));
  };
  const back = () => setTrail((now) => (now.length > 1 ? now.slice(0, -1) : now));
  const shown = answer.note;
  const noteLinks = shown ? shown.links.filter((link) => link.state === "note" && matches(filter, link.path, link.target)) : [];
  const ambiguous = shown ? shown.links.filter((link) => link.state === "ambiguous" && matches(filter, link.target, ...link.candidates.map((candidate) => candidate.path))) : [];
  const broken = shown ? shown.links.filter((link) => (link.state === "missing" || link.state === "outside") && matches(filter, link.target)) : [];
  const other = shown ? shown.links.filter((link) => (link.state === "file" || link.state === "folder") && matches(filter, link.path, link.target)) : [];
  const linkedHere = shown ? shown.backlinks.filter((link) => link.state === "confirmed" && matches(filter, link.path, link.title)) : [];
  const mayLink = shown ? shown.backlinks.filter((link) => link.state === "ambiguous" && matches(filter, link.path, link.title)) : [];
  const groups: GlyphGroup[] = [
    { key: "out", count: noteLinks.length, tone: "confirmed" },
    { key: "in", count: linkedHere.length, tone: "linked" },
    { key: "maybe", count: ambiguous.length + mayLink.length, tone: "uncertain" },
    { key: "broken", count: broken.length, tone: "broken" },
  ];
  const labels = { out: t("Links to notes"), in: t("Linked from"), maybe: t("Uncertain"), broken: t("Broken") };
  const linkKey = (link: WikiNoteLinkDto) => link.state + ":" + (link.path ?? link.target);
  const missing = answer.error?.code === "OAH_WIKI_NOTE_MISSING";

  return (
    <section className="explorer wiki-explorer" aria-labelledby={ids + "-title"} data-state={answer.busy ? "busy" : answer.error ? "error" : "ready"}>
      <div className="explorer-head">
        <h5 id={ids + "-title"}>{t("Note Explorer")}</h5>
        <div className="tool-settings-actions">
          {trail.length > 1 ? (
            <button type="button" onClick={back}>
              {t("Back")}
            </button>
          ) : null}
          <button type="button" onClick={onClose}>
            {t("Back to Search")}
          </button>
        </div>
      </div>
      {trail.length > 1 ? (
        <ol className="explorer-trail" aria-label={t("Notes opened")}>
          {trail.map((path, index) => (
            <li key={String(index) + path}>
              <code translate="no">{path}</code>
            </li>
          ))}
        </ol>
      ) : null}
      <p className="explorer-status" role="status">
        {answer.busy ? t("Opening {path}…", { path: answer.path }) : ""}
      </p>
      {answer.error ? (
        <div className="explorer-problem" role="alert">
          <p className="status-error">
            {missing ? t("This note is not in the wiki now. It may have been moved or deleted.") : t("The note could not be opened.")}{" "}
            <ErrorLine error={answer.error} />
          </p>
          <div className="tool-settings-actions">
            <button type="button" onClick={() => setAttempt((now) => now + 1)}>
              {t("Try Again")}
            </button>
            {current !== "index.md" ? (
              <button type="button" onClick={() => open("index.md")}>
                {rich(t("Open {path}"), { path: <code translate="no">index.md</code> })}
              </button>
            ) : null}
          </div>
        </div>
      ) : null}
      {shown ? (
        <>
          <div className="explorer-focal" data-note={shown.path}>
            <h6 ref={focal} tabIndex={-1}>
              {shown.title ?? shown.path}
            </h6>
            <p className="muted">
              <code translate="no">{shown.dir}/{shown.path}</code>{" "}
              {t("{links} links out, {backlinks} notes link here.", { links: String(shown.links_total), backlinks: String(shown.backlinks_total) })}
            </p>
            <pre className="explorer-text" tabIndex={0} role="region" aria-label={t("Text of the note")}>
              {shown.text}
            </pre>
            {shown.text_truncated ? <p className="muted">{t("Only the beginning of a long note is shown.")}</p> : null}
          </div>
          <NeighborhoodGlyph groups={groups} />
          <Legend groups={groups} labels={labels} />
          <FilterField id={ids + "-filter"} value={filter} onChange={setFilter} label={t("Filter the relations")} />
          <div className="explorer-groups" key={shown.path}>
            <EvidenceGroup
              id={ids + "-out"}
              title={t("Links to notes")}
              tone="confirmed"
              total={filter ? noteLinks.length : shown.links.filter((link) => link.state === "note").length}
              items={noteLinks}
              keyOf={linkKey}
              render={(link) => <Where path={link.path ?? link.target} line={null} />}
              selected={selected}
              onSelect={setSelected}
              card={(link) => <LinkCard link={link} onOpen={open} />}
              after={shown.links_total > shown.links.length ? <p className="muted">{t("Only the first {count} links are listed.", { count: String(shown.links.length) })}</p> : null}
            />
            <EvidenceGroup
              id={ids + "-in"}
              title={t("Linked from")}
              tone="linked"
              total={linkedHere.length}
              items={linkedHere}
              keyOf={(link) => "in:" + link.path}
              render={(link) => (
                <>
                  <Where path={link.path} line={link.line} />
                  {link.title ? <span className="muted"> {link.title}</span> : null}
                </>
              )}
              selected={selected}
              onSelect={setSelected}
              card={(link) => <BacklinkCard link={link} onOpen={open} />}
              after={shown.backlinks_total > shown.backlinks.length ? <p className="muted">{t("Only the first {count} linking notes are listed.", { count: String(shown.backlinks.length) })}</p> : null}
            />
            <EvidenceGroup
              id={ids + "-maybe-in"}
              title={t("May link here")}
              tone="uncertain"
              total={mayLink.length}
              items={mayLink}
              keyOf={(link) => "maybe:" + link.path}
              render={(link) => <Where path={link.path} line={link.line} />}
              selected={selected}
              onSelect={setSelected}
              card={(link) => <BacklinkCard link={link} onOpen={open} />}
            />
            <EvidenceGroup
              id={ids + "-ambiguous"}
              title={t("Ambiguous links")}
              tone="uncertain"
              total={ambiguous.length}
              items={ambiguous}
              keyOf={linkKey}
              render={(link) => (
                <>
                  <code translate="no">[[{link.target}]]</code>{" "}
                  <span className="muted">{t("{count} files", { count: String(link.candidates_total) })}</span>
                </>
              )}
              selected={selected}
              onSelect={setSelected}
              card={(link) => <LinkCard link={link} onOpen={open} />}
            />
            <EvidenceGroup
              id={ids + "-broken"}
              title={t("Broken links")}
              tone="broken"
              total={broken.length}
              items={broken}
              keyOf={linkKey}
              render={(link) => (
                <>
                  <code translate="no">{link.target}</code> <span className="muted">{link.state === "outside" ? t("leaves the wiki") : t("no such note")}</span>
                </>
              )}
              selected={selected}
              onSelect={setSelected}
              card={(link) => <LinkCard link={link} onOpen={open} />}
            />
            <EvidenceGroup
              id={ids + "-other"}
              title={t("Files and folders")}
              tone="linked"
              total={other.length}
              items={other}
              keyOf={linkKey}
              render={(link) => <Where path={link.path || "."} line={null} />}
              selected={selected}
              onSelect={setSelected}
              card={(link) => <LinkCard link={link} onOpen={open} />}
            />
          </div>
          <p className="muted explorer-coverage">
            {t("Read {files} notes of the wiki for links here.", { files: String(shown.files_scanned) })}
            {shown.skipped_total > 0 ? " " + t("{count} entries were not read (links, unreadable or too large).", { count: String(shown.skipped_total) }) : ""}
            {shown.scan_truncated ? " " + t("The wiki is larger than one read covers, so some links may show as broken and some linking notes may be missing.") : ""}
          </p>
        </>
      ) : null}
    </section>
  );
}

// ---------------------------------------------------------------------------------------------------------------
// Impact Map subjects
// ---------------------------------------------------------------------------------------------------------------

interface QueryAnswer {
  readonly target: string;
  readonly busy: "first" | "more" | null;
  readonly dto: ImpactQueryDto | null;
  readonly rows: readonly ImpactQueryRowDto[];
  readonly error: ErrorDto | null;
  /** A later page was cut from another list (the map or live evidence changed); its rows were not added. */
  readonly changed: boolean;
}

const NO_QUERY: QueryAnswer = { target: "", busy: null, dto: null, rows: [], error: null, changed: false };

const BINDING: Record<ImpactBinding, MessageId> = {
  pin: "Pinned by a gate",
  exec: "Run by a command",
  link: "Linked",
  mention: "Possible",
};

const BINDING_HELP: Record<ImpactBinding, MessageId> = {
  pin: "A gate's check names this file, so that check runs again when it changes.",
  exec: "A command line runs or names this exact path.",
  link: "A deterministic reference: an import, a path, a database definition or a code reference.",
  mention: "Uncertain evidence: a shared name, a graph neighbour or files changed together. Check it before you rely on it.",
};

const LAYER: Record<ImpactLayer, MessageId> = {
  gates: "Gate ledgers",
  lexical: "Text references",
  db: "Database graph",
  wiki: "Wiki",
  graph: "Graphify graph",
  cochange: "Change history",
};

const MAP_STATE: Record<ImpactMapState, MessageId> = {
  fresh: "Current for this checkout",
  stale: "Older than this checkout",
  missing: "Not built",
  no_commit: "No commit yet",
  not_a_repository: "Not a Git repository",
  unavailable: "Unavailable",
};

const MAP_REASON: Record<ImpactMapReason, MessageId> = {
  missing: "No Impact Map is stored for this checkout. Build it, then ask again.",
  unreadable: "The stored Impact Map cannot be read. Refresh it, then ask again.",
  "older-format": "The stored Impact Map uses an older format. Refresh it, then ask again.",
  "tool-changed": "The stored Impact Map was made by another OAH version or with other settings, so it is not read. Refresh it, then ask again.",
  "digest-mismatch": "The stored Impact Map does not match its own checksum, so it is not read. Refresh it, then ask again.",
  "other-worktree": "The stored Impact Map was made for another worktree, so it is not read. Refresh it here, then ask again.",
  changed: "The checkout changed after the map was made. These relations are from the older map; refresh it for current ones.",
};

const GRAPH_COVERAGE: Record<string, MessageId> = {
  absent: "Graphify graph: none, so no graph neighbours.",
  available: "Graphify graph: matches this checkout and adds possible neighbours.",
  stale: "Graphify graph: from another commit, so it is not used.",
  unproven: "Graphify graph: its checkout cannot be verified, so it is not used.",
};

const GROUP_FILTER: Record<"all" | ImpactQueryGroup, MessageId> = {
  all: "All relations",
  confirmed: "Confirmed only",
  linked: "Linked only",
  possible: "Possible only",
};

const TARGET_REFUSAL: Record<string, MessageId> = {
  OAH_IMPACT_TARGET_INVALID: "Name a file inside the project, written with /, or db_table:NAME or db_routine:NAME.",
  OAH_IMPACT_UNKNOWN_ENTITY: "The map's database graph has no such table or routine at this commit.",
  OAH_IMPACT_DB_UNAVAILABLE: "The map found no SQL migrations, so it has no database tables or routines.",
};

function RowLabel({ row }: { row: ImpactQueryRowDto }) {
  const t = useT();
  return (
    <>
      <Where path={row.source} line={row.line} />
      <span className="explorer-badge" data-binding={row.binding}>
        {t(BINDING[row.binding])}
      </span>
      <span className="muted">{t(LAYER[row.layer])}</span>
    </>
  );
}

function RowCard({ row, target, onExplore }: { row: ImpactQueryRowDto; target: string; onExplore: (target: string) => void }) {
  const t = useT();
  // A gate's source is `<ledger>#<gate id>`; the map knows the ledger file, so only that last part is cut.
  const path = row.layer === "gates" ? row.source.replace(/#[^#]*$/, "") : row.source;
  return (
    <>
      <dl className="explorer-facts">
        <dt>{t("Confidence")}</dt>
        <dd>
          {t(BINDING[row.binding])}: {t(BINDING_HELP[row.binding])}
        </dd>
        <dt>{t("Source")}</dt>
        <dd>
          {t(LAYER[row.layer])} <span className="muted">({row.kind})</span>
        </dd>
        <dt>{t("Evidence")}</dt>
        <dd>
          <Where path={row.source} line={row.line} /> <span translate="no">{row.detail}</span>
        </dd>
      </dl>
      <div className="tool-settings-actions">
        {path !== target ? (
          <button type="button" className="tool-save" onClick={() => onExplore(path)}>
            {t("Explore this file")}
          </button>
        ) : null}
        {row.entity ? (
          <button type="button" onClick={() => onExplore(row.entity!)}>
            {rich(t("Explore {entity}"), { entity: <code translate="no">{row.entity}</code> })}
          </button>
        ) : null}
      </div>
    </>
  );
}

function Coverage({ dto, t }: { dto: ImpactQueryDto; t: Translate }) {
  const query = dto.query;
  if (!query) return null;
  const { coverage } = query;
  const items: string[] = [GRAPH_COVERAGE[coverage.graph] ? t(GRAPH_COVERAGE[coverage.graph]!) : ""];
  items.push(
    coverage.gates === "available"
      ? t("Gate ledgers: {count} gates read.", { count: String(coverage.gate_count) })
      : coverage.gates === "invalid"
        ? t("Gate ledgers: one could not be read, so gate pins are left out.")
        : t("Gate ledgers: none in this project."),
  );
  items.push(coverage.db === "available" ? t("Database graph: built from the SQL migrations.") : t("Database graph: no SQL migrations found."));
  items.push(t("Change history: {count} commits.", { count: String(coverage.history) }));
  if (coverage.ambiguous_total > 0) {
    items.push(
      t("Not searched, because too many files share the name: {names}.", {
        names: coverage.ambiguous.map((item) => `${item.name} (${item.files})`).join(", "),
      }),
    );
  }
  if (coverage.sql_unparsed > 0) items.push(t("SQL regions not fully parsed: {count}. Check them by hand.", { count: String(coverage.sql_unparsed) }));
  if (coverage.excluded_total > 0) items.push(t("Linked files the map leaves out: {count}.", { count: String(coverage.excluded_total) }));
  items.push(t("Not included here: the default branch's map and a live search for files the map does not list."));
  return (
    <details className="explorer-coverage-list" data-complete={coverage.complete}>
      <summary>{coverage.complete ? t("Coverage: complete for this map") : t("Coverage: incomplete, see what is left out")}</summary>
      <ul>
        {items.filter(Boolean).map((item) => (
          <li key={item}>{item}</li>
        ))}
      </ul>
    </details>
  );
}

/**
 * The Impact Map explorer: one file or database entity in the middle, its relations below in confirmed, linked and
 * possible groups, read from the stored map one page at a time. A missing, stale or unreadable map keeps its reason
 * and the Refresh action in view. An answer for an older request or another project is dropped.
 */
export function ImpactExplorer({
  transport,
  projectId,
  projectName,
  runs,
  needsBuild = false,
}: {
  transport: Transport;
  projectId: string;
  projectName: string;
  runs: MapRuns;
  /** No map is stored yet, so Build is offered before anything is asked. */
  needsBuild?: boolean;
}) {
  const { t } = useI18n();
  const ids = useId();
  const [text, setText] = useState("");
  const [trail, setTrail] = useState<readonly string[]>([]);
  const [group, setGroup] = useState<ImpactQueryGroup | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [answer, setAnswer] = useState<QueryAnswer>(NO_QUERY);
  const [selected, setSelected] = useState<string | null>(null);
  const [filter, setFilter] = useState("");
  const ticket = useRef(0);
  const focal = useRef<HTMLHeadingElement>(null);
  const run = useMapRun(runs, projectId);
  const current = trail[trail.length - 1] ?? null;

  /** Whether a read is in flight: a map can be large, so a second read never starts beside it. */
  const inFlight = useRef(false);
  const ask = (target: string, offset: number, more: boolean) => {
    const mine = ++ticket.current;
    inFlight.current = true;
    setAnswer((now) => (more ? { ...now, busy: "more", error: null } : { ...NO_QUERY, target, busy: "first" }));
    const settle = () => {
      if (mine !== ticket.current) return false;
      inFlight.current = false;
      return true;
    };
    transport.projectImpactQuery({ project_id: projectId, input: { target, offset, group } }).then(
      (dto) => {
        if (!settle()) return;
        if (dto.project_id !== projectId) {
          setAnswer({ ...NO_QUERY, target, error: { code: "UI_PROJECT_CHANGED", message: t("The answer was for another project, so it is not used."), hint: null } });
          return;
        }
        setAnswer((now) => {
          if (!more) return { ...NO_QUERY, target, dto, rows: dto.query?.rows ?? [] };
          // A later page joins the rows only when it was cut from the very same list: same map, same evidence.
          const before = now.dto?.query?.map_id ?? null;
          const after = dto.query?.map_id ?? null;
          if (before === null || after !== before || dto.query?.target !== now.dto?.query?.target) {
            return { ...now, busy: null, changed: true };
          }
          const seen = new Set(now.rows.map((row) => row.id));
          return { ...now, busy: null, dto, rows: [...now.rows, ...(dto.query?.rows ?? []).filter((row) => !seen.has(row.id))], error: null };
        });
      },
      (raw: unknown) => {
        if (!settle()) return;
        setAnswer((now) => ({ ...now, target, busy: null, error: toErrorDto(raw) }));
      },
    );
  };

  useEffect(() => {
    if (current === null) return;
    setSelected(null);
    ask(current, 0, false);
    return () => {
      ticket.current += 1;
    };
    // `ask` reads the group and project of this render; a new target, group or attempt asks again.
  }, [current, group, attempt, projectId, transport]);

  const ready = answer.dto?.query?.target ?? null;
  useEffect(() => {
    if (ready !== null && !document.activeElement?.closest(".wiki-panel")) focal.current?.focus();
  }, [ready]);

  const explore = (target: string) => {
    if (inFlight.current) return;
    setFilter("");
    setText(target);
    setTrail((now) => (now[now.length - 1] === target ? now : [...now, target]));
  };
  const submit = (event: FormEvent) => {
    event.preventDefault();
    const target = text.trim();
    if (target === "" || inFlight.current) return;
    if (target === current) setAttempt((now) => now + 1);
    else explore(target);
  };
  const again = () => {
    if (!inFlight.current) setAttempt((now) => now + 1);
  };
  const refresh = () => {
    startMapRun(transport, runs, projectId, projectName, "refresh", (end) => {
      if (end.kind === "done") again();
    });
  };

  const dto = answer.dto;
  const query = dto?.query ?? null;
  const rows = answer.rows.filter((row) => matches(filter, row.source, row.detail, row.entity));
  const confirmed = rows.filter((row) => row.binding === "pin" || row.binding === "exec");
  const linked = rows.filter((row) => row.binding === "link");
  const possible = rows.filter((row) => row.binding === "mention");
  const counts = query?.counts ?? { pin: 0, exec: 0, link: 0, mention: 0 };
  const groups: GlyphGroup[] = [
    { key: "confirmed", count: counts.pin + counts.exec, tone: "confirmed" },
    { key: "linked", count: counts.link, tone: "linked" },
    { key: "possible", count: counts.mention, tone: "uncertain" },
  ];
  const labels = { confirmed: t("Confirmed"), linked: t("Linked"), possible: t("Possible") };
  const reason = query?.coverage.map_reason ?? (dto?.state === "missing" || (!dto && needsBuild) ? "missing" : null);
  const refusal = dto?.refusal ?? query?.refusal ?? null;
  const refusalText = refusal ? (TARGET_REFUSAL[refusal] ?? REFUSALS[refusal] ?? null) : null;
  const left = query ? query.matched - answer.rows.length : 0;
  const mapBusy = run.action !== null;
  const card = (row: ImpactQueryRowDto) => <RowCard row={row} target={query?.target ?? ""} onExplore={explore} />;

  return (
    <section className="explorer impact-explorer" tabIndex={-1} aria-labelledby={ids + "-title"} data-state={answer.busy ? "busy" : answer.error ? "error" : dto ? "ready" : "idle"}>
      <h4 id={ids + "-title"}>{t("Impact Map Explorer")}</h4>
      <form className="explorer-ask" role="search" onSubmit={submit}>
        <label htmlFor={ids + "-target"}>{t("File or database entity")}</label>
        <div className="wiki-search-row">
          <input
            id={ids + "-target"}
            type="text"
            autoComplete="off"
            spellCheck={false}
            translate="no"
            placeholder="src/app.py · db_table:orders"
            value={text}
            aria-describedby={ids + "-help"}
            onChange={(event) => setText(event.target.value)}
          />
          <button type="submit" aria-disabled={answer.busy !== null}>
            {t("Explore")}
          </button>
        </div>
        <span id={ids + "-help"} className="muted">
          {t("Reads the stored Impact Map on this computer. Nothing is built, run or sent anywhere.")}
        </span>
      </form>
      {trail.length > 1 ? (
        <div className="tool-settings-actions">
          <button type="button" aria-disabled={answer.busy !== null} onClick={() => (inFlight.current ? undefined : setTrail((now) => now.slice(0, -1)))}>
            {t("Back")}
          </button>
          <ol className="explorer-trail" aria-label={t("Subjects explored")}>
            {trail.map((target, index) => (
              <li key={String(index) + target}>
                <code translate="no">{target}</code>
              </li>
            ))}
          </ol>
        </div>
      ) : null}
      <p className="explorer-status" role="status">
        {answer.busy === "first" ? t("Reading the map for {target}…", { target: answer.target }) : answer.busy === "more" ? t("Reading more relations…") : ""}
      </p>
      {answer.error ? (
        <div className="explorer-problem" role="alert">
          <p className="status-error">
            {t("The Impact Map could not be read.")} <ErrorLine error={answer.error} />
          </p>
          <div className="tool-settings-actions">
            <button type="button" onClick={again}>
              {t("Try Again")}
            </button>
          </div>
        </div>
      ) : null}
      {dto && refusal && !query?.known ? (
        <p className="status-error" data-refusal={refusal}>
          {refusalText ? t(refusalText) : t("OAH could not complete the Impact Map operation.")} <span translate="no">{refusal}</span>
        </p>
      ) : null}
      {reason ? (
        <div className="explorer-problem" data-map={dto?.state ?? ""} data-reason={reason}>
          <p className={reason === "changed" ? "notice" : "status-error"}>{t(MAP_REASON[reason])}</p>
          <div className="tool-settings-actions">
            <button type="button" className="tool-save" aria-disabled={mapBusy} onClick={() => (mapBusy ? undefined : refresh())}>
              {mapBusy ? t("Building the map locally…") : reason === "missing" ? t("Build Impact Map") : t("Refresh Impact Map")}
            </button>
            {dto ? (
              <button type="button" onClick={again}>
                {t("Try Again")}
              </button>
            ) : null}
          </div>
        </div>
      ) : null}
      {query && !query.known && !refusal && query.kind === "file" && dto?.state !== "missing" && !reason ? (
        <p className="notice" data-unknown>
          {t("This file is not in the stored map. If it is new, refresh the map; otherwise check the path.")}
        </p>
      ) : null}
      {query && query.known ? (
        <>
          <div className="explorer-focal" data-target={query.target}>
            <h6 ref={focal} tabIndex={-1}>
              <code translate="no">{query.target}</code>
            </h6>
            <p className="muted">
              {query.kind === "file" ? t("File") : query.kind === "db-routine" ? t("Database routine") : query.kind === "db-grant" ? t("Database grant") : t("Database table")}
              {query.file_kind ? " · " + query.file_kind : ""} · {t("Map:")} {t(MAP_STATE[query.coverage.map])} ·{" "}
              {t("{count} relations", { count: String(query.total) })}
            </p>
          </div>
          <NeighborhoodGlyph groups={groups} />
          <Legend groups={groups} labels={labels} />
          <div className="explorer-tools">
            <FilterField id={ids + "-filter"} value={filter} onChange={setFilter} label={t("Filter the loaded relations")} />
            <div className="explorer-filter">
              <label htmlFor={ids + "-group"}>{t("Show")}</label>
              <select
                id={ids + "-group"}
                value={group ?? "all"}
                aria-disabled={answer.busy !== null}
                onChange={(event) => {
                  if (inFlight.current) return;
                  setGroup(event.target.value === "all" ? null : (event.target.value as ImpactQueryGroup));
                }}
              >
                {(Object.keys(GROUP_FILTER) as ("all" | ImpactQueryGroup)[]).map((key) => (
                  <option key={key} value={key}>
                    {t(GROUP_FILTER[key])}
                  </option>
                ))}
              </select>
            </div>
          </div>
          <div className="explorer-groups" key={query.target + ":" + (group ?? "all")}>
            <EvidenceGroup id={ids + "-confirmed"} title={t("Confirmed")} tone="confirmed" total={filter ? confirmed.length : counts.pin + counts.exec} items={confirmed} keyOf={(row) => row.id} render={(row) => <RowLabel row={row} />} selected={selected} onSelect={setSelected} card={card} />
            <EvidenceGroup id={ids + "-linked"} title={t("Linked")} tone="linked" total={filter ? linked.length : counts.link} items={linked} keyOf={(row) => row.id} render={(row) => <RowLabel row={row} />} selected={selected} onSelect={setSelected} card={card} />
            <EvidenceGroup id={ids + "-possible"} title={t("Possible")} tone="uncertain" total={filter ? possible.length : counts.mention} items={possible} keyOf={(row) => row.id} render={(row) => <RowLabel row={row} />} selected={selected} onSelect={setSelected} card={card} />
          </div>
          {query.total === 0 ? <p className="muted">{t("The map has no relations for this subject.")}</p> : null}
          {answer.changed ? (
            <div className="explorer-problem" data-map-changed>
              <p className="notice" role="status">
                {t("The relations changed after the first page, so the new rows were not added to these. Reload to start again from the first page.")}
              </p>
              <div className="tool-settings-actions">
                <button type="button" className="tool-save" onClick={again}>
                  {t("Reload from the First Page")}
                </button>
              </div>
            </div>
          ) : left > 0 ? (
            <div className="tool-settings-actions">
              <button type="button" className="explorer-more" aria-disabled={answer.busy !== null} onClick={() => (inFlight.current ? undefined : ask(query.target, answer.rows.length, true))}>
                {t("Load {count} more from the map", { count: String(Math.min(left, query.page)) })}
              </button>
              <span className="muted">{t("{loaded} of {total} loaded.", { loaded: String(answer.rows.length), total: String(query.matched) })}</span>
            </div>
          ) : null}
          <Coverage dto={dto!} t={t} />
        </>
      ) : null}
    </section>
  );
}
