// 한국어: Bridge on Gemini 기기 설정 IPC 계약 — bridge_get·bridge_set·bridge_setup 요청과 응답의 형태를 검사한다.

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
  "needs_chrome_debugging",
  "chrome_approval_required",
  "gemini_sign_in_required",
  "gemini_sign_in_unverified",
  "ready",
] as const;

export type BridgeSetupPhase = (typeof BRIDGE_SETUP_PHASES)[number];

/** What `bridge_setup` answers: only the phase. No account, port, page content or credential is part of it. */
export interface BridgeSetupDto {
  readonly phase: BridgeSetupPhase;
}

export function isBridgeSetupAction(value: unknown): value is BridgeSetupAction {
  return value === "status" || value === "prepare" || value === "check";
}

/** The answer with only its phase kept; `null` when it is not an object holding a known phase. */
export function parseBridgeSetup(value: unknown): BridgeSetupDto | null {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return null;
  const { phase } = value as Record<string, unknown>;
  return (BRIDGE_SETUP_PHASES as readonly unknown[]).includes(phase) ? { phase: phase as BridgeSetupPhase } : null;
}
