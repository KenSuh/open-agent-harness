import { useCallback, useEffect, useId, useRef, useState, type FormEvent } from "react";
import { isInstallable, needsAcknowledgement } from "./confirmation";
import type {
  AgentId,
  CustomLabelDto,
  ErrorDto,
  InstalledSkillDto,
  InstalledSkillManagementDto,
  InstalledSkillTarget,
  ItemMetaKind,
  LabelColorToken,
  LinkedSkillSourceDto,
  ReviewResultDto,
  UsageStatsDto,
} from "./contract";
import type { PluginDto } from "./pluginContract";
import { HEADLINE, SourceFacts, WarningList } from "./explore";
import { useI18n, useT, type Locale, type MessageId, type Translate } from "./i18n";
import { reviewOnce } from "./reviewOnce";
import { toErrorDto, type Transport } from "./transport/types";
import { parseTarget } from "./useReview";

export type UsageFilterMode = "all" | "most-used" | "recently-used" | "unused";

export const DIALKIT_PALETTE: ReadonlyArray<{
  readonly token: LabelColorToken;
  readonly label: MessageId;
  readonly hex: string;
}> = [
  { token: "slate", label: "Slate", hex: "#94a3b8" },
  { token: "blue", label: "Blue", hex: "#3b82f6" },
  { token: "emerald", label: "Emerald", hex: "#10b981" },
  { token: "amber", label: "Amber", hex: "#f59e0b" },
  { token: "rose", label: "Rose", hex: "#f43f5e" },
  { token: "violet", label: "Violet", hex: "#8b5cf6" },
  { token: "cyan", label: "Cyan", hex: "#06b6d4" },
  { token: "orange", label: "Orange", hex: "#f97316" },
];

const PALETTE_HEX: Readonly<Record<string, string>> = Object.fromEntries(
  DIALKIT_PALETTE.map((entry) => [entry.token, entry.hex]),
);

const HEX_COLOR = /^#[0-9a-f]{6}$/i;

export function labelColorHex(color: string): string {
  const key = color.trim().toLowerCase();
  if (Object.hasOwn(PALETTE_HEX, key)) return PALETTE_HEX[key]!;
  if (HEX_COLOR.test(key)) return key;
  return "#94a3b8";
}

export const MAX_LABELS_PER_ITEM = 8;

export function skillMetaKey(
  skill: Pick<InstalledSkillDto, "meta_key" | "scope" | "engine" | "name" | "location">,
): string {
  return skill.meta_key ?? `skill:${skill.scope}:${skill.engine}:${skill.location}`;
}

export function pluginMetaKey(
  agent: AgentId,
  plugin: Pick<PluginDto, "meta_key" | "id" | "scope"> | string,
  projectId?: string | null,
): string {
  if (typeof plugin === "string") return `plugin:${agent}:${plugin}`;
  if (plugin.meta_key) return plugin.meta_key;
  if (plugin.scope && plugin.scope !== "user" && plugin.scope !== "built-in") {
    return `plugin:${agent}:${plugin.scope}:${projectId ?? ""}:${plugin.id}`;
  }
  return `plugin:${agent}:${plugin.id}`;
}

export interface LabelOverrideEntry<Scope = undefined> {
  readonly labels: readonly CustomLabelDto[];
  readonly seq: number;
  readonly scope?: Scope;
}

/**
 * Reconciles confirmed label saves against concurrent inventory reads by monotonic sequence.
 * A read that began before a save resolved can never overwrite that save's confirmed labels;
 * only a read started strictly after the save completed retires the local override.
 */
