// 프로젝트별 Jev 전송 범위를 표시하고 이 기기의 승인과 해제를 처리한다.
import { useEffect, useRef, useState, type RefObject } from "react";
import type { ErrorDto } from "./contract";
import {
  JEV_SCOPES,
  parseJevDeviceReply,
  parseJevReply,
  recordedScopes,
  type JevDeviceReply,
  type JevEnvelope,
  type JevProjectInput,
  type JevReply,
  type JevScopeName,
} from "./jevContract";
import { CoreText, rich, useT, type MessageId, type Translate } from "./i18n";
import { toErrorDto, type Transport } from "./transport/types";

/** The distinct real states the one feedback region can be in. */
type Outcome =
  | { state: "loading"; text: string }
  | { state: "unavailable"; text: string; code: string | null }
  | { state: "refusal"; text: string; word: string }
  | { state: "ready"; text: string }
  | { state: "saved"; text: string }
  | { state: "disabled"; text: string };

interface View {
  readonly projectId: string;
  readonly status: JevEnvelope<"status"> | null;
  readonly keys: JevDeviceReply | null;
  readonly consentPreview: JevEnvelope<"prepare"> | null;
  /** The features ticked for the next review. Opening starts from the features already approved, never more. */
  readonly selected: readonly JevScopeName[];
  readonly busy: JevProjectInput["kind"] | "open" | null;
  readonly outcome: Outcome | null;
}

/** Words core answers with that a person can act on; an unknown word is shown as the word. */
const WORDS: Record<string, MessageId> = {
  "no-consent": "This device has not approved Jev for this project.",
  "consent-revoked": "Jev was switched off for this project on this device.",
  "consent-stale": "What Jev would send changed since you approved it. Review and approve again.",
  "device-state": "The saved approval on this device cannot be trusted, so nothing is sent. Check the device's OAH state folder.",
  destination: "This project's destination cannot be used with the key on this device.",
  "config-invalid": "The project's settings file could not be read, so no preview was made.",
  "preview-changed": "The settings changed after the preview. Review again before approving.",
  "ack-required": "The approval did not match the preview. Review again.",
  scope: "That approval scope is not offered.",
  "key-locked": "The device key store is locked. Unlock it and try again.",
  "key-denied": "The device key store refused access. Allow OAH in its settings and try again.",
  "no-key": "No Jev key is available. Save one on this device first.",
  invalid: "That key was not accepted. Check that you copied it whole.",
  locked: "The device key store is locked. Unlock it and try again.",
  denied: "The device key store refused access. Allow OAH in its settings and try again.",
  unsupported: "This device has no key store OAH can use.",
  error: "The device key store failed. Nothing was saved.",
  unauthorized: "The provider did not accept the key.",
  "rate-limited": "The provider asked for a pause. Try again later.",
  overloaded: "The provider is busy. Try again later.",
  timeout: "The provider did not answer in time.",
  network: "The provider could not be reached.",
  "bad-response": "The provider's answer could not be understood.",
};

function wordText(reply: JevReply, t: Translate): string {
  const known = WORDS[reply.status];
  if (known) return t(known);
  if (reply.status.startsWith("http-")) return t("The provider answered with {status}.", { status: reply.status });
  return reply.message ?? reply.status;
}

const KEY_TEXT: Record<string, MessageId> = {
  present: "A key is stored on this device.",
  missing: "No key is stored on this device.",
  locked: "The device key store is locked.",
  denied: "The device key store refused access.",
  unsupported: "This device has no key store OAH can use.",
  error: "The device key store failed.",
};

/** The four features, as the person sees them. */
const SCOPE_LABEL: Record<JevScopeName, MessageId> = {
  impact: "Impact Map ordering",
  skills: "Skill ordering",
  difficulty: "Difficulty advice",
  model: "Model choice",
};

const SCOPE_HELP: Record<JevScopeName, MessageId> = {
  impact: "Reorders Impact Map rows. Also needs Re-order Impact Map results with Jev in the project settings.",
  skills: "Orders matching skills when OAH picks skills for a task.",
  difficulty: "Advises how difficult a task is, to guide model and effort advice.",
  model: "Helps choose a model among the configured candidates.",
};

const SCOPE_STATE: Record<"granted" | "consent-stale" | "none", MessageId> = {
  granted: "Approved on this device.",
  "consent-stale": "Approved before, but what is sent changed. Approve again to use it.",
  none: "Not approved on this device.",
};

