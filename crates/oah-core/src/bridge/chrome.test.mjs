import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { createInterface } from "node:readline";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const runner = fileURLToPath(new URL("chrome.mjs", import.meta.url));
const prompt = "Compare bounded queues for a public example.";

async function invoke(enabled, landingUrl, exercise, mutate = false, signedIn = true) {
  const checkout = mkdtempSync(join(tmpdir(), "oah-gemini-test-"));
  let worker;
  try {
    const device = join(checkout, "device.json");
    const adapter = join(checkout, "fixture.mjs");
    writeFileSync(device, JSON.stringify({ enabled, checkout }));
    const source = `
      import vm from "node:vm";
      let questions = 0;
      const sessions = new Set();
      let written;
      let connected = false;
      const location = new URL(${JSON.stringify(landingUrl)});
      const editor = { isContentEditable: true, focus() {} };
      const document = {
        querySelector: selector => selector.includes("SignOutOptions") && !${signedIn} ? null : editor,
        execCommand: (command, _, contents) => {
          if (command !== "insertText") throw Error("unexpected command");
          written = contents;
          return true;
        },
      };
      export const chromeAutoConnect = {
        ws: { close() { console.log("fixture socket closed"); } },
        async connect() {
          if (!connected) console.log("fixture opened Chrome");
          connected = true;
          return {ok:true};
        },
        isConnected() { return connected; },
        async askGemini({prompt, sessionKey}) {
          await this.connect();
          written = undefined;
          if (sessions.has(sessionKey)) throw Error("reused a previous chat");
          sessions.add(sessionKey);
          if (prompt === "Hold a public fixture question.") {
            await this.send("Target.createTarget", { url: "https://gemini.google.com/app", fixture: true });
            console.log("fixture waiting to send");
            await new Promise(resolve => setTimeout(resolve, 200));
            console.log("fixture attempted to resume");
          }
          try {
            await this.send("Input.insertText", {text:prompt}, "session");
          } catch (error) {
            if (written) throw Error("transmitted before refusing");
            throw error;
          }
          if (written !== prompt) throw Error("wrong prompt");
          console.log("fixture adapter asked a question");
          return {ok:true, response:"stub Gemini response " + (++questions)};
        },
        async send(method, params) {
          if (method === "Target.createTarget" && params.url === "https://gemini.google.com/app")
            return {targetId: params.fixture ? "cancelled-tab" : "owned-probe"};
          if (method === "Target.attachToTarget" && params.targetId === "owned-probe")
            return {sessionId:"probe-session"};
          if (method === "Target.closeTarget" && params.targetId === "cancelled-tab")
            console.log("fixture closed cancelled tab");
          if (method === "Target.detachFromTarget" || method === "Target.closeTarget") return {};
          if (method !== "Runtime.evaluate") throw Error("unguarded transport");
          try { return {result:{value: vm.runInNewContext(params.expression, {document, location})}}; }
          catch { return {exceptionDetails:{}}; }
        },
      };
    `;
    writeFileSync(adapter, mutate ? `${source}\nthrow Error("unchecked script executed");` : source);
    worker = spawn(process.execPath, [runner], { stdio: ["pipe", "pipe", "pipe"] });
    const done = once(worker, "close");
    let log = "";
    worker.stderr.setEncoding("utf8").on("data", chunk => { log += chunk; });
    const replies = createInterface({ input: worker.stdout })[Symbol.asyncIterator]();
    await exercise({
      async ask(question = prompt, reuseOnly = false, workerScope) {
        const sha = createHash("sha256").update(source).digest("hex");
        worker.stdin.write(JSON.stringify({ device, checkout, adapter, prompt: question, sha, reuseOnly, workerScope }) + "\n");
        const line = await replies.next();
        assert.equal(line.done, false, "adapter closed without a reply");
        return JSON.parse(line.value);
      },
      async check() {
        const sha = createHash("sha256").update(source).digest("hex");
        worker.stdin.write(JSON.stringify({ device, checkout, adapter, sha, action: "check" }) + "\n");
        const line = await replies.next();
        assert.equal(line.done, false, "adapter closed without a reply");
        return JSON.parse(line.value);
      },
      async waitForLog(marker) {
        while (!log.includes(marker)) await once(worker.stderr, "data");
      },
      cancel() {
        worker.stdin.write('{"action":"cancel"}\n');
      },
      async stop({ disable = false } = {}) {
        if (disable) writeFileSync(device, JSON.stringify({ enabled: false, checkout }));
        else worker.stdin.end();
        const [status] = await done;
        assert.equal(status, 0);
        return log;
      },
      allowWorkers(scopes) {
        writeFileSync(device, JSON.stringify({ enabled, checkout, worker_projects: scopes }));
      },
    });
  } finally {
    worker?.kill();
    rmSync(checkout, { recursive: true, force: true });
  }
}