export function useLabelOverrides<Scope = undefined>() {
  const clockRef = useRef(0);
  const [overrides, setOverrides] = useState<Record<string, LabelOverrideEntry<Scope>>>({});

  const beginRead = useCallback(() => ++clockRef.current, []);

  const recordSaved = useCallback((key: string, labels: readonly CustomLabelDto[], scope?: Scope) => {
    const seq = ++clockRef.current;
    setOverrides((prev) => ({ ...prev, [key]: { labels, seq, scope } }));
  }, []);

  const reconcileRead = useCallback((readSeq: number, scope?: Scope) => {
    setOverrides((prev) => {
      let changed = false;
      const next: Record<string, LabelOverrideEntry<Scope>> = {};
      for (const [key, entry] of Object.entries(prev)) {
        const sameScope = scope === undefined || entry.scope === scope;
        if (sameScope && entry.seq <= readSeq) {
          changed = true;
        } else {
          next[key] = entry;
        }
      }
      return changed ? next : prev;
    });
  }, []);

  const labelsFor = useCallback(
    (key: string, fallback: readonly CustomLabelDto[] | undefined): readonly CustomLabelDto[] =>
      overrides[key]?.labels ?? fallback ?? [],
    [overrides],
  );

  return { beginRead, recordSaved, reconcileRead, labelsFor };
}

export function formatLastUsed(t: Translate, locale: Locale, iso: string | null | undefined, nowMs: number = Date.now()): string {
  if (!iso) return t("Never used");
  const parsed = Date.parse(iso);
  if (Number.isNaN(parsed)) return iso;
  const deltaMs = Math.max(0, nowMs - parsed);
  if (deltaMs < 60_000) return t("Just now");
  if (deltaMs < 3_600_000) return t("{minutes}m ago", { minutes: Math.floor(deltaMs / 60_000) });
  if (deltaMs < 86_400_000) return t("{hours}h ago", { hours: Math.floor(deltaMs / 3_600_000) });
  const days = Math.floor(deltaMs / 86_400_000);
  if (days < 14) return t("{days}d ago", { days });
  return new Intl.DateTimeFormat(locale === "ko" ? "ko-KR" : "en-US", {
    year: "numeric",
    month: "short",
    day: "numeric",
  }).format(parsed);
}

export interface DistinctLabel {
  readonly key: string;
  readonly text: string;
  readonly color: string;
  readonly count: number;
}

export function collectDistinctLabels<T>(
  items: readonly T[],
  getLabels: (item: T) => readonly CustomLabelDto[],
): DistinctLabel[] {
  const byKey = new Map<string, { text: string; color: string; count: number }>();
  for (const item of items) {
    const seen = new Set<string>();
    for (const label of getLabels(item)) {
      const key = label.text.trim().toLowerCase();
      if (!key || seen.has(key)) continue;
      seen.add(key);
      const existing = byKey.get(key);
      if (existing) {
        existing.count += 1;
      } else {
        byKey.set(key, { text: label.text.trim(), color: label.color, count: 1 });
      }
    }
  }
  return Array.from(byKey.entries())
    .map(([key, value]) => ({ key, ...value }))
    .sort((a, b) => b.count - a.count || a.text.localeCompare(b.text));
}

function usageTimestampMs(usage: UsageStatsDto | null | undefined): number {
  const iso = usage?.last_used_at;
  if (!iso) return -1;
  const parsed = Date.parse(iso);
  return Number.isNaN(parsed) ? -1 : parsed;
}

export function filterAndSortItems<T>(
  items: readonly T[],
  options: {
    readonly usageFilter: UsageFilterMode;
    readonly labelFilter: string | null;
    readonly getUsage: (item: T) => UsageStatsDto | null | undefined;
    readonly getLabels: (item: T) => readonly CustomLabelDto[];
    readonly getName: (item: T) => string;
  },
): T[] {
  const { usageFilter, labelFilter, getUsage, getLabels, getName } = options;
  const labelFiltered =
    labelFilter === null
      ? [...items]
      : items.filter((item) => getLabels(item).some((label) => label.text.trim().toLowerCase() === labelFilter));

  switch (usageFilter) {
    case "all":
      return labelFiltered;
    case "most-used":
      return [...labelFiltered].sort((a, b) => {
        const diff = (getUsage(b)?.count ?? -1) - (getUsage(a)?.count ?? -1);
        if (diff !== 0) return diff;
        const timeDiff = usageTimestampMs(getUsage(b)) - usageTimestampMs(getUsage(a));
        if (timeDiff !== 0) return timeDiff;
        return getName(a).localeCompare(getName(b));
      });
    case "recently-used":
      return labelFiltered
        .filter((item) => {
          const iso = getUsage(item)?.last_used_at;
          return typeof iso === "string" && iso.length > 0;
        })
        .sort((a, b) => {
          const timeDiff = usageTimestampMs(getUsage(b)) - usageTimestampMs(getUsage(a));
          if (timeDiff !== 0) return timeDiff;
          const diff = (getUsage(b)?.count ?? 0) - (getUsage(a)?.count ?? 0);
          if (diff !== 0) return diff;
          return getName(a).localeCompare(getName(b));
        });
    case "unused":
      return labelFiltered.filter((item) => {
        const usage = getUsage(item);
        return usage !== null && usage !== undefined && usage.count === 0;
      });
  }
}