const sameScopes = (a: readonly string[], b: readonly string[]) =>
  a.length === b.length && a.every((name) => b.includes(name)) && b.every((name) => a.includes(name));

const CONSENT_TEXT: Record<string, MessageId> = {
  none: "Not approved on this device.",
  enabled: "Approved on this device.",
  disabled: "Switched off on this device.",
  "consent-stale": "Approved before, but what is sent changed. Approve again to use it.",
  "device-state": "The saved approval cannot be trusted, so nothing is sent.",
};

const unavailable = (raw: unknown): Outcome => {
  const error: ErrorDto = toErrorDto(raw);
  return { state: "unavailable", text: error.message, code: error.code };
};

interface Controls {
  readonly view: View | null;
  open(): void;
  close(): void;
  run(input: JevProjectInput, after?: (reply: JevReply, now: View) => Partial<View>): void;
  patch(change: Partial<View>): void;
  /** Changes the ticked features. A pending preview no longer matches them, so it is dropped. */
  select(selected: readonly JevScopeName[], discarded: Outcome): void;
}

/**
 * One Manage Jev session for the open project. Nothing runs until open(). Each call is numbered: an answer is used
 * only if it names this project and the same action and no newer step, close or project change came first.
 */
function useJev(transport: Transport, projectId: string, preselectAll = false): Controls {
  const t = useT();
  const [state, setState] = useState<View | null>(null);
  const step = useRef(0);
  useEffect(
    () => () => {
      step.current += 1;
      setState(null);
    },
    [projectId],
  );
  const view = state?.projectId === projectId ? state : null;

  const call = async (input: JevProjectInput): Promise<JevReply> => {
    const raw = await transport.projectJevAction({ project_id: projectId, input });
    const reply = parseJevReply(raw);
    if (reply === null) throw { code: "UI_JEV_BAD_REPLY", message: t("The answer was not in the expected form, so it is not used."), hint: null };
    if (reply.project_id !== projectId || reply.action !== input.kind) {
      throw { code: "UI_JEV_REPLY_MISMATCH", message: t("The answer was for another project or action, so it is not used."), hint: null };
    }
    return reply;
  };

  const open = async () => {
    const ticket = ++step.current;
    setState({
      projectId, status: null, keys: null, consentPreview: null, selected: [], busy: "open",
      outcome: { state: "loading", text: t("Reading Jev settings for this project…") },
    });
    try {
      const [status, keys] = await Promise.all([call({ kind: "status" }), transport.deviceJevAction({ kind: "key-state" }).then(parseJevDeviceReply).catch(() => null)]);
      if (ticket !== step.current) return;
      if (status.action !== "status") return;
      setState((now) =>
        now ? {
          ...now, status, keys: keys?.action === "key-state" && keys.ok ? keys : null, busy: null,
          // Settings' one-time review offers every feature together; the person still sees and approves the exact preview.
          selected: preselectAll ? [...JEV_SCOPES] : JEV_SCOPES.filter((name) => recordedScopes(status.scopes).get(name) === "granted"),
          outcome: status.ok ? null : { state: "refusal", text: wordText(status, t), word: status.status },
        } : now,
      );
    } catch (raw) {
      if (ticket !== step.current) return;
      setState((now) => (now ? { ...now, busy: null, outcome: unavailable(raw) } : now));
    }
  };

  const run = async (input: JevProjectInput, after?: (reply: JevReply, now: View) => Partial<View>) => {
    if (!view || view.busy) return;
    const ticket = ++step.current;
    setState({ ...view, busy: input.kind, outcome: { state: "loading", text: t("Working…") } });
    try {
      const reply = await call(input);
      if (ticket !== step.current) return;
      setState((now) => (now ? { ...now, busy: null, ...(after?.(reply, now) ?? {}) } : now));
    } catch (raw) {
      if (ticket !== step.current) return;
      setState((now) => (now ? { ...now, busy: null, outcome: unavailable(raw) } : now));
    }
  };

  return {
    view,
    open: () => void open(),
    close() {
      step.current += 1;
      setState(null);
    },
    run: (input, after) => void run(input, after),
    patch(change) {
      if (!view || view.busy) return;
      step.current += 1;
      setState({ ...view, ...change });
    },
    select(selected, discarded) {
      if (!view || view.busy) return;
      step.current += 1;
      setState({ ...view, selected, ...(view.consentPreview ? { consentPreview: null, outcome: discarded } : {}) });
    },
  };
}

