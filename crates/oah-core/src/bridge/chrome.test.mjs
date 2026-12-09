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
        async connect() { return {ok:true}; },
        async askGemini({prompt, sessionKey}) {
          written = undefined;
          if (sessions.has(sessionKey)) throw Error("reused a previous chat");
          sessions.add(sessionKey);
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
            return {targetId:"owned-probe"};
          if (method === "Target.attachToTarget" && params.targetId === "owned-probe")
            return {sessionId:"probe-session"};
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
      async ask(question = prompt) {
        const sha = createHash("sha256").update(source).digest("hex");
        worker.stdin.write(JSON.stringify({ device, checkout, adapter, prompt: question, sha }) + "\n");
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
      async stop({ disable = false } = {}) {
        if (disable) writeFileSync(device, JSON.stringify({ enabled: false, checkout }));
        else worker.stdin.end();
        const [status] = await done;
        assert.equal(status, 0);
        return log;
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
