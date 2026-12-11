// 한국어: Jev 기기 동의·키·연결 점검의 단일 호출 계약 — `project_jev_action` 의 요청(엄격한 태그 유니온)과 응답(액션 태그 봉투) 및 응답 검증기. 응답 형식에 키 값을 담을 자리가 없다.

/** The six actions that carry no value, the two that carry a preview token, and the one that carries the key. */
export type JevPlainKind = "status" | "prepare" | "disable" | "key-state" | "delete-key" | "prepare-test";
export type JevTokenKind = "enable" | "test";
export type JevAction = JevPlainKind | JevTokenKind | "store-key" | JevAutoKind;
/** The device-wide automatic Jev preference: read, turn on, turn off. None of them approves a project or sends anything. */
export type JevAutoKind = "auto-status" | "auto-enable" | "auto-disable";

/** `project_jev_action`'s `input`. Only `store-key` can carry a key, and only that invocation ever does. */
export type JevInput =
  | { kind: JevPlainKind }
  | { kind: "prepare"; scopes?: readonly JevScopeName[] }
  | { kind: JevTokenKind; token: string }
  | { kind: "store-key"; key: string };

/** The four features a project can approve. The app's review action always names its selection. */
export type JevScopeName = "impact" | "skills" | "difficulty" | "model";
export const JEV_SCOPES: readonly JevScopeName[] = ["impact", "skills", "difficulty", "model"];
export const isJevScopeName = (value: string): value is JevScopeName => (JEV_SCOPES as readonly string[]).includes(value);

/**
 * `prepare` without `scopes` keeps its old Impact-only meaning; the app always passes its selection. No project
 * input can carry a key.
 */
export type JevProjectInput =
  | { kind: "status" | "disable" }
  | { kind: "prepare"; scopes?: readonly JevScopeName[] }
  | { kind: "enable"; token: string };
export type JevDeviceInput = { kind: "key-state" | "delete-key" | "prepare-test" }
  | { kind: JevAutoKind }
  | { kind: "test"; token: string }
  | { kind: "store-key"; key: string };

/** The one argument `req` of the command `project_jev_action`. */
export interface JevActionReq {
  readonly project_id: string;
  readonly input: JevProjectInput;
}

/** Where a request would go. Text only: it is never a link or an address the UI can open. */
export interface JevDestination {
  readonly kind: "official" | "custom" | "refused";
  readonly url: string;
  readonly model: string;
}

export type JevConsent = "none" | "enabled" | "disabled" | "consent-stale" | "device-state";
export type JevDeviceKey = "present" | "missing" | "locked" | "denied" | "unsupported" | "error";

/** What one approval scope sends, as core words it; `state` appears on a status answer only. */
export interface JevScope {
  readonly scope: string;
  readonly title?: string;
  readonly sends?: readonly string[];
  readonly labels?: readonly string[];
  readonly never?: readonly string[];
  readonly bounds?: Readonly<Record<string, string | number>>;
  readonly state?: "granted" | "consent-stale";
}

export interface JevKeyState {
  readonly environment: boolean;
  readonly device: JevDeviceKey;
}

/** The optional safe fields of an answer. There is no field that can hold a key. */
export interface JevFields {
  readonly message?: string;
  readonly destination?: JevDestination;
  readonly consent?: JevConsent;
  readonly scopes?: readonly JevScope[];
  readonly token?: string;
  readonly key_state?: JevKeyState;
  readonly source?: "environment" | "device";
  readonly requests?: number;
  readonly timeout_seconds?: number;
  /** The device-wide automatic preference; on the auto actions and on a project's status answer. */
  readonly auto_enabled?: boolean;
  /** On a project's status answer: the features in effect for this project now. */
  readonly active_scopes?: readonly string[];
}

/** One answer: the project and the action it answers, whether it succeeded, a status word and the safe fields. */
interface JevResult<A extends JevAction> extends JevFields {
  readonly action: A;
  readonly ok: boolean;
  /** A fixed word such as "ready", "enabled", "no-consent", "added" or "timeout"; core defines the set. */
  readonly status: string;
}

export interface JevEnvelope<A extends JevAction = JevAction> extends JevResult<A> {
  readonly project_id: string;
}

export type JevReply = { [A in JevAction]: JevEnvelope<A> }[JevAction];
export type JevDeviceReply = JevResult<JevDeviceInput["kind"]>;

const ACTIONS: readonly JevAction[] = [
  "status", "prepare", "disable", "key-state", "delete-key", "prepare-test", "enable", "test", "store-key",
  "auto-status", "auto-enable", "auto-disable",
];
const FIELD_NAMES = [
  "action", "ok", "status", "message", "destination", "consent", "scopes", "token", "key_state",
  "source", "requests", "timeout_seconds", "auto_enabled", "active_scopes",
];
const CONSENTS = ["none", "enabled", "disabled", "consent-stale", "device-state"];
const DEVICE_KEYS = ["present", "missing", "locked", "denied", "unsupported", "error"];

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);
const isText = (value: unknown): value is string => typeof value === "string";
const isTexts = (value: unknown): value is string[] => Array.isArray(value) && value.every(isText);

