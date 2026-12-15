// Jev API 키를 기기 저장소에 등록하고 연결 결과를 확인하는 앱 설정 화면.
import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import { useT, type MessageId } from "./i18n";
import { parseJevDeviceReply, type JevDeviceInput, type JevDeviceKey, type JevDeviceReply } from "./jevContract";
import type { Transport } from "./transport/types";

const KEY_MAX_LENGTH = 1024;
/** Official TypeSafe key page, pinned from https://docs.typesafe.ai/introduction/quickstart. Must match JEV_KEY_URL in install_links.rs. */
const TYPESAFE_KEYS_URL = "https://console.typesafe.ai/keys";

const KEY_STATUS: Record<JevDeviceKey, MessageId> = {
  present: "API key saved on this device",
  missing: "No API key saved",
  locked: "The device key store is locked",
  denied: "The device key store denied access",
  unsupported: "The device key store is unavailable",
  error: "Could not read the device key store",
};

const ACTION_ERRORS: Record<string, MessageId> = {
  invalid: "Paste a TypeSafe API key of up to 1,024 visible ASCII characters with no spaces. The macOS key store also rejects quotes and backslashes.",
  locked: "Unlock the device key store, then try again.",
  denied: "Allow OAH to access the device key store, then try again.",
  unsupported: "This device has no key store OAH can use.",
  unconfirmed: "OAH could not verify the saved key. Check the device key store and try again.",
  "no-key": "Save a Jev API key before checking the connection.",
  unauthorized: "TypeSafe rejected the API key. Check or replace the key.",
  "key-locked": "Unlock the device key store, then try the connection check again.",
  "key-denied": "Allow OAH to read the device key store, then try again.",
  "key-store-unavailable": "The device key store is unavailable. Check the key store and try again.",
  "rate-limited": "TypeSafe is rate limiting requests. Try again later.",
  overloaded: "TypeSafe is busy. Try again later.",
  timeout: "TypeSafe took too long to respond. Try again.",
  network: "Could not reach TypeSafe. Check your internet connection and try again.",
  "tls-trust": "OAH could not load the trusted certificates for this device.",
  "tls-certificate": "OAH could not verify the TypeSafe server certificate.",
  "tls-handshake": "A secure connection to TypeSafe could not be established.",
};

interface View {
  key: JevDeviceKey | null;
  editing: boolean;
  removing: boolean;
  preview: JevDeviceReply | null;
  /** Shown in the language on screen when it is read, so it follows a language change. */
  message: MessageId | "";
  tone: "info" | "success" | "error";
}