export function DialKitControlDeck({
  usageFilter,
  onUsageFilter,
  usageAriaLabel,
  totalCount,
  recentCount,
  unusedCount,
  distinctLabels,
  labelFilter,
  onLabelFilter,
}: {
  usageFilter: UsageFilterMode;
  onUsageFilter: (next: UsageFilterMode) => void;
  usageAriaLabel: string;
  totalCount: number;
  recentCount: number;
  unusedCount: number;
  distinctLabels: readonly DistinctLabel[];
  labelFilter: string | null;
  onLabelFilter: (next: string | null) => void;
}) {
  const t = useT();
  const segments: ReadonlyArray<{ readonly id: UsageFilterMode; readonly label: string; readonly count?: number }> = [
    { id: "all", label: t("All"), count: totalCount },
    { id: "most-used", label: t("Most used") },
    { id: "recently-used", label: t("Recently used"), count: recentCount },
    { id: "unused", label: t("Unused (0)"), count: unusedCount },
  ];

  return (
    <div className="dk-deck">
      <div className="dk-segmented" role="group" aria-label={usageAriaLabel}>
        {segments.map((seg) => (
          <button
            key={seg.id}
            type="button"
            className="dk-seg-btn"
            data-usage-filter={seg.id}
            aria-pressed={usageFilter === seg.id}
            onClick={() => onUsageFilter(seg.id)}
          >
            <span>{seg.label}</span>
            {seg.count !== undefined ? (
              <span className="dk-seg-count" aria-hidden="true">
                {seg.count.toLocaleString()}
              </span>
            ) : null}
          </button>
        ))}
      </div>
      {distinctLabels.length > 0 || labelFilter !== null ? (
        <div className="dk-label-filter-bar" role="group" aria-label={t("Filter by label")}>
          <button
            type="button"
            className="dk-filter-pill"
            data-label-filter="all"
            aria-pressed={labelFilter === null}
            onClick={() => onLabelFilter(null)}
          >
            {t("All labels")}
          </button>
          {distinctLabels.map((label) => (
            <button
              key={label.key}
              type="button"
              className="dk-filter-pill"
              data-label-filter={label.key}
              aria-pressed={labelFilter === label.key}
              onClick={() => onLabelFilter(labelFilter === label.key ? null : label.key)}
            >
              <span
                className="dk-dot"
                aria-hidden="true"
                style={{ backgroundColor: labelColorHex(label.color) }}
              />
              <span>{label.text}</span>
              <span className="dk-seg-count" aria-hidden="true">
                {label.count}
              </span>
            </button>
          ))}
        </div>
      ) : null}
    </div>
  );
}