function scopeOf(value: unknown): JevScope | null {
  if (!isRecord(value) || !isText(value.scope)) return null;
  const out: { -readonly [K in keyof JevScope]: JevScope[K] } = { scope: value.scope };
  if (value.title !== undefined) { if (!isText(value.title)) return null; out.title = value.title; }
  for (const name of ["sends", "labels", "never"] as const) {
    const list = value[name];
    if (list !== undefined) { if (!isTexts(list)) return null; out[name] = list; }
  }
  if (value.bounds !== undefined) {
    if (!isRecord(value.bounds) || !Object.values(value.bounds).every((v) => isText(v) || typeof v === "number")) return null;
    out.bounds = value.bounds as Record<string, string | number>;
  }
  if (value.state !== undefined) {
    if (value.state !== "granted" && value.state !== "consent-stale") return null;
    out.state = value.state;
  }
  return out;
}

/**
 * The only way an answer reaches the screen: a record of known field names with the right types, else `null`.
 * A field this contract does not name (a key, for one) makes the whole answer unusable, so it is never kept.
 */
function parseResult(raw: unknown): JevResult<JevAction> | null {
  if (!isRecord(raw)) return null;
  if (Object.keys(raw).some((name) => !FIELD_NAMES.includes(name))) return null;
  if (!ACTIONS.includes(raw.action as JevAction)) return null;
  if (typeof raw.ok !== "boolean" || !isText(raw.status)) return null;
  const out: { -readonly [K in keyof JevFields]: JevFields[K] } & { action: JevAction; ok: boolean; status: string } = {
    action: raw.action as JevAction, ok: raw.ok, status: raw.status,
  };
  if (raw.message !== undefined) { if (!isText(raw.message)) return null; out.message = raw.message; }
  if (raw.destination !== undefined) {
    const dest = raw.destination;
    if (!isRecord(dest) || !isText(dest.url) || !isText(dest.model)) return null;
    if (dest.kind !== "official" && dest.kind !== "custom" && dest.kind !== "refused") return null;
    out.destination = { kind: dest.kind, url: dest.url, model: dest.model };
  }
  if (raw.consent !== undefined) {
    if (!isText(raw.consent) || !CONSENTS.includes(raw.consent)) return null;
    out.consent = raw.consent as JevConsent;
  }
  if (raw.scopes !== undefined) {
    if (!Array.isArray(raw.scopes)) return null;
    const scopes = raw.scopes.map(scopeOf);
    if (scopes.some((s) => s === null)) return null;
    out.scopes = scopes as JevScope[];
  }
  if (raw.token !== undefined) { if (!isText(raw.token)) return null; out.token = raw.token; }
  if (raw.key_state !== undefined) {
    const ks = raw.key_state;
    if (!isRecord(ks) || typeof ks.environment !== "boolean" || !isText(ks.device) || !DEVICE_KEYS.includes(ks.device)) return null;
    out.key_state = { environment: ks.environment, device: ks.device as JevDeviceKey };
  }
  if (raw.source !== undefined) {
    if (raw.source !== "environment" && raw.source !== "device") return null;
    out.source = raw.source;
  }
  if (raw.auto_enabled !== undefined) {
    if (typeof raw.auto_enabled !== "boolean") return null;
    out.auto_enabled = raw.auto_enabled;
  }
  if (raw.active_scopes !== undefined) {
    if (!isTexts(raw.active_scopes)) return null;
    out.active_scopes = raw.active_scopes;
  }
  for (const name of ["requests", "timeout_seconds"] as const) {
    const n = raw[name];
    if (n !== undefined) { if (typeof n !== "number" || !Number.isFinite(n)) return null; out[name] = n; }
  }
  return out;
}

export function parseJevReply(raw: unknown): JevReply | null {
  if (!isRecord(raw) || !isText(raw.project_id)) return null;
  const { project_id, ...fields } = raw;
  const reply = parseResult(fields);
  return reply ? { ...reply, project_id } as JevReply : null;
}

/**
 * The features an answer records as approved or out of date, each once and in the app's order. An unknown feature
 * name is left out; a feature that is absent is not approved.
 */
export function recordedScopes(scopes: readonly JevScope[] | undefined): ReadonlyMap<JevScopeName, "granted" | "consent-stale"> {
  const out = new Map<JevScopeName, "granted" | "consent-stale">();
  for (const name of JEV_SCOPES) {
    const found = (scopes ?? []).find((s) => s.scope === name && s.state !== undefined);
    if (found?.state) out.set(name, found.state);
  }
  return out;
}

export function parseJevDeviceReply(raw: unknown): JevDeviceReply | null {
  const reply = parseResult(raw);
  if (!reply || reply.action === "status" || reply.action === "prepare"
    || reply.action === "enable" || reply.action === "disable") return null;
  return { ...reply, action: reply.action };
}