export function JevKeySettings({ transport }: { transport: Transport }) {
  const t = useT();
  const [view, setView] = useState<View>({
    key: null, editing: false, removing: false, preview: null, message: "", tone: "info",
  });
  const [busy, setBusy] = useState(true);
  const [hasInput, setHasInput] = useState(false);
  const input = useRef<HTMLInputElement>(null);
  const message = useRef<HTMLParagraphElement>(null);
  const test = useRef<HTMLElement>(null);
  const ticket = useRef(0);
  const active = useRef(false);
  const shouldFocus = useRef(false);

  const call = useCallback(async (request: JevDeviceInput) => {
    const reply = parseJevDeviceReply(await transport.deviceJevAction(request));
    if (!reply || reply.action !== request.kind) throw new Error("Mismatched Jev response");
    return reply;
  }, [transport]);

  const readKey = useCallback(async () => {
    const reply = await call({ kind: "key-state" });
    return reply.ok ? reply.key_state?.device ?? "error" : "error";
  }, [call]);

  const run = useCallback(async (work: () => Promise<Partial<View>>, focus = true) => {
    if (active.current) return;
    const step = ++ticket.current;
    active.current = true;
    setBusy(true);
    setView((previous) => ({ ...previous, message: "", tone: "info" }));
    try {
      const next = await work();
      if (ticket.current !== step) return;
      shouldFocus.current = focus && !next.preview;
      setView((previous) => ({ ...previous, ...next }));
    } catch {
      if (ticket.current !== step) return;
      shouldFocus.current = focus;
      setView((previous) => ({
        ...previous, preview: null, removing: false, tone: "error",
        message: "OAH could not confirm the result. Refresh the key status and try again.",
      }));
    } finally {
      if (ticket.current === step) {
        active.current = false;
        setBusy(false);
      }
    }
  }, []);

  useEffect(() => {
    void run(async () => ({ key: await readKey() }), false);
    return () => {
      ticket.current += 1;
      active.current = false;
    };
  }, [readKey, run]);

  useEffect(() => {
    if (!busy && shouldFocus.current) {
      shouldFocus.current = false;
      message.current?.focus();
    }
  }, [busy]);
  useEffect(() => { if (view.preview) test.current?.focus(); }, [view.preview]);
  useEffect(() => { if (view.editing) input.current?.focus(); }, [view.editing]);

  const failure = (reply: JevDeviceReply): Partial<View> => ({
    tone: "error", message: ACTION_ERRORS[reply.status] ?? "Jev could not complete this action. Try again.",
  });

  const submit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (active.current || !input.current) return;
    const value = input.current.value.trim();
    input.current.value = "";
    setHasInput(false);
    if (value.length > KEY_MAX_LENGTH || !/^[!-~]+$/.test(value)) {
      setView((previous) => ({ ...previous, tone: "error", message: ACTION_ERRORS.invalid! }));
      return;
    }
    void run(async () => {
      const saved = await call({ kind: "store-key", key: value });
      if (!saved.ok || (saved.status !== "added" && saved.status !== "updated")) return failure(saved);
      const key = await readKey().catch(() => "error" as const);
      return key === "present"
        ? { key, editing: false, tone: "success", message: "Saved and confirmed in the device key store." }
        : { key, editing: false, tone: "error", message: ACTION_ERRORS.unconfirmed! };
    });
  };

  const remove = () => void run(async () => {
    const removed = await call({ kind: "delete-key" });
    if (!removed.ok) return { ...failure(removed), removing: false };
    const key = await readKey().catch(() => "error" as const);
    return key === "missing"
      ? { key, removing: false, tone: "success", message: "The API key was removed." }
      : { key, removing: false, tone: "error", message: "OAH could not confirm that the key was removed." };
  });

  const refresh = () => void run(async () => ({ key: await readKey() }), false);
  const saved = view.key === "present";
  const showEntry = view.key === "missing" || view.editing;

  return (
    <section className="tool-settings jev-key-settings" aria-labelledby="jev-key-title" aria-busy={busy}>
      <h2 id="jev-key-title">{t("Jev API key")}</h2>
      <div className="settings-row" data-row="jev-key">
        <div className="settings-row-text">
          <p className="jev-key-state" data-key-state={view.key ?? "unknown"}>
            {saved ? <span aria-hidden="true">✓ </span> : null}
            <strong>{view.key ? t(KEY_STATUS[view.key]) : busy ? t("Reading the device key store…") : t("Key status unavailable")}</strong>
          </p>
          <p className="settings-row-detail" id="jev-key-help">{t("Save one key for all OAH projects on this device. Each project asks for approval before sending results to Jev.")}</p>
          {view.key === "missing" ? (
            <p className="settings-row-detail" data-jev-key-signup>
              {t("Sign up or sign in, create an API key, paste it here, save it, then use Check connection.")}
              <br />
              <a className="install-url" href={TYPESAFE_KEYS_URL} rel="noopener noreferrer" translate="no"
                onClick={(event) => {
                  if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) {
                    event.preventDefault();
                    event.currentTarget.click();
                  }
                }}
                onAuxClick={(event) => {
                  if (event.button === 1) {
                    event.preventDefault();
                    event.currentTarget.click();
                  }
                }}>{TYPESAFE_KEYS_URL}</a>
            </p>
          ) : null}
        </div>
        {!showEntry && !view.preview && !view.removing ? (
          <div className="settings-row-action tool-actions">
            {saved ? <>
              <button type="button" className="tool-save" disabled={busy} onClick={() => void run(async () => {
                const reply = await call({ kind: "prepare-test" });
                return reply.ok && reply.status === "ready" && reply.token && reply.destination?.kind === "official"
                  ? { preview: reply } : failure(reply);
              }, false)}>{t("Check connection")}</button>
              <button type="button" disabled={busy} onClick={() => setView((previous) => ({ ...previous, editing: true, message: "" }))}>{t("Replace API key")}</button>
              <button type="button" disabled={busy} onClick={() => setView((previous) => ({ ...previous, removing: true, message: "" }))}>{t("Remove API key…")}</button>
            </> : <button type="button" disabled={busy} onClick={refresh}>{t("Refresh key status")}</button>}
          </div>
        ) : null}
      </div>
      {showEntry ? (
        <form className="tool-field" onSubmit={submit}>
          <label htmlFor="jev-api-key">{view.editing ? t("New API key") : t("API key")}</label>
          <input id="jev-api-key" ref={input} type="password" autoComplete="off" spellCheck={false}
            autoCapitalize="none" placeholder={t("Paste your Jev API key")}
            aria-describedby="jev-key-help" disabled={busy} onInput={(event) => setHasInput(event.currentTarget.value.trim().length > 0)} />
          <div className="tool-actions">
            <button type="submit" className="tool-save" disabled={busy || !hasInput}>{t("Save API key")}</button>
            {view.editing ? <button type="button" disabled={busy} onClick={() => {
              if (input.current) input.current.value = "";
              setHasInput(false);
              setView((previous) => ({ ...previous, editing: false }));
            }}>{t("Cancel")}</button> : null}
          </div>
        </form>
      ) : null}
      {view.preview ? (
        <section className="tool-review" tabIndex={-1} ref={test} aria-label={t("Confirm Jev connection check")}>
          <p>{t("Send one test request to TypeSafe with the saved key. It carries no project data and may count toward your usage.")}</p>
          <p className="muted"><code translate="no">{view.preview.destination?.url}</code></p>
          <div className="tool-actions">
            <button type="button" className="tool-save" disabled={busy} onClick={() => {
              const token = view.preview?.token;
              if (token) void run(async () => {
                const reply = await call({ kind: "test", token });
                return { preview: null, ...(reply.ok && reply.status === "ok" && reply.source === "device"
                  ? { tone: "success", message: "Connection verified. TypeSafe accepted the saved API key." }
                  : failure(reply)) };
              });
            }}>{t("Send test request")}</button>
            <button type="button" disabled={busy} onClick={() => setView((previous) => ({ ...previous, preview: null }))}>{t("Cancel")}</button>
          </div>
        </section>
      ) : null}
      {view.removing ? (
        <section className="tool-review" aria-label={t("Confirm API key removal")}>
          <p>{t("Remove the key for all projects on this device?")}</p>
          <div className="tool-actions">
            <button type="button" disabled={busy} onClick={remove}>{t("Remove key")}</button>
            <button type="button" disabled={busy} onClick={() => setView((previous) => ({ ...previous, removing: false }))}>{t("Keep key")}</button>
          </div>
        </section>
      ) : null}
      <p ref={message} tabIndex={-1} role="status" className="tool-settings-feedback jev-key-feedback" data-tone={view.tone}>{view.message ? t(view.message) : ""}</p>
    </section>
  );
}