export function UsageTelemetryStrip({
  nameId,
  usage,
  maxCount,
}: {
  nameId?: string;
  usage: UsageStatsDto | null | undefined;
  maxCount: number;
}) {
  const { t, locale } = useI18n();
  const available = usage !== null && usage !== undefined;
  const count = available ? usage.count : 0;
  const denom = Math.max(1, maxCount);
  const pct = available && count > 0 ? Math.max(8, Math.min(100, Math.round((count / denom) * 100))) : 0;
  const countText = !available
    ? t("Usage unavailable")
    : count === 0
      ? t("0 calls")
      : count === 1
        ? t("1 call")
        : t("{count} calls", { count });
  const lastUsedText = available ? formatLastUsed(t, locale, usage.last_used_at) : t("Telemetry unavailable");

  return (
    <div
      className="dk-telemetry"
      data-usage-count={available ? count : undefined}
      data-telemetry={available ? "available" : "unavailable"}
    >
      {available ? (
        <div
          className="dk-usage-bar"
          role="meter"
          aria-label={t("Usage")}
          aria-describedby={nameId}
          aria-valuemin={0}
          aria-valuemax={denom}
          aria-valuenow={count}
        >
          <span className="dk-usage-fill" style={{ width: `${pct}%` }} />
        </div>
      ) : (
        <span className="dk-usage-unavailable" aria-hidden="true" />
      )}
      <span
        className="dk-count-badge"
        data-unused={available && count === 0 ? "true" : undefined}
        data-unavailable={!available ? "true" : undefined}
      >
        {countText}
      </span>
      <span className="dk-last-used" title={available ? (usage.last_used_at ?? undefined) : undefined}>
        {lastUsedText}
      </span>
    </div>
  );
}

