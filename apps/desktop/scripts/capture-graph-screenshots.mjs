#!/usr/bin/env node
/**
 * Capture bilingual (EN/KO) Wiki Graph and Database Map screenshots at 2720x1800 (1360x900 @ 2x)
 * using the synthetic bookstore example project and headless Chrome CDP.
 */
import { spawn } from "node:child_process";
import fs from "node:fs/promises";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, "../../..");
const uiDir = path.join(repoRoot, "apps/desktop/ui");
const outDir = path.join(repoRoot, "docs/assets/desktop-v1.7.16");

const CHROME_CANDIDATES = [
  process.env.CHROME_PATH,
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  "/Applications/Chromium.app/Contents/MacOS/Chromium",
].filter(Boolean);

const SHOTS = [
  {
    file: "wiki-graph-en.jpg",
    query: "graph=wiki&locale=en&theme=light&sample=bookstore",
  },
  {
    file: "wiki-graph-ko.jpg",
    query: "graph=wiki&locale=ko&theme=light&sample=bookstore",
  },
  {
    file: "db-map-en.jpg",
    query: "graph=database&locale=en&theme=light&sample=bookstore",
  },
  {
    file: "db-map-ko.jpg",
    query: "graph=database&locale=ko&theme=light&sample=bookstore",
  },
];

async function findChrome() {
  for (const candidate of CHROME_CANDIDATES) {
    try {
      await fs.access(candidate);
      return candidate;
    } catch {
      // try next
    }
  }
  throw new Error("Could not find Chrome/Chromium binary. Set CHROME_PATH.");
}

function getFreePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.unref();
    server.on("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const addr = server.address();
      server.close(() => resolve(addr.port));
    });
  });
}

async function waitForHttp(url, timeoutMs = 15000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const res = await fetch(url);
      if (res.ok) return;
    } catch {
      // retry
    }
    await new Promise((r) => setTimeout(r, 150));
  }
  throw new Error(`Timed out waiting for ${url}`);
}

class CdpClient {
  constructor(wsUrl) {
    this.ws = new WebSocket(wsUrl);
    this.nextId = 1;
    this.pending = new Map();
    this.ready = new Promise((resolve, reject) => {
      this.ws.addEventListener("open", resolve, { once: true });
      this.ws.addEventListener("error", reject, { once: true });
    });
    this.ws.addEventListener("message", (event) => {
      const msg = JSON.parse(String(event.data));
      if (msg.id && this.pending.has(msg.id)) {
        const { resolve, reject } = this.pending.get(msg.id);
        this.pending.delete(msg.id);
        if (msg.error) reject(new Error(`${msg.error.code}: ${msg.error.message}`));
        else resolve(msg.result);
      }
    });
  }

  async send(method, params = {}) {
    await this.ready;
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      this.ws.send(JSON.stringify({ id, method, params }));
    });
  }

  close() {
    this.ws.close();
  }
}

async function main() {
  const chromePath = await findChrome();
  const vitePort = await getFreePort();
  const cdpPort = await getFreePort();
  const userDataDir = await fs.mkdtemp(path.join(os.tmpdir(), "oah-chrome-"));

  await fs.mkdir(outDir, { recursive: true });

  const vite = spawn(
    path.join(uiDir, "node_modules/.bin/vite"),
    ["--host", "127.0.0.1", "--port", String(vitePort), "--strictPort"],
    { cwd: uiDir, stdio: ["ignore", "pipe", "pipe"] },
  );

  const chrome = spawn(
    chromePath,
    [
      "--headless=new",
      "--disable-gpu",
      "--no-first-run",
      "--no-default-browser-check",
      "--hide-scrollbars",
      `--remote-debugging-port=${cdpPort}`,
      `--user-data-dir=${userDataDir}`,
      "about:blank",
    ],
    { stdio: ["ignore", "pipe", "pipe"] },
  );

  try {
    await waitForHttp(`http://127.0.0.1:${vitePort}/tests/visual/graph.html`);
    await waitForHttp(`http://127.0.0.1:${cdpPort}/json/list`);

    const targets = await (await fetch(`http://127.0.0.1:${cdpPort}/json/list`)).json();
    const pageTarget = targets.find((t) => t.type === "page");
    if (!pageTarget?.webSocketDebuggerUrl) {
      throw new Error("No Chrome page target found");
    }

    const cdp = new CdpClient(pageTarget.webSocketDebuggerUrl);
    await cdp.send("Page.enable");
    await cdp.send("Runtime.enable");
    await cdp.send("Emulation.setDeviceMetricsOverride", {
      width: 1360,
      height: 900,
      deviceScaleFactor: 2,
      mobile: false,
    });

    for (const shot of SHOTS) {
      const url = `http://127.0.0.1:${vitePort}/tests/visual/graph.html?${shot.query}`;
      await cdp.send("Page.navigate", { url });

      // Wait until .graph-drawing is rendered and fonts are ready
      const deadline = Date.now() + 15000;
      let ready = false;
      while (Date.now() < deadline) {
        const evalRes = await cdp.send("Runtime.evaluate", {
          expression: `Boolean(document.querySelector(".graph-drawing") && document.querySelector(".graph-workspace"))`,
          returnByValue: true,
        });
        if (evalRes.result?.value === true) {
          ready = true;
          break;
        }
        await new Promise((r) => setTimeout(r, 150));
      }
      if (!ready) {
        throw new Error(`Graph did not render for ${shot.file}`);
      }

      await cdp.send("Runtime.evaluate", {
        expression: `(async () => {
          await document.fonts.ready;
          await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
        })()`,
        awaitPromise: true,
      });
      await new Promise((r) => setTimeout(r, 300));

      const { data } = await cdp.send("Page.captureScreenshot", {
        format: "jpeg",
        quality: 92,
      });
      const outPath = path.join(outDir, shot.file);
      await fs.writeFile(outPath, Buffer.from(data, "base64"));
      console.log(`Captured ${path.relative(repoRoot, outPath)}`);
    }

    cdp.close();
  } finally {
    chrome.kill("SIGTERM");
    vite.kill("SIGTERM");
    await fs.rm(userDataDir, { recursive: true, force: true }).catch(() => {});
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
