// Run with node --test apps/desktop/scripts/smoke-start.test.mjs. The app fixtures need no Desktop build.
import assert from "node:assert/strict";
import { execFile, spawn } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, statSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";

import { appLaunchOptions, nativeAppLayout, nativeReleaseSmoke, releaseEnvironment, stopSupervisorDaemon } from "./smoke-start.mjs";
import { workspaceVersion } from "./stage-cli.mjs";

const smokeCommand = fileURLToPath(new URL("./smoke-start.mjs", import.meta.url));
const run = promisify(execFile);
const mac = { skip: process.platform !== "darwin" || process.arch !== "arm64" };
const linux = { skip: process.platform !== "linux" || process.arch !== "x64" };
const previousVersion = "1.7.14";
const candidateVersion = "1.9.11";

function tempDir(t) {
  const root = mkdtempSync(join(realpathSync(tmpdir()), "oah-smoke-fixture-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  return root;
}

function executable(file, code) {
  const quote = (arg) => "'" + arg.replaceAll("'", "'\\''") + "'";
  writeFileSync(file, `#!/bin/sh\nexec ${quote(process.execPath)} -e ${quote(code)} -- "$@"\n`, { mode: 0o755 });
}

// Fixture probes observe the same isolated environment from Desktop and from the installed hook executable.
const assertIsolation = `
  for (const name of ["OPEN_AGENT_HARNESS_PYTHON", "_OAH_PYTHON_HANDOFF", "OAH_DEV_CLI",
                       "OAH_PROJECT_TOOLS_BIN", "GIT_DIR"]) {
    assert.equal(process.env[name], undefined, name);
  }
  const scratch = path.dirname(process.env.OAH_HOME);
  assert.ok(path.isAbsolute(scratch));
  assert.equal(process.cwd(), path.join(scratch, "repo"));
  assert.equal(process.env.HOME, path.join(scratch, "user"));
  assert.equal(process.env.OAH_STATE_DIR, path.join(scratch, "lease-state"));
`;

function fixture(root, name, version, { previous = false, upgrade = false, keep = false, legacy = false, isolated = true } = {}) {
  const bundle = join(root, `${name}.app`);
  const macos = join(bundle, "Contents", "MacOS");
  const app = join(macos, "oah-desktop");
  const cli = join(macos, "oah");
  const launches = join(root, `${name}-launches`);
  mkdirSync(macos, { recursive: true });
  executable(cli, `
    const assert = require("node:assert/strict");
    const path = require("node:path");
    ${isolated ? assertIsolation : ""}
    if (process.argv[1] === "--version") console.log(${JSON.stringify(`oah ${version}`)});
    else {
      assert.deepEqual(process.argv.slice(1), ["status", "--json"]);
      console.log(JSON.stringify({leases: []}));
    }
  `);
  executable(app, `
    const assert = require("node:assert/strict");
    const fs = require("node:fs");
    const path = require("node:path");
    ${isolated ? assertIsolation : ""}
    const home = process.env.OAH_HOME;
    const pid = path.join(home, "previous-pid");
    if (${previous}) fs.writeFileSync(pid, String(process.pid));
    if (${upgrade}) {
      const old = Number(fs.readFileSync(pid, "utf8"));
      assert.throws(() => process.kill(old, 0), { code: "ESRCH" });
    }
    const installed = path.join(home, "bin", "oah");
    const source = ${JSON.stringify(cli)};
    if (!${keep} && (!fs.existsSync(installed) || !fs.readFileSync(installed).equals(fs.readFileSync(source)))) {
      fs.mkdirSync(path.dirname(installed), { recursive: true });
      fs.copyFileSync(source, installed);
      fs.chmodSync(installed, 0o755);
    }
    fs.appendFileSync(${JSON.stringify(launches)}, "started\\n");
    setInterval(() => {}, 1000);
  `);
  if (legacy) writeFileSync(join(macos, "oah-project-tools"), "legacy runner");
  return { app, bundle, cli, launches };
}

function runNative(app, options = {}) {
  // These fixtures never take the Desktop OS lock. An interactive app may be running on the test host.
  return nativeReleaseSmoke({ app, timeout: 10, expectedVersion: candidateVersion, ...options }, {
    checkDesktopIdle() {},
    restartSettleMs: 5000,
  });
}

function assertCandidate(summary) {
  assert.equal(summary.ok, true, summary.error);
  assert.equal(summary.mode, "native-release");
  assert.equal(summary.python_override, "unset");
  assert.equal(summary.candidate.legacy_runner_present, false);
  assert.equal(summary.first.version, `oah ${candidateVersion}`);
  assert.equal(summary.first.cli_sha256, summary.candidate.bundled_cli_sha256);
  assert.deepEqual(summary.first.status, { leases: [], state_created: false });
  assert.deepEqual(summary.second, { app_running: true, unchanged: true });
  assert.equal(existsSync(dirname(dirname(dirname(summary.cli_path)))), false, "owned scratch was removed");
}

test("a native candidate starts and restarts with a stable CLI and read-only status", mac, async (t) => {
  const root = tempDir(t);
  const candidate = fixture(root, "Candidate with spaces", candidateVersion);
  // A runner outside the actual executable directory is irrelevant.
  writeFileSync(join(root, "oah-project-tools"), "unrelated runner");
  const foreign = join(root, "unowned state");
  mkdirSync(foreign);
  const sentinel = join(foreign, "sentinel");
  writeFileSync(sentinel, "preserved");
  const inherited = { OAH_HOME: foreign, OAH_STATE_DIR: foreign, OPEN_AGENT_HARNESS_PYTHON: "wrong-python",
    _OAH_PYTHON_HANDOFF: "1", OAH_DEV_CLI: "wrong-cli", OAH_PROJECT_TOOLS_BIN: "wrong-runner", GIT_DIR: foreign };
  for (const [name, value] of Object.entries(inherited)) {
    const saved = process.env[name];
    process.env[name] = value;
    t.after(() => {
      if (saved === undefined) delete process.env[name];
      else process.env[name] = saved;
    });
  }
  const summary = await runNative(candidate.bundle);
  assertCandidate(summary);
  assert.equal(summary.candidate.app, candidate.app);
  assert.equal(readFileSync(candidate.launches, "utf8"), "started\nstarted\n");
  assert.equal(readFileSync(sentinel, "utf8"), "preserved");
  assert.ok(existsSync(candidate.cli));
});

test("a separate 1.7.14 app seeds the CLI before the candidate replaces it", mac, async (t) => {
  const root = tempDir(t);
  const previous = fixture(root, "Old", previousVersion, { previous: true, legacy: true });
  const candidate = fixture(root, "Candidate", candidateVersion, { upgrade: true });
  mkdirSync(join(previous.bundle, "Contents", "Resources"));
  writeFileSync(join(previous.bundle, "Contents", "Resources", "libpython3.11.dylib"), "legacy runtime");
  const summary = await runNative(candidate.app, { previousApp: previous.bundle, previousVersion });
  assertCandidate(summary);
  assert.equal(summary.previous.app, previous.app);
  assert.equal(summary.previous.legacy_runner_present, true);
  assert.equal(summary.previous.version, `oah ${previousVersion}`);
  assert.equal(summary.previous.cli_sha256, summary.previous.bundled_cli_sha256);
  assert.notEqual(summary.candidate.app_sha256, summary.previous.app_sha256);
  assert.notEqual(summary.first.cli_sha256, summary.previous.cli_sha256);
  assert.equal(readFileSync(previous.launches, "utf8"), "started\n");
  assert.equal(readFileSync(candidate.launches, "utf8"), "started\nstarted\n");
});

test("the command refuses a runner in the candidate bundle before Desktop starts", mac, async (t) => {
  const candidate = fixture(tempDir(t), "With runner", candidateVersion, { legacy: true });
  await assert.rejects(
    run(process.execPath, [smokeCommand, "--native-release", "--app", candidate.bundle, "--expected-version", candidateVersion]),
    (error) => {
      assert.equal(error.code, 1);
      const summary = JSON.parse(error.stdout);
      assert.match(summary.error, /candidate contains the legacy packaged runner/);
      assert.equal(summary.candidate.legacy_runner, join(dirname(candidate.app), "oah-project-tools"));
      assert.equal(summary.candidate.legacy_runner_present, true);
      assert.equal(summary.cli_path, undefined);
      assert.equal(existsSync(candidate.launches), false);
      return true;
    },
  );
});

test("the candidate cannot pass while the previous CLI remains installed", mac, async (t) => {
  const root = tempDir(t);
  const previous = fixture(root, "Old", previousVersion, { previous: true });
  const candidate = fixture(root, "Candidate", candidateVersion, { upgrade: true, keep: true });
  const summary = await runNative(candidate.app, { previousApp: previous.app, previousVersion });
  assert.equal(summary.ok, false);
  assert.equal(summary.previous.version, `oah ${previousVersion}`, summary.error);
  assert.match(summary.error, /candidate Desktop did not install.*previous CLI \(oah 1\.7\.14\) remained/);
  assert.equal(readFileSync(candidate.launches, "utf8"), "started\n");
  assert.equal(existsSync(summary.cli_path), false);
});

test("native smoke refuses Python in the candidate resources before launching Desktop", mac, async (t) => {
  const candidate = fixture(tempDir(t), "With Python", candidateVersion);
  const resources = join(candidate.bundle, "Contents", "Resources");
  mkdirSync(resources);
  writeFileSync(join(resources, "libpython3.11.dylib"), "legacy runtime");
  const summary = await runNative(candidate.bundle);
  assert.equal(summary.ok, false);
  assert.match(summary.error, /package contains bundled Python/);
  assert.equal(summary.cli_path, undefined);
  assert.equal(existsSync(candidate.launches), false);
});

test("the Windows release environment creates AppData directories inside the disposable profile", (t) => {
  const root = tempDir(t);
  const { env } = releaseEnvironment(root, "win32");
  assert.equal(env.USERPROFILE, join(root, "user"));
  assert.equal(env.OAH_HOME, join(root, "oah"));
  assert.equal(env.WEBVIEW2_USER_DATA_FOLDER, join(env.USERPROFILE, "WebView2"));
  assert.equal(env.LOCALAPPDATA, join(env.USERPROFILE, "AppData", "Local"));
  assert.equal(env.APPDATA, join(env.USERPROFILE, "AppData", "Roaming"));
  assert.ok(statSync(env.LOCALAPPDATA, { throwIfNoEntry: false })?.isDirectory(), "Local AppData must exist");
  assert.ok(statSync(env.APPDATA, { throwIfNoEntry: false })?.isDirectory(), "Roaming AppData must exist");
});

test("the Linux release environment forwards display settings while isolating XDG and OAH paths", (t) => {
  const root = tempDir(t);
  const overrides = {
    DISPLAY: ":99",
    XAUTHORITY: "/tmp/xauth-test",
    WEBKIT_DISABLE_DMABUF_RENDERER: "1",
    OPEN_AGENT_HARNESS_PYTHON: "wrong-python",
    OAH_DEV_CLI: "wrong-cli",
  };
  for (const [name, value] of Object.entries(overrides)) {
    const saved = process.env[name];
    process.env[name] = value;
    t.after(() => {
      if (saved === undefined) delete process.env[name];
      else process.env[name] = saved;
    });
  }
  const { env } = releaseEnvironment(root, "linux");
  assert.equal(env.DISPLAY, ":99");
  assert.equal(env.XAUTHORITY, "/tmp/xauth-test");
  assert.equal(env.WEBKIT_DISABLE_DMABUF_RENDERER, "1");
  assert.equal(env.HOME, join(root, "user"));
  assert.equal(env.XDG_CONFIG_HOME, join(root, "user", "config"));
  assert.equal(env.OAH_HOME, join(root, "oah"));
  assert.equal(env.OAH_STATE_DIR, join(root, "lease-state"));
  assert.equal(env.OPEN_AGENT_HARNESS_PYTHON, undefined);
  assert.equal(env.OAH_DEV_CLI, undefined);
});

test("Linux AppImage launches from squashfs-root/usr with APPDIR while deb keeps repo cwd", (t) => {
  const root = tempDir(t);
  const isolation = releaseEnvironment(root, "linux");

  const debBin = join(root, "extracted-deb", "usr", "bin");
  mkdirSync(debBin, { recursive: true });
  const debApp = join(debBin, "oah-desktop");
  writeFileSync(debApp, "");
  const debLaunch = appLaunchOptions(debApp, isolation, "linux");
  assert.equal(debLaunch.cwd, isolation.cwd);
  assert.equal(debLaunch.env.APPDIR, undefined);

  const appDir = join(root, "squashfs-root");
  const appBin = join(appDir, "usr", "bin");
  mkdirSync(appBin, { recursive: true });
  writeFileSync(join(appDir, "AppRun"), "#!/bin/sh\n");
  const appImageApp = join(appBin, "oah-desktop");
  writeFileSync(appImageApp, "");
  const appImageLaunch = appLaunchOptions(appImageApp, isolation, "linux");
  assert.equal(appImageLaunch.cwd, join(appDir, "usr"));
  assert.equal(appImageLaunch.env.APPDIR, appDir);
  assert.equal(appImageLaunch.env.OAH_HOME, isolation.env.OAH_HOME);
  assert.equal(appImageLaunch.env.OAH_STATE_DIR, isolation.env.OAH_STATE_DIR);
});

test("native mode validates the canonical Windows, macOS and Linux executable layouts", (t) => {
  const root = tempDir(t);
  const windows = join(root, "Windows installation");
  mkdirSync(windows);
  const app = join(windows, "oah-desktop.exe");
  writeFileSync(app, "");
  assert.deepEqual(nativeAppLayout(app, "win32"), {
    app, bundled_cli: join(windows, "oah.exe"), legacy_runner: join(windows, "oah-project-tools.exe"),
  });
  assert.throws(() => nativeAppLayout(windows, "win32"), /expected a regular Desktop executable/);
  const linuxBin = join(root, "extracted-deb", "usr", "bin");
  mkdirSync(linuxBin, { recursive: true });
  const linuxApp = join(linuxBin, "oah-desktop");
  writeFileSync(linuxApp, "");
  assert.deepEqual(nativeAppLayout(linuxApp, "linux"), {
    app: linuxApp, bundled_cli: join(linuxBin, "oah"), legacy_runner: join(linuxBin, "oah-project-tools"),
  });
  assert.throws(() => nativeAppLayout(linuxBin, "linux"), /expected a regular Desktop executable/);
  if (process.platform !== "win32") {
    const fake = join(root, "oah-desktop");
    writeFileSync(fake, "");
    assert.throws(() => nativeAppLayout(fake, "darwin"), /Contents\/MacOS/);
    const alias = join(root, "Alias.app", "Contents", "MacOS", "oah-desktop");
    mkdirSync(dirname(alias), { recursive: true });
    symlinkSync(fake, alias);
    assert.throws(() => nativeAppLayout(alias, "darwin"), /expected a regular Desktop executable/);
    const linuxAlias = join(root, "linux-alias", "oah-desktop");
    mkdirSync(dirname(linuxAlias), { recursive: true });
    symlinkSync(fake, linuxAlias);
    assert.throws(() => nativeAppLayout(linuxAlias, "linux"), /expected a regular Desktop executable/);
  }
});

test("a native Linux x64 candidate starts and restarts with a stable CLI and read-only status", linux, async (t) => {
  const root = tempDir(t);
  const bin = join(root, "squashfs-root", "usr", "bin");
  const app = join(bin, "oah-desktop");
  const cli = join(bin, "oah");
  const launches = join(root, "linux-launches");
  mkdirSync(bin, { recursive: true });
  executable(cli, `
    const assert = require("node:assert/strict");
    const path = require("node:path");
    ${assertIsolation}
    if (process.argv[1] === "--version") console.log(${JSON.stringify(`oah ${candidateVersion}`)});
    else {
      assert.deepEqual(process.argv.slice(1), ["status", "--json"]);
      console.log(JSON.stringify({leases: []}));
    }
  `);
  executable(app, `
    const assert = require("node:assert/strict");
    const fs = require("node:fs");
    const path = require("node:path");
    ${assertIsolation}
    const installed = path.join(process.env.OAH_HOME, "bin", "oah");
    const source = ${JSON.stringify(cli)};
    if (!fs.existsSync(installed) || !fs.readFileSync(installed).equals(fs.readFileSync(source))) {
      fs.mkdirSync(path.dirname(installed), { recursive: true });
      fs.copyFileSync(source, installed);
      fs.chmodSync(installed, 0o755);
    }
    fs.appendFileSync(${JSON.stringify(launches)}, "started\\n");
    setInterval(() => {}, 1000);
  `);
  const summary = await runNative(app);
  assertCandidate(summary);
  assert.equal(summary.platform, "linux/x64");
  assert.equal(summary.candidate.app, app);
  assert.equal(readFileSync(launches, "utf8"), "started\nstarted\n");
});

test("the original command still emits its original startup JSON", { skip: process.platform === "win32" }, async (t) => {
  const version = workspaceVersion();
  const candidate = fixture(tempDir(t), "Default", version, { isolated: false });
  const { stdout } = await run(process.execPath, [smokeCommand, "--app", candidate.app, "--timeout", "15"]);
  const summary = JSON.parse(stdout);
  assert.deepEqual(summary, {
    app: candidate.app, oah_home_was_empty: true, cli_path: summary.cli_path,
    first: { cli_appeared: true, version: `oah ${version}`, app_running: true },
    second: { app_running: true, unchanged: true }, ok: true,
  });
  assert.equal(readFileSync(candidate.launches, "utf8"), "started\nstarted\n");
  assert.equal(existsSync(summary.cli_path), false);
});

test("smoke cleanup stops the Supervisor daemon before deleting disposable OAH_HOME", mac, async (t) => {
  const root = tempDir(t);
  const stopLog = join(root, "supervisor-stop-calls");
  const bundle = join(root, "SupervisorCleanup.app");
  const macos = join(bundle, "Contents", "MacOS");
  const app = join(macos, "oah-desktop");
  const cli = join(macos, "oah");
  mkdirSync(macos, { recursive: true });
  executable(cli, `
    const assert = require("node:assert/strict");
    const fs = require("node:fs");
    const path = require("node:path");
    ${assertIsolation}
    if (process.argv[1] === "--version") {
      console.log(${JSON.stringify(`oah ${candidateVersion}`)});
    } else if (process.argv[1] === "supervisor") {
      assert.deepEqual(process.argv.slice(1), ["supervisor", "stop", "--force"]);
      fs.appendFileSync(${JSON.stringify(stopLog)}, process.env.OAH_HOME + "\\n");
      const lock = path.join(process.env.OAH_HOME, "supervisor", "daemon.lock");
      if (fs.existsSync(lock)) fs.unlinkSync(lock);
    } else {
      assert.deepEqual(process.argv.slice(1), ["status", "--json"]);
      console.log(JSON.stringify({ leases: [] }));
    }
  `);
  executable(app, `
    const fs = require("node:fs");
    const path = require("node:path");
    const home = process.env.OAH_HOME;
    const installed = path.join(home, "bin", "oah");
    const source = ${JSON.stringify(cli)};
    if (!fs.existsSync(installed) || !fs.readFileSync(installed).equals(fs.readFileSync(source))) {
      fs.mkdirSync(path.dirname(installed), { recursive: true });
      fs.copyFileSync(source, installed);
      fs.chmodSync(installed, 0o755);
    }
    const supDir = path.join(home, "supervisor");
    fs.mkdirSync(supDir, { recursive: true });
    fs.writeFileSync(path.join(supDir, "daemon.lock"), "locked");
    setInterval(() => {}, 1000);
  `);
  const summary = await runNative(bundle);
  assertCandidate(summary);
  assert.equal(existsSync(stopLog), true, "expected cleanup to invoke oah supervisor stop --force");
  const recorded = readFileSync(stopLog, "utf8").trim().split("\n");
  assert.equal(recorded.length, 1);
  assert.equal(recorded[0], dirname(dirname(summary.cli_path)));
});

test("stopSupervisorDaemon forwards exact env and kills lingering daemon.json PID when stop fails", { skip: process.platform === "win32" }, async (t) => {
  const root = tempDir(t);
  const oahHome = join(root, "oah");
  const supDir = join(oahHome, "supervisor");
  const cli = join(oahHome, "bin", "oah");
  const envLog = join(root, "stop-env.json");
  mkdirSync(dirname(cli), { recursive: true });
  mkdirSync(supDir, { recursive: true });

  const daemon = spawn(process.execPath, ["-e", "setInterval(() => {}, 1000)"], {
    detached: true,
    stdio: "ignore",
  });
  t.after(() => {
    try { process.kill(daemon.pid, "SIGKILL"); } catch {}
  });
  writeFileSync(join(supDir, "daemon.json"), JSON.stringify({ pid: daemon.pid }));
  writeFileSync(join(supDir, "daemon.lock"), "locked");

  executable(cli, `
    const fs = require("node:fs");
    fs.writeFileSync(${JSON.stringify(envLog)}, JSON.stringify({
      OAH_HOME: process.env.OAH_HOME,
      HOME: process.env.HOME,
      XDG_RUNTIME_DIR: process.env.XDG_RUNTIME_DIR,
    }));
    process.exit(1);
  `);

  const env = {
    PATH: process.env.PATH,
    HOME: join(root, "user"),
    XDG_RUNTIME_DIR: join(root, "runtime"),
    OAH_HOME: oahHome,
  };
  await stopSupervisorDaemon(cli, env, oahHome, root);

  const recorded = JSON.parse(readFileSync(envLog, "utf8"));
  assert.deepEqual(recorded, {
    OAH_HOME: oahHome,
    HOME: env.HOME,
    XDG_RUNTIME_DIR: env.XDG_RUNTIME_DIR,
  });
  assert.throws(() => process.kill(daemon.pid, 0), { code: "ESRCH" });
});

test("stopSupervisorDaemon enforces timeout and kills lingering daemon.json PID when stop hangs", { skip: process.platform === "win32" }, async (t) => {
  const root = tempDir(t);
  const oahHome = join(root, "oah");
  const supDir = join(oahHome, "supervisor");
  const cli = join(oahHome, "bin", "oah");
  mkdirSync(dirname(cli), { recursive: true });
  mkdirSync(supDir, { recursive: true });

  const daemon = spawn(process.execPath, ["-e", "setInterval(() => {}, 1000)"], {
    detached: true,
    stdio: "ignore",
  });
  t.after(() => {
    try { process.kill(daemon.pid, "SIGKILL"); } catch {}
  });
  writeFileSync(join(supDir, "daemon.json"), JSON.stringify({ pid: daemon.pid }));

  executable(cli, "setInterval(() => {}, 1000);");

  const started = Date.now();
  await stopSupervisorDaemon(cli, { PATH: process.env.PATH, OAH_HOME: oahHome }, oahHome, root, { stopTimeoutMs: 250 });
  assert.ok(Date.now() - started < 5_000, "hanging supervisor stop must time out promptly");
  assert.throws(() => process.kill(daemon.pid, 0), { code: "ESRCH" });
});