export function ItemLabelBar({
  metaKey,
  kind,
  nameId,
  labels,
  transport,
  onSaved,
}: {
  metaKey: string;
  kind: ItemMetaKind;
  nameId?: string;
  labels: readonly CustomLabelDto[];
  transport: Transport;
  onSaved: (next: readonly CustomLabelDto[]) => void;
}) {
  const t = useT();
  const inputId = useId();
  const [open, setOpen] = useState(false);
  const [draftText, setDraftText] = useState("");
  const [draftColor, setDraftColor] = useState<LabelColorToken>("blue");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<ErrorDto | null>(null);

  const persist = async (nextLabels: readonly CustomLabelDto[]): Promise<boolean> => {
    setSaving(true);
    setError(null);
    try {
      const saved = await transport.skillPluginMetaSetLabels({
        key: metaKey,
        kind,
        labels: nextLabels,
      });
      onSaved(saved.labels);
      return true;
    } catch (err) {
      setError(toErrorDto(err));
      return false;
    } finally {
      setSaving(false);
    }
  };

  const atLimit = labels.length >= MAX_LABELS_PER_ITEM;

  const addLabel = async (event: FormEvent) => {
    event.preventDefault();
    if (saving) return;
    const trimmed = draftText.trim();
    if (!trimmed) return;
    const exists = labels.some((entry) => entry.text.trim().toLowerCase() === trimmed.toLowerCase());
    if (!exists && labels.length >= MAX_LABELS_PER_ITEM) {
      setError({
        code: "OAH_CONFIG_INVALID",
        message: t("At most {max} labels are allowed per item.", { max: MAX_LABELS_PER_ITEM }),
        hint: t("Remove a label before adding a new one."),
      });
      return;
    }
    const next = exists
      ? labels.map((entry) =>
          entry.text.trim().toLowerCase() === trimmed.toLowerCase()
            ? { text: trimmed, color: draftColor }
            : entry,
        )
      : [...labels, { text: trimmed, color: draftColor }];
    if (await persist(next)) {
      setDraftText("");
    }
  };

  const removeLabel = async (textToRemove: string) => {
    if (saving) return;
    const target = textToRemove.trim().toLowerCase();
    const next = labels.filter((entry) => entry.text.trim().toLowerCase() !== target);
    await persist(next);
  };

  return (
    <div className="dk-label-row" data-meta-key={metaKey}>
      {labels.map((label) => (
        <span key={label.text.toLowerCase()} className="dk-pill" data-label={label.text} data-color={label.color}>
          <span
            className="dk-dot"
            aria-hidden="true"
            style={{ backgroundColor: labelColorHex(label.color) }}
          />
          <span>{label.text}</span>
        </span>
      ))}
      <details className="dk-label-disclosure" open={open}>
        <summary
          className="dk-label-trigger"
          data-label-toggle={metaKey}
          onClick={(event) => {
            event.preventDefault();
            setOpen((prev) => !prev);
            setError(null);
          }}
        >
          {labels.length > 0 ? t("Edit labels") : t("+ Label")}
        </summary>
        {open ? (
          <div className="dk-label-editor" role="group" aria-label={t("Labels")} aria-describedby={nameId}>
            {labels.length > 0 ? (
              <div className="dk-editor-existing">
                {labels.map((label) => (
                  <span key={label.text.toLowerCase()} className="dk-pill dk-pill-editable">
                    <span
                      className="dk-dot"
                      aria-hidden="true"
                      style={{ backgroundColor: labelColorHex(label.color) }}
                    />
                    <span>{label.text}</span>
                    <button
                      type="button"
                      className="dk-pill-remove"
                      disabled={saving}
                      aria-label={t("Remove label {label}", { label: label.text })}
                      onClick={() => void removeLabel(label.text)}
                    >
                      ×
                    </button>
                  </span>
                ))}
              </div>
            ) : null}
            <div className="dk-swatches" role="group" aria-label={t("Label color")}>
              {DIALKIT_PALETTE.map((swatch) => (
                <button
                  key={swatch.token}
                  type="button"
                  className="dk-swatch"
                  data-swatch={swatch.token}
                  aria-label={t(swatch.label)}
                  aria-pressed={draftColor === swatch.token}
                  disabled={saving}
                  onClick={() => setDraftColor(swatch.token)}
                >
                  <span className="dk-swatch-dot" aria-hidden="true" style={{ backgroundColor: swatch.hex }} />
                  {draftColor === swatch.token ? <span className="dk-swatch-mark" aria-hidden="true">✓</span> : null}
                </button>
              ))}
            </div>
            <form className="dk-label-form" onSubmit={(event) => void addLabel(event)}>
              <label className="visually-hidden" htmlFor={inputId}>
                {t("Tag name")}
              </label>
              <input
                id={inputId}
                type="text"
                maxLength={32}
                placeholder={t("Add tag…")}
                value={draftText}
                disabled={saving}
                onChange={(event) => setDraftText(event.target.value)}
              />
              <button type="submit" className="dk-label-submit" disabled={saving || draftText.trim().length === 0}>
                {t("Add label")}
              </button>
            </form>
            <p className="muted dk-editor-limit" data-label-limit="">
              {t("{count} / {max} labels", { count: labels.length, max: MAX_LABELS_PER_ITEM })}
              {atLimit
                ? ` · ${t("Maximum {max} labels reached. Remove one to add another, or enter an existing name to change its color.", { max: MAX_LABELS_PER_ITEM })}`
                : null}
            </p>
            {saving ? (
              <p className="muted dk-editor-status" role="status">
                {t("Saving labels…")}
              </p>
            ) : null}
            {error ? <ActionError error={error} /> : null}
          </div>
        ) : null}
      </details>
    </div>
  );
}

function parseSource(input: string): ReturnType<typeof parseTarget> {
  const text = input.trim();
  if (!text.includes("://")) return parseTarget(text);
  const invalid = { ok: false, message: "Paste a GitHub link to the skill folder or its SKILL.md file." } as const;
  try {
    const url = new URL(text);
    if (url.origin !== "https://github.com" || url.username || url.password) return invalid;
    const [owner, repo, kind, ref, ...folder] = url.pathname.slice(1).replace(/\/$/, "").split("/");
    if (!owner || !repo || !ref || (kind !== "tree" && kind !== "blob")) return invalid;
    const decoded = folder.map((part) => decodeURIComponent(part));
    if (decoded.some((part) => /[\\/]/.test(part) || part === "." || part === "..")) return invalid;
    if (kind === "blob" && decoded.pop() !== "SKILL.md") return invalid;
    if (decoded.length === 0) return invalid;
    return parseTarget([owner, repo, ...decoded].join("/"));
  } catch {
    return invalid;
  }
}

function ActionError({ error }: { error: ErrorDto }) {
  return <p className="error-box" role="alert">{error.message}{error.hint ? ` ${error.hint}` : null}</p>;
}

