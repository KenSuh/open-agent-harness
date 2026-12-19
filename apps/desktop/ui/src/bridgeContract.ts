// 한국어: Bridge on Gemini 기기 설정 IPC 계약 — bridge_get·bridge_set·bridge_setup·bridge_worker_access 요청과 응답의 형태를 검사한다.

/** What `bridge_get` and `bridge_set` answer: the one device-wide setting. */
export interface BridgeSettingsDto {
  readonly enabled: boolean;
  /** The absolute folder of the user's own Bridge on Gemini checkout; `null` when none is saved (or, when on, core finds a known compatible copy). */
  readonly checkout: string | null;
}

/**
 * `bridge_set` takes exactly these two fields under `req`. Turning it off sends `checkout: null`; turning it on with
 * `checkout: null` lets core look for a known compatible copy on this device.
 */
export interface BridgeSetReq {
  readonly enabled: boolean;
  readonly checkout: string | null;
}

/** The answer when it has the contract's shape; `null` for anything else, including "on" with a blank checkout. */
export function parseBridgeSettings(value: unknown): BridgeSettingsDto | null {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return null;
  const record = value as Record<string, unknown>;
  const { enabled, checkout } = record;
  if (typeof enabled !== "boolean") return null;
  if (checkout !== null && typeof checkout !== "string") return null;
  if (enabled && checkout !== null && checkout.trim() === "") return null;
  return { enabled, checkout };
}

/**
 * Whether a folder path is absolute and local. Windows drive paths can use the verbatim prefix returned by Core
 * for long paths. Core verifies the actual folder.
 */
export function isAbsoluteLocalPath(path: string): boolean {
  if (path.startsWith("\\\\?\\")) return /^[A-Za-z]:\\/.test(path.slice(4));
  if (/^[\\/]{2}/.test(path)) return false;
  return path.startsWith("/") || /^[A-Za-z]:[\\/]/.test(path);
}

/** One Chrome setup step. `status` only observes; `prepare` opens Chrome where needed; `check` asks for the connection and checks the Gemini sign-in. */
export type BridgeSetupAction = "status" | "prepare" | "check";

/** `bridge_setup` takes exactly this under `req`. */
export interface BridgeSetupReq {
  readonly action: BridgeSetupAction;
}

/** Every phase `bridge_setup` can answer, in the order setup normally moves through them. */
export const BRIDGE_SETUP_PHASES = [
  "off",
  "chrome_missing",
  "chrome_update_required",
  "needs_macos_permission",
  "needs_chrome_debugging",
  "chrome_debugging_unavailable",
  "chrome_approval_required",
  "gemini_sign_in_required",
  "gemini_sign_in_unverified",
  "ready",
] as const;

export type BridgeSetupPhase = (typeof BRIDGE_SETUP_PHASES)[number];

/** What `bridge_setup` answers: the phase plus optional macOS ad-hoc build flag. No account, port, page content or credential is part of it. */
export interface BridgeSetupDto {
  readonly phase: BridgeSetupPhase;
  /** `true` on macOS ad-hoc signed builds where Files & Folders toggles for Chrome reset. */
  readonly macos_adhoc_signed?: boolean;
}

export function isBridgeSetupAction(value: unknown): value is BridgeSetupAction {
  return value === "status" || value === "prepare" || value === "check";
}

/** The answer with only its phase and optional `macos_adhoc_signed` flag kept; `null` when it has another shape. */
export function parseBridgeSetup(value: unknown): BridgeSetupDto | null {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return null;
  const { phase, macos_adhoc_signed } = value as Record<string, unknown>;
  if (!(BRIDGE_SETUP_PHASES as readonly unknown[]).includes(phase)) return null;
  if (macos_adhoc_signed !== undefined && typeof macos_adhoc_signed !== "boolean") return null;
  return typeof macos_adhoc_signed === "boolean"
    ? { phase: phase as BridgeSetupPhase, macos_adhoc_signed }
    : { phase: phase as BridgeSetupPhase };
}

/** Allowlisted macOS Privacy & Security panes that OAH Desktop can open directly. */
export type BridgeMacosSettingsPane = "full_disk_access" | "files_and_folders";

/** `bridge_open_macos_settings` takes exactly this under `req`. */
export interface BridgeOpenMacosSettingsReq {
  readonly pane: BridgeMacosSettingsPane;
}

export function isBridgeMacosSettingsPane(value: unknown): value is BridgeMacosSettingsPane {
  return value === "full_disk_access" || value === "files_and_folders";
}

/** One project worker access step: `status` only reads; `allow` and `revoke` change it after an explicit press. */
export type BridgeWorkerAccessAction = "status" | "allow" | "revoke";

/**
 * `bridge_worker_access` takes exactly this under `req`. `project_id` is the open project's opaque ID (`ProjectDto.id`);
 * core compares it with the project that is open now, uses the path it knows for that project, and refuses a stale
 * request. The answer's `root` is that path.
 */
export interface BridgeWorkerAccessReq {
  readonly project_id: string;
  readonly action: BridgeWorkerAccessAction;
}

/** What `bridge_worker_access` answers: whether agents OAH launches in that project may use the bridge. */
export interface BridgeWorkerAccessDto {
  readonly root: string;
  readonly allowed: boolean;
  readonly launcher: string | null;
}

export function isBridgeWorkerAccessAction(value: unknown): value is BridgeWorkerAccessAction {
  return value === "status" || value === "allow" || value === "revoke";
}

/** The answer with only its three fields kept; `null` when any of them has another shape or the root is blank. */
export function parseBridgeWorkerAccess(value: unknown): BridgeWorkerAccessDto | null {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return null;
  const { root, allowed, launcher } = value as Record<string, unknown>;
  if (typeof root !== "string" || root.trim() === "" || typeof allowed !== "boolean") return null;
  if (launcher !== null && typeof launcher !== "string") return null;
  return { root, allowed, launcher };
}
