import { createHash, randomUUID } from "node:crypto";
import { Console } from "node:console";
import { constants, openSync, readSync, closeSync, fstatSync } from "node:fs";
import { createInterface } from "node:readline";

globalThis.console = new Console(process.stderr, process.stderr);

const origin = "https://gemini.google.com";
const guard = `location.origin === ${JSON.stringify(origin)} && /^\\/(?:u\\/\\d+\\/)?app(?:\\/|$)/.test(location.pathname)`;
const editor = "rich-textarea .ql-editor[contenteditable=true], rich-textarea [contenteditable=true], [role=textbox][contenteditable=true]";
const account = 'a[href^="https://accounts.google.com/SignOutOptions"], [data-testid="account-menu"], [data-test-id="account-menu"]';
const login = 'a[href^="https://accounts.google.com/ServiceLogin"], a[href^="https://accounts.google.com/signin"], [data-test-id="sign-in-button"]';
const authenticated = `Boolean(document.querySelector(${JSON.stringify(account)}))`;

function reject(reason) {
  const error = new Error("Gemini Bridge request refused.");
  error.reason = reason;
  throw error;
}

function bytes(path, limit) {
  const fd = openSync(path, constants.O_RDONLY | (constants.O_NOFOLLOW || 0) | constants.O_NONBLOCK);
  try {
    const stat = fstatSync(fd);
    if (!stat.isFile() || stat.size > limit) reject("adapter");
    const data = Buffer.alloc(limit + 1);
    let size = 0;
    while (size <= limit) {
      const read = readSync(fd, data, size, data.length - size, null);
      if (!read) return data.subarray(0, size);
      size += read;
    }
    reject("adapter");
  } finally {
    closeSync(fd);
  }
}

function checkActive(request) {
  let state;
  try {
    state = JSON.parse(bytes(request.device, 64 * 1024).toString("utf8"));
  } catch {
    reject("off");
  }
  if (state.enabled !== true || state.checkout !== request.checkout ||
      (state.generation ?? 0) !== (request.generation ?? 0)) reject("off");
  if (request.workerScope && !state.worker_projects?.some(
    scope => JSON.stringify(scope) === JSON.stringify(request.workerScope)
  )) reject("worker_revoked");
}

function scopedAdapter(request, browser, controller) {
  const { signal } = controller;
  const adapter = Object.create(browser);
  adapter.askChain = Promise.resolve();
  adapter.sessionTabs = new Map();
  adapter.busyTabs = new Set();
  const targets = new Set();
  const close = targetId => browser.send("Target.closeTarget", { targetId }, null, 1_000).catch(() => {});

  function verify() {
    try {
      checkActive(request);
    } catch (error) {
      controller.abort(error.reason ?? "off");
      throw error;
    }
  }

  // The pinned adapter catches polling errors. Park a cancelled call without creating a retry timer.
  const parked = () => new Promise(() => {});
  adapter.connect = async (...parameters) => {
    if (signal.aborted) return parked();
    verify();
    if (request.reuseOnly) {
      if (!browser.isConnected()) reject("approval_required");
      return { ok: true, alreadyConnected: true };
    }
    return browser.connect(...parameters);
  };
  adapter.waitForEvent = (...parameters) => {
    if (signal.aborted) return parked();
    verify();
    return browser.waitForEvent(...parameters);
  };
  adapter.send = async (method, params, session, timeout) => {
    if (signal.aborted) return parked();
    verify();
    const result = await browser.send(method, params, session, timeout);
    if (method === "Target.createTarget" && result?.targetId) {
      if (signal.aborted) await close(result.targetId);
      else targets.add(result.targetId);
    }
    if (method === "Target.closeTarget") targets.delete(params.targetId);
    return signal.aborted ? parked() : result;
  };
  return { adapter, async closeTabs() { await Promise.all([...targets].map(close)); } };
}

async function guardedAsk(request, adapter) {
  const send = adapter.send;
  adapter.send = (method, params, session, timeout) => {
    if (method === "Input.insertText") {
      if (params.text !== request.prompt) reject("adapter");
      return send("Runtime.evaluate", {
        expression: `(() => {
          if (!(${guard})) throw Error("Gemini navigation changed");
          const target = document.querySelector(${JSON.stringify(editor)});
          if (!target?.isContentEditable) throw Error("Gemini editor is unavailable");
          if (!(${authenticated})) return "sign_in";
          target.focus();
          if (!document.execCommand("insertText", false, ${JSON.stringify(request.prompt)}))
            throw Error("Gemini editor refused the question");
        })()`,
        returnByValue: true,
      }, session, timeout).then(outcome => {
        if (outcome.exceptionDetails) reject("editor");
        if (outcome.result?.value === "sign_in") reject("sign_in");
        return outcome;
      });
    }
    if (method === "Input.dispatchKeyEvent") reject("editor");
    if (method === "Runtime.evaluate") {
      const checked = {
        ...params,
        expression: `(() => {
          if (!(${guard})) throw Error("Gemini navigation changed");
          if (document.querySelector(${JSON.stringify(editor)}) && !(${authenticated})) return { oah_sign_in: true };
          return eval(${JSON.stringify(params.expression)});
        })()`,
      };
      return send(method, checked, session, timeout).then(outcome => {
        if (outcome.result?.value?.oah_sign_in === true) reject("sign_in");
        return outcome;
      });
    }
    return send(method, params, session, timeout);
  };
  const answer = await adapter.askGemini({
    prompt: request.prompt,
    sessionKey: randomUUID(),
    deepResearch: request.deepResearch,
    timeoutMs: request.deepResearch ? 1_800_000 : 180_000,
  });
  return answer.ok && typeof answer.response === "string" && answer.response
    ? { response: answer.response }
    : { reason: "no_response" };
}