function SourceRegistration({
  transport, target, detail, onCancel, onRegistered,
}: {
  transport: Transport;
  target: InstalledSkillTarget;
  detail: InstalledSkillManagementDto;
  onCancel(): void;
  onRegistered(source: LinkedSkillSourceDto): void;
}) {
  const linkId = useId();
  const [input, setInput] = useState(detail.source ? `${detail.source.repo}/${detail.source.path}` : "");
  const [result, setResult] = useState<ReviewResultDto | null>(null);
  const [error, setError] = useState<ErrorDto | null>(null);
  const [invalid, setInvalid] = useState<string | null>(null);
  const [busy, setBusy] = useState<"review" | "register" | null>(null);
  const [acknowledged, setAcknowledged] = useState(false);
  const warnings = result !== null && needsAcknowledgement(result);

  const review = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (busy !== null) return;
    const parsed = parseSource(input);
    if (!parsed.ok) {
      setInvalid(parsed.message);
      return;
    }
    setError(null);
    setInvalid(null);
    setResult(null);
    setAcknowledged(false);
    setBusy("review");
    try {
      setResult(await reviewOnce(transport, parsed.target.repo, parsed.target.path));
    } catch (error) {
      setError(toErrorDto(error));
    } finally {
      setBusy(null);
    }
  };

  const register = async () => {
    if (busy !== null || result === null || !isInstallable(result) || (warnings && !acknowledged)) return;
    setError(null);
    setBusy("register");
    try {
      onRegistered(await transport.registerSkillSource({
        target, revision: detail.revision, review_id: result.record.id, acknowledge_warnings: acknowledged,
      }));
    } catch (error) {
      setError(toErrorDto(error));
    } finally {
      setBusy(null);
    }
  };

  return (
    <div className="review-form">
      <form className="review-form" onSubmit={review} noValidate>
        <label htmlFor={linkId}>GitHub skill link</label>
        <p id={`${linkId}-help`} className="muted">
          Paste the folder or SKILL.md link, or enter <code>owner/repo/folder</code>. OAH reviews the repository’s default branch.
        </p>
        <div className="review-form-row">
          <input id={linkId} aria-describedby={`${linkId}-help`} aria-invalid={invalid !== null}
            value={input} disabled={busy !== null} onChange={(event) => {
              setInput(event.target.value);
              setResult(null);
              setError(null);
              setInvalid(null);
            }} />
          <button type="submit" disabled={busy !== null}>Review source</button>
        </div>
      </form>
      {invalid ? <p className="error-box" role="alert">{invalid}</p> : null}
      {busy ? <p role="status">{busy === "review" ? "Reviewing GitHub source…" : "Registering GitHub source…"}</p> : null}
      {result ? (
        <section className="review-result" aria-label="Reviewed GitHub source" data-result={result.gate.result}>
          <h3>{HEADLINE[result.gate.result]}</h3>
          <dl className="agent-facts"><SourceFacts source={result.record.source} /></dl>
          <WarningList result={result} />
          {warnings && isInstallable(result) ? (
            <label><input type="checkbox" checked={acknowledged} onChange={(event) => setAcknowledged(event.target.checked)} /> I acknowledge the review warnings.</label>
          ) : null}
        </section>
      ) : null}
      {error ? <ActionError error={error} /> : null}
      <div className="review-form-row">
        <button type="button" onClick={onCancel} disabled={busy !== null}>Cancel</button>
        {result && isInstallable(result) ? (
          <button type="button" onClick={register} disabled={busy !== null || (warnings && !acknowledged)}>Register Git source</button>
        ) : null}
      </div>
    </div>
  );
}