test("the prompt enters only the Gemini application origin and path", { timeout: 5000 }, async () => {
  await invoke(true, "https://gemini.google.com/app", async ({ ask, stop }) => {
    assert.deepEqual(await ask(), { response: "stub Gemini response 1" });
    await stop();
  });
  await invoke(true, "https://gemini.google.com/u/1/app", async ({ ask, stop }) => {
    assert.deepEqual(await ask(), { response: "stub Gemini response 1" });
    await stop();
  });
  for (const url of [
    "https://gemini.google.com.example.com/app",
    "https://gemini.google.com/accounts",
    "http://gemini.google.com/app",
  ]) {
    await invoke(true, url, async ({ ask, stop }) => {
      assert.deepEqual(await ask(), { reason: "editor" });
      await stop();
    });
  }
});

test("off and changed local adapter bytes stop before transport", { timeout: 5000 }, async () => {
  for (const [enabled, mutate, reason] of [[false, false, "off"], [true, true, "adapter"]]) {
    await invoke(enabled, "https://gemini.google.com/app", async ({ ask, stop }) => {
      assert.deepEqual(await ask(), { reason });
      assert.equal(await stop(), "");
    }, mutate);
  }
});

test("one MCP session reuses the adapter for fresh chats and OFF closes it while idle", { timeout: 5000 }, async () => {
  await invoke(true, "https://gemini.google.com/app", async ({ ask, stop }) => {
    assert.deepEqual(await ask(), { response: "stub Gemini response 1" });
    assert.deepEqual(await ask("Compare another public example."), { response: "stub Gemini response 2" });
    assert.match(await stop({ disable: true }), /fixture socket closed/);
  });
});

test("the login check sends no question and a guest cannot submit a prompt", { timeout: 5000 }, async () => {
  await invoke(true, "https://gemini.google.com/app", async ({ check, ask, stop }) => {
    assert.deepEqual(await check(), { phase: "ready" });
    assert.deepEqual(await ask(), { response: "stub Gemini response 1" });
    await stop();
  });
  await invoke(true, "https://gemini.google.com/app", async ({ ask, stop }) => {
    assert.deepEqual(await ask(), { reason: "sign_in" });
    assert.doesNotMatch(await stop(), /adapter asked a question/);
  }, false, false);
});

test("workers can reuse an approved Chrome connection and cannot open one", { timeout: 5000 }, async () => {
  await invoke(true, "https://gemini.google.com/app", async ({ ask, check, stop }) => {
    assert.deepEqual(await ask(prompt, true), { reason: "approval_required" });
    assert.deepEqual(await check(), { phase: "ready" });
    assert.deepEqual(await ask(prompt, true), { response: "stub Gemini response 1" });
    assert.deepEqual(await ask("Compare another public example.", true), { response: "stub Gemini response 2" });
    assert.equal((await stop()).match(/fixture opened Chrome/g)?.length, 1);
  });
});

test("cancelling one question closes its tab and keeps the approved connection", { timeout: 5000 }, async () => {
  await invoke(true, "https://gemini.google.com/app", async ({ ask, check, cancel, waitForLog, stop }) => {
    assert.deepEqual(await check(), { phase: "ready" });
    const pending = ask("Hold a public fixture question.", true);
    await waitForLog("fixture waiting to send");
    cancel();
    assert.deepEqual(await pending, { reason: "cancelled" });
    await waitForLog("fixture attempted to resume");
    assert.deepEqual(await ask(prompt, true), { response: "stub Gemini response 1" });
    const log = await stop();
    assert.match(log, /fixture closed cancelled tab/);
    assert.equal(log.match(/fixture adapter asked a question/g)?.length, 1);
    assert.equal(log.match(/fixture opened Chrome/g)?.length, 1);
  });
});

test("worker revocation preserves the approved Chrome connection for other sessions", { timeout: 5000 }, async () => {
  const scope = { Folder: "public fixture" };
  await invoke(true, "https://gemini.google.com/app", async ({ ask, check, stop, allowWorkers }) => {
    assert.deepEqual(await check(), { phase: "ready" });
    allowWorkers([scope]);
    assert.deepEqual(await ask(prompt, true, scope), { response: "stub Gemini response 1" });
    allowWorkers([]);
    assert.deepEqual(await ask(prompt, true, scope), { reason: "worker_revoked" });
    assert.deepEqual(await ask(prompt), { response: "stub Gemini response 2" });
    assert.equal((await stop()).match(/fixture opened Chrome/g)?.length, 1);
  });
});