async function checkGemini(request, adapter) {
  const connection = await adapter.connect(30_000, { foreground: false });
  if (!connection.ok) return { phase: "chrome_approval_required" };
  checkActive(request);
  const { targetId } = await adapter.send("Target.createTarget", { url: `${origin}/app`, background: true });
  let session;
  let shown = false;
  try {
    ({ sessionId: session } = await adapter.send("Target.attachToTarget", { targetId, flatten: true }));
    const expression = `(() => {
      if (location.origin === "https://accounts.google.com") return "sign_in";
      if (!(${guard})) return "unknown";
      if (${authenticated} && document.querySelector(${JSON.stringify(editor)})) return "ready";
      if (document.querySelector(${JSON.stringify(login)})) return "sign_in";
      return "unknown";
    })()`;
    const deadline = Date.now() + 25_000;
    while (Date.now() < deadline) {
      checkActive(request);
      const outcome = await adapter.send("Runtime.evaluate", { expression, returnByValue: true }, session, 3_000).catch(() => null);
      const state = outcome?.result?.value;
      if (state === "ready") return { phase: "ready" };
      if (state === "sign_in" && !shown) {
        await adapter.send("Target.activateTarget", { targetId });
        shown = true;
      }
      await new Promise(resolve => setTimeout(resolve, 500));
    }
    return { phase: shown ? "gemini_sign_in_required" : "gemini_sign_in_unverified" };
  } finally {
    if (session) await adapter.send("Target.detachFromTarget", { sessionId: session }, null, 1_000).catch(() => {});
    if (!shown) await adapter.send("Target.closeTarget", { targetId }, null, 1_000).catch(() => {});
  }
}

let adapter;
let active;

async function ask(request, controller) {
  const { signal } = controller;
  if (Number(process.versions.node.split(".")[0]) < 22) reject("node");
  checkActive(request);
  if (process.env.CHROME_DEVTOOLS_ACTIVE_PORT) {
    try {
      const details = bytes(process.env.CHROME_DEVTOOLS_ACTIVE_PORT, 1024).toString("utf8").trim().split(/\r?\n/).map(line => line.trim());
      if (details.length !== 2 || !/^\d{1,5}$/.test(details[0]) || Number(details[0]) === 0
          || Number(details[0]) > 65535 || !/^\/devtools\/browser\/[0-9a-f-]+$/i.test(details[1])) reject("debugging");
    } catch {
      reject("debugging");
    }
  }
  const data = bytes(request.adapter, 64 * 1024);
  if (createHash("sha256").update(data).digest("hex") !== request.sha) reject("adapter");
  const { chromeAutoConnect } = await import(`data:text/javascript;base64,${data.toString("base64")}`);
  if (signal.aborted) return { reason: signal.reason };
  adapter = chromeAutoConnect;
  active = { device: request.device, checkout: request.checkout, generation: request.generation };
  const scope = scopedAdapter(request, adapter, controller);
  const aborted = new Promise(resolve => {
    signal.addEventListener("abort", () => resolve({ reason: signal.reason }), { once: true });
  });
  try {
    const result = request.action === "check"
      ? checkGemini(request, scope.adapter)
      : guardedAsk(request, scope.adapter);
    return await Promise.race([aborted, result]);
  } finally {
    if (signal.aborted || request.action !== "check") await scope.closeTabs();
  }
}

function stop() {
  adapter?.ws?.close();
  process.exit(0);
}

// Release the approved socket when the toggle changes, including between questions.
setInterval(() => {
  if (!active) return;
  try {
    checkActive(active);
  } catch {
    stop();
  }
}, 250).unref();

const lines = createInterface({ input: process.stdin, crlfDelay: Infinity });
lines.on("close", stop);
let current;

function publish(outcome) {
  current = undefined;
  const payload = JSON.stringify(outcome);
  process.stdout.write(`${Buffer.byteLength(payload) < 512 * 1024 ? payload : '{"reason":"no_response"}'}\n`);
}

lines.on("line", line => {
  let request;
  try {
    request = JSON.parse(line);
  } catch {
    if (!current) publish({ reason: "transport" });
    return;
  }
  if (request?.action === "cancel") {
    current?.abort("cancelled");
    return;
  }
  if (current) return;
  current = new AbortController();
  void ask(request, current).then(publish, error => publish({ reason: error.reason ?? "transport" }));
});