function ManagementPanel({
  target, name, transport, labels, onRegistered, onRemoved,
}: {
  target: InstalledSkillTarget;
  name: string;
  transport: Transport;
  labels: Record<AgentId, string>;
  onRegistered(source: LinkedSkillSourceDto): void;
  onRemoved(archive: string): void;
}) {
  const [detail, setDetail] = useState<InstalledSkillManagementDto | null>(null);
  const [error, setError] = useState<ErrorDto | null>(null);
  const [mode, setMode] = useState<"actions" | "source" | "remove">("actions");
  const [removing, setRemoving] = useState(false);
  const [retry, setRetry] = useState(0);
  const cancel = useRef<HTMLButtonElement>(null);
  const { location, project } = target;

  useEffect(() => {
    let current = true;
    transport.inspectInstalledSkill({ location, project }).then(
      (value) => { if (current) setDetail(value); },
      (error) => { if (current) setError(toErrorDto(error)); },
    );
    return () => { current = false; };
  }, [location, project, retry, transport]);
  useEffect(() => {
    if (mode === "remove") cancel.current?.focus();
  }, [mode]);

  const reload = () => {
    setDetail(null);
    setError(null);
    setMode("actions");
    setRetry((value) => value + 1);
  };

  if (detail === null) return error ? (
    <div><ActionError error={error} /><button type="button" onClick={reload}>Retry</button></div>
  ) : <p role="status">Checking the installed folder…</p>;

  const shared = detail.agents.length > 1;
  const remove = async () => {
    if (removing) return;
    setRemoving(true);
    setError(null);
    try {
      const { archive } = await transport.removeInstalledSkill({
        target, revision: detail.revision, confirm_shared: shared,
      });
      onRemoved(archive);
      reload();
    } catch (error) {
      setError(toErrorDto(error));
    } finally {
      setRemoving(false);
    }
  };

  return (
    <section className="review-result review-form" aria-label={`Manage ${name}`}>
      {mode === "source" ? (
        <SourceRegistration target={target} detail={detail} transport={transport}
          onCancel={() => setMode("actions")} onRegistered={(source) => {
            onRegistered(source);
            reload();
          }} />
      ) : mode === "remove" ? (
        <div className="review-form" role="group" aria-label="Confirm skill removal">
          <h3>{shared ? "Remove this shared skill for all its agents?" : "Remove this skill?"}</h3>
          <p><strong>{name}</strong> · <code>{detail.location}</code></p>
          <p>Agents using this path: {detail.agents.map((id) => labels[id]).join(", ")}.</p>
          <p className="muted">The folder will move to a recovery location.</p>
          {error ? <ActionError error={error} /> : null}
          <div className="review-form-row">
            <button ref={cancel} type="button" disabled={removing} onClick={() => { setMode("actions"); setError(null); }}>Cancel</button>
            <button type="button" className="skill-remove" disabled={removing || error !== null} onClick={remove}>
              {shared ? "Remove for all agents" : "Remove skill"}
            </button>
            {error ? <button type="button" onClick={reload}>Refresh skill details</button> : null}
          </div>
          {removing ? <p role="status">Removing skill…</p> : null}
        </div>
      ) : (
        <>
          {detail.source ? (
            <dl className="agent-facts">
              <dt>Git source</dt><dd>{detail.source.repo}/{detail.source.path}</dd>
              <dt>Reviewed commit</dt><dd><code>{detail.source.commit}</code></dd>
              <dt>Updates</dt><dd>{detail.source.updates_in_oah ? "Managed in OAH" : "Source registered for reference"}</dd>
            </dl>
          ) : null}
          <div className="review-form-row">
            {!detail.source?.updates_in_oah ? <button type="button" onClick={() => setMode("source")}>
              {detail.source ? "Change Git source" : "Register Git source"}
            </button> : null}
            <button type="button" onClick={() => setMode("remove")}>Remove…</button>
          </div>
        </>
      )}
    </section>
  );
}

export function InstalledSkillActions(props: Parameters<typeof ManagementPanel>[0]) {
  const [open, setOpen] = useState(false);
  return (
    <div className="review-form">
      <div>
        <button type="button" aria-expanded={open} onClick={() => setOpen((value) => !value)}>
          {open ? "Close management" : "Manage…"}
        </button>
      </div>
      {open ? <ManagementPanel {...props} /> : null}
    </div>
  );
}