function refusal(reply: JevReply, t: Translate): Outcome {
  return { state: "refusal", text: wordText(reply, t), word: reply.status };
}

function Preview({ title, children, onApprove, approveLabel, onCancel, busy, regionRef }: {
  title: string; children: React.ReactNode; onApprove: () => void; approveLabel: string; onCancel: () => void; busy: boolean;
  regionRef: RefObject<HTMLElement | null>;
}) {
  const t = useT();
  return (
    <section className="tool-review jev-preview" tabIndex={-1} ref={regionRef} aria-label={title}>
      <h4>{title}</h4>
      {children}
      <div className="tool-actions">
        <button type="button" aria-disabled={busy} onClick={() => { if (!busy) onApprove(); }}>{approveLabel}</button>
        <button type="button" onClick={onCancel}>{t("Cancel")}</button>
      </div>
    </section>
  );
}

/** The Jev card's device controls. Rendering this reads nothing: the Manage button is the only way in. */
export function JevControls({ transport, projectId, onOpenSettings, reviewAll = false, onClose }: {
  transport: Transport; projectId: string; onOpenSettings: () => void;
  /**
   * Opened from a person's explicit Review All Features: the controls open at once with every feature ticked, for the
   * same precise preview and approval. Nothing is approved until the preview is approved.
   */
  reviewAll?: boolean;
  /** Called when the person closes controls that were opened with `reviewAll`. */
  onClose?: () => void;
}) {
  const t = useT();
  const jev = useJev(transport, projectId, reviewAll);
  useEffect(() => {
    if (reviewAll) jev.open();
    // Only an explicit review opening this component reads anything.
  }, [reviewAll, projectId]);
  const { view } = jev;
  const panel = useRef<HTMLDivElement>(null);
  const consentRegion = useRef<HTMLElement>(null);
  const feedback = useRef<HTMLParagraphElement>(null);
  const manage = useRef<HTMLButtonElement>(null);
  const wasOpen = useRef(false);

  const open = view !== null;
  useEffect(() => {
    if (open) panel.current?.focus();
    else if (wasOpen.current) manage.current?.focus();
    wasOpen.current = open;
  }, [open]);
  const hasConsentPreview = view?.consentPreview != null;
  useEffect(() => { if (hasConsentPreview) consentRegion.current?.focus(); }, [hasConsentPreview]);
  const outcomeKey = view?.outcome ? view.outcome.state + view.outcome.text : "";
  useEffect(() => {
    // A finished step (saved, disabled, refused) moves focus to its message so it is read and Escape-free to leave.
    if (outcomeKey && view?.outcome && view.outcome.state !== "loading" && view.outcome.state !== "ready") feedback.current?.focus();
  }, [outcomeKey]);

  if (!view) {
    return (
      <div className="tool-jev">
        <button type="button" className="tool-edit" id="project-tool-jev-manage" ref={manage} onClick={jev.open}>{t("Manage Jev on this device")}</button>
      </div>
    );
  }

  const { status, keys } = view;
  const busy = view.busy !== null;
  const dest = status?.destination;
  const consent = status?.consent ?? "none";
  const recorded = recordedScopes(status?.scopes);
  const active = consent === "enabled" || consent === "consent-stale" || recorded.size > 0;
  const custom = dest?.kind === "custom";
  const refused = dest !== undefined && dest.kind === "refused";
  // A custom or unusable destination stays refused here: nothing can be reviewed or approved for it.
  const usable = status?.ok === true && dest?.kind === "official";
  const deviceKey = keys?.key_state?.device;
  return (
    <div className="tool-jev tool-settings" id="project-tool-jev-controls" data-phase={view.busy ?? "idle"} ref={panel} tabIndex={-1} role="group" aria-label={t("Jev on this device")} aria-busy={busy}>
      <h4>{t("Jev on this device")}</h4>
      <p className="tool-boundary">
        {rich(
          t("A feature uses the saved key only when this device has approved it {strong|and} Jev is on for the project (Use Jev in this project, or Jev enabled in the CLI configuration) and an operation that uses it runs. Impact Map ordering also needs Re-order Impact Map results with Jev. A saved key or opening these controls approves nothing."),
          { strong: (words) => <strong>{words}</strong> },
        )}
      </p>

      <p ref={feedback} tabIndex={-1} className="tool-settings-feedback" role="status" data-state={view.outcome?.state ?? "idle"}>
        {view.outcome ? view.outcome.text : ""}
      </p>

      {!status && !busy ? (
        <div className="tool-actions">
          <button type="button" onClick={jev.open}>{t("Read Jev Settings Again")}</button>
        </div>
      ) : null}

      {status ? (
        <dl className="jev-status">
          <dt>{t("Approval on this device")}</dt>
          <dd data-consent={consent}>{CONSENT_TEXT[consent] ? t(CONSENT_TEXT[consent]!) : consent}</dd>
          <dt>{t("Destination")}</dt>
          <dd>
            {dest ? (
              <>
                {rich(t("{url} · model {model}"), {
                  url: <code translate="no">{dest.url}</code>,
                  model: <code translate="no">{dest.model}</code>,
                })}
                {dest.kind === "official" ? " " + t("(official TypeSafe address)") : null}
              </>
            ) : (
              t(WORDS[status.status] ?? "No usable destination.")
            )}
          </dd>
          <dt>{t("Device key")}</dt>
          <dd>
            {keys
              ? (keys.key_state?.environment ? t("A key is set in this app's environment.") + " " : "")
                + (deviceKey ? (KEY_TEXT[deviceKey] ? t(KEY_TEXT[deviceKey]!) : deviceKey) : "")
              : t("Not read.")}
          </dd>
        </dl>
      ) : null}

      {custom || refused ? (
        <p className="tool-boundary" role="note">
          {custom
            ? t("This project names its own destination. A key stored on this device is never sent there, so Jev stays blocked for it here.")
            : t("This project's destination cannot be used, so Jev stays blocked for it here.")}
        </p>
      ) : null}

      {status ? (
        <div className="tool-field jev-scopes" role="group" aria-labelledby="jev-scopes-title" aria-describedby="jev-scopes-help">
          <h4 id="jev-scopes-title">{t("Features this project may use")}</h4>
          <p id="jev-scopes-help" className="muted">
            {usable
              ? t("Review the data each feature can send using the saved key.")
              : t("Approval is not offered while this destination is blocked.")}
          </p>
          {JEV_SCOPES.map((name) => {
            const state = recorded.get(name) ?? "none";
            const id = "jev-scope-" + name;
            return (
              <div key={name} className="tool-field" data-scope={name} data-state={state}>
                <label className="tool-check" htmlFor={id}>
                  <input
                    id={id}
                    type="checkbox"
                    checked={view.selected.includes(name)}
                    disabled={!usable}
                    aria-disabled={busy || undefined}
                    aria-describedby={id + "-help " + id + "-state"}
                    onChange={(event) => {
                      if (busy) return;
                      const on = event.target.checked;
                      jev.select(
                        JEV_SCOPES.filter((other) => (other === name ? on : view.selected.includes(other))),
                        { state: "ready", text: t("The selection changed, so the earlier preview was discarded. Nothing was approved. Review again.") },
                      );
                    }}
                  />
                  {t(SCOPE_LABEL[name])}
                </label>
                <span id={id + "-help"} className="muted">{t(SCOPE_HELP[name])}</span>
                <span id={id + "-state"} className="muted" data-scope-state={state}>{t(SCOPE_STATE[state])}</span>
              </div>
            );
          })}
          {usable && !view.consentPreview ? (
            <div className="tool-field">
              <button type="button" id="jev-review" aria-disabled={busy || view.selected.length === 0} aria-describedby={view.selected.length === 0 ? "jev-review-empty" : undefined} onClick={() => {
                if (busy || view.selected.length === 0) return;
                const asked = [...view.selected];
                jev.run({ kind: "prepare", scopes: asked }, (reply) => {
                  if (!(reply.action === "prepare" && reply.ok && reply.status === "ready" && reply.token)) return { outcome: refusal(reply, t) };
                  if (!sameScopes(asked, (reply.scopes ?? []).map((s) => s.scope))) {
                    return { outcome: { state: "refusal", text: t("The preview did not cover exactly the selected features, so it is not used. Review again."), word: "preview-scopes" } };
                  }
                  return { consentPreview: reply, outcome: { state: "ready", text: t("Review what would be sent. Nothing is sent or saved yet.") } };
                });
              }}>{t("Review Selected Features")}</button>
              {view.selected.length === 0 ? (
                <span id="jev-review-empty" className="muted">{t("Choose at least one feature to review. To remove every approval, use Disable on this device.")}</span>
              ) : null}
            </div>
          ) : null}
        </div>
      ) : null}

      {view.consentPreview ? (
        <Preview
          title={t("Approve these Jev features on this device")}
          regionRef={consentRegion}
          busy={busy}
          approveLabel={t("Approve on This Device")}
          onCancel={() => jev.patch({ consentPreview: null, outcome: null })}
          onApprove={() => {
            const token = view.consentPreview?.token;
            if (!token) return;
            jev.run({ kind: "enable", token }, (reply, now) => {
              if (!(reply.ok && reply.status === "enabled")) return { consentPreview: null, outcome: refusal(reply, t) };
              // The answer names what was saved; only that is shown as approved.
              const saved = recordedScopes(reply.scopes);
              const granted = JEV_SCOPES.filter((name) => saved.get(name) === "granted");
              const base = now.status ?? (status as JevEnvelope<"status">);
              const next = { ...base, consent: "enabled" as const, scopes: granted.map((scope) => ({ scope, state: "granted" as const })) };
              const reviewed = (now.consentPreview?.scopes ?? []).map((scope) => scope.scope);
              if (reviewed.length === 0 || !sameScopes(granted, reviewed)) {
                return {
                  consentPreview: null, status: null, selected: [],
                  outcome: { state: "refusal", text: t("The saved approvals could not be verified. Read Jev settings again."), word: "enable-unconfirmed" },
                };
              }
              return {
                consentPreview: null, status: next, selected: granted,
                outcome: {
                  state: "saved",
                  text: t("Approved on this device: {features}. Each feature still needs Jev turned on for the project before anything is sent.", {
                    features: granted.map((name) => t(SCOPE_LABEL[name])).join(", "),
                  }),
                },
              };
            });
          }}
        >
          {view.consentPreview.destination ? (
            <p>
              {rich(t("Sends to {url}, model {model}."), {
                url: <code translate="no">{view.consentPreview.destination.url}</code>,
                model: <code translate="no">{view.consentPreview.destination.model}</code>,
              })}
            </p>
          ) : null}
          {(view.consentPreview.scopes ?? []).map((scope) => (
            <div key={scope.scope} data-scope={scope.scope}>
              {/* What is approved is core's own wording: it is shown word for word, never paraphrased. */}
              <strong><CoreText text={scope.title ?? scope.scope} /></strong>
              <ul>
                {(scope.sends ?? []).map((line) => <li key={line}>{t("Sends:")} <CoreText text={line} /></li>)}
                {(scope.labels ?? []).map((line) => <li key={line}><CoreText text={line} /></li>)}
                {(scope.never ?? []).map((line) => <li key={line}>{t("Never:")} <CoreText text={line} /></li>)}
                {Object.entries(scope.bounds ?? {}).map(([name, value]) => (
                  <li key={name}>{rich(t("Limit {name}:"), { name: <CoreText text={name} /> })} {value}</li>
                ))}
              </ul>
            </div>
          ))}
          <p className="muted">{t("Each approved feature may send its own requests to this destination, within the limits shown. Provider requests may cost money.")}</p>
        </Preview>
      ) : null}

      {status && active ? (
        <button type="button" id="jev-disable" aria-disabled={busy} onClick={() => {
          if (busy) return;
          jev.run({ kind: "disable" }, (reply, now) =>
            reply.ok && reply.status === "disabled"
              ? {
                  consentPreview: null,
                  selected: [],
                  status: { ...(now.status ?? (status as JevEnvelope<"status">)), consent: "disabled", scopes: [] },
                  outcome: { state: "disabled", text: t("Jev is switched off on this device. Nothing is sent for this project.") },
                }
              : { outcome: refusal(reply, t) },
          );
        }}>{t("Disable on this device")}</button>
      ) : null}

      <div className="tool-actions">
        <button type="button" onClick={onOpenSettings}>{t("Manage Jev API key in Settings")}</button>
        <button type="button" onClick={() => { jev.close(); onClose?.(); }}>{t("Close Jev Controls")}</button>
      </div>
    </div>
  );
}
