// 데스크톱 시작 점검: 빌드된 앱을 빈 OAH_HOME 으로 두 번 띄워 CLI 복사본과 그 버전, 두 번째 시작의 무변경을 본다.
//
// Usage: node apps/desktop/scripts/smoke-start.mjs --app <built oah-desktop binary> [--timeout <seconds>]
// Native release: add --native-release [--expected-version <version>]
//                [--previous-app <installed app> --previous-version <version>]
//
// Used by the manual desktop workflow job on macOS, Windows and Linux. It starts the app with OAH_HOME set to a new
// empty temporary folder, waits for OAH_HOME/bin/oah[.exe] to appear, runs it with --version and requires
// `oah <workspace version>`, and checks the app is still running. It stops the app, starts it again, and requires
// the copied file to keep its bytes and modification time. It prints one JSON summary line and exits non-zero on
// any failure. It observes the app; it does not stand in for the real-machine checks of a person using it.
//
// Native release mode takes a macOS arm64 .app (or its Contents/MacOS/oah-desktop), an installed Windows x64
// oah-desktop.exe, or an installed/extracted Linux x86_64 oah-desktop. Run it on an idle test machine with Git on
// PATH: Desktop uses an OS-level single-instance lock. Upgrade means starting the separately supplied apps in
// sequence with the same disposable OAH_HOME.
// It checks the old and new Desktop-created CLI copies, not installer/update behavior or existing user data.

import { spawn, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join, resolve } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { pathToFileURL } from "node:url";

import { assertNativeAppPackage, nativeAppLayout } from "./native-package.mjs";
import { workspaceVersion } from "./stage-cli.mjs";

export { nativeAppLayout } from "./native-package.mjs";

const SECOND_START_SETTLE_MS = 10_000;

function parseArgs(argv) {
  const options = { app: null, timeout: 90 };
  for (let i = 0; i < argv.length; i += 1) {
    const name = argv[i];
    if (name === "--native-release") {
      options.nativeRelease = true;
      continue;
    }
    const value = argv[++i];
    if (!value || value.startsWith("--")) throw new Error(`missing value for ${name}`);
    if (name === "--app") options.app = resolve(value);
    else if (name === "--timeout" && Number.isFinite(Number(value)) && Number(value) > 0) options.timeout = Number(value);
    else if (name === "--expected-version") options.expectedVersion = value;
    else if (name === "--previous-app") options.previousApp = resolve(value);
    else if (name === "--previous-version") options.previousVersion = value;
    else throw new Error(`unknown or incomplete option ${name}`);
  }
  if (!options.app) throw new Error("--app is required");
  if (!options.nativeRelease && (options.expectedVersion || options.previousApp || options.previousVersion)) {
    throw new Error("--expected-version, --previous-app and --previous-version require --native-release");
  }
  if (Boolean(options.previousApp) !== Boolean(options.previousVersion)) {
    throw new Error("--previous-app and --previous-version must be supplied together");
  }
  return options;
}

function sha256(file) {
  return createHash("sha256").update(readFileSync(file)).digest("hex");
}

function startApp(app, oahHome, isolation) {
  const child = spawn(app, [], {
    // Keep native-release stdout available for the JSON report.
    stdio: ["ignore", "inherit", "inherit"],
    env: { ...process.env, OAH_HOME: oahHome },
    // On Unix, isolate Desktop and its WebKitGTK helper children in their own process group so
    // stopApp can reap the entire tree and nothing holds Xvfb or stderr pipes open after exit.
    ...(process.platform !== "win32" ? { detached: true } : {}),
    ...isolation,
    shell: false,
  });
  const state = { exited: false, code: null };
  child.on("exit", (code) => Object.assign(state, { exited: true, code }));
  child.on("error", (error) => Object.assign(state, { exited: true, code: `spawn error: ${error.message}` }));
  return { child, state };
}

function signalProcessTree(child, signal) {
  if (process.platform !== "win32" && typeof child.pid === "number" && child.pid > 0) {
    try {
      process.kill(-child.pid, signal);
      return;
    } catch (error) {
      if (error?.code === "ESRCH") return;
    }
  }
  try {
    child.kill(signal);
  } catch (error) {
    if (error?.code !== "ESRCH") throw error;
  }
}

async function stopApp({ child, state }) {
  if (!state.exited) {
    signalProcessTree(child, "SIGTERM");
    if (!await waitFor(() => state.exited, 5000, { state })) {
      signalProcessTree(child, "SIGKILL");
      if (!await waitFor(() => state.exited, 5000, { state })) {
        throw new Error(`the smoke app (pid ${child.pid}) did not stop`);
      }
    }
  }
  if (process.platform !== "win32" && typeof child.pid === "number" && child.pid > 0) {
    try {
      process.kill(-child.pid, "SIGKILL");
    } catch {
      // ESRCH once the process group is empty.
    }
  }
}

async function waitFor(predicate, timeoutMs, running) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (predicate()) return true;
    if (running.state.exited) return false;
    await sleep(250);
  }
  return predicate();
}

function readSupervisorPid(daemonJson) {
  try {
    const parsed = JSON.parse(readFileSync(daemonJson, "utf8"));
    const pid = Number(parsed?.pid);
    if (Number.isInteger(pid) && pid > 1 && pid !== process.pid) {
      return pid;
    }
  } catch {
    // Missing or unreadable daemon.json means no recorded daemon PID.
  }
  return null;
}

function isPidAlive(pid) {
  if (!pid) return false;
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return error?.code === "EPERM";
  }
}

async function terminatePid(pid) {
  if (!isPidAlive(pid)) return;
  try {
    process.kill(pid, "SIGTERM");
  } catch (error) {
    if (error?.code === "ESRCH") return;
  }
  const termDeadline = Date.now() + 1_500;
  while (isPidAlive(pid) && Date.now() < termDeadline) {
    await sleep(50);
  }
  if (isPidAlive(pid)) {
    try {
      process.kill(pid, "SIGKILL");
    } catch {
      // Ignore ESRCH if the process exited between check and signal.
    }
    const killDeadline = Date.now() + 500;
    while (isPidAlive(pid) && Date.now() < killDeadline) {
      await sleep(50);
    }
  }
}

export async function stopSupervisorDaemon(cli, env, oahHome, cwd, { stopTimeoutMs = 5_000 } = {}) {
  if (!oahHome || !existsSync(oahHome)) return;
  const supervisorDir = join(oahHome, "supervisor");
  const daemonJson = join(supervisorDir, "daemon.json");
  const lockFile = join(supervisorDir, "daemon.lock");
  let daemonPid = readSupervisorPid(daemonJson);
  let stoppedCleanly = false;
  if (cli && existsSync(cli)) {
    try {
      const result = spawnSync(cli, ["supervisor", "stop", "--force"], {
        ...(cwd ? { cwd } : {}),
        env: { ...env, OAH_HOME: oahHome },
        stdio: ["ignore", "pipe", "pipe"],
        encoding: "utf8",
        timeout: stopTimeoutMs,
        shell: false,
      });
      stoppedCleanly = result.status === 0 && !result.error && !result.signal;
    } catch {
      // Best-effort cleanup: fall back to daemon.json PID termination below.
    }
  }
  if (stoppedCleanly) {
    const deadline = Date.now() + 3_000;
    while ((existsSync(lockFile) || existsSync(daemonJson) || isPidAlive(daemonPid)) && Date.now() < deadline) {
      daemonPid = readSupervisorPid(daemonJson) ?? daemonPid;
      await sleep(50);
    }
  }
  daemonPid = readSupervisorPid(daemonJson) ?? daemonPid;
  if (daemonPid && isPidAlive(daemonPid)) {
    await terminatePid(daemonPid);
  }
  if (existsSync(lockFile)) {
    const deadline = Date.now() + 1_000;
    while (existsSync(lockFile) && Date.now() < deadline) {
      await sleep(50);
    }
  }
}

export async function smoke({ app, timeout }) {
  const oahHome = mkdtempSync(join(tmpdir(), "oah-smoke-home-"));
  const cli = join(oahHome, "bin", process.platform === "win32" ? "oah.exe" : "oah");
  const expected = `oah ${workspaceVersion()}`;
  const summary = { app, oah_home_was_empty: true, cli_path: cli, first: {}, second: {}, ok: false };
  try {
    const first = startApp(app, oahHome);
    try {
      const appeared = await waitFor(() => existsSync(cli), timeout * 1000, first);
      summary.first.cli_appeared = appeared;
      if (!appeared) throw new Error(`the app did not create ${cli} (app exited: ${first.state.exited}, code ${first.state.code})`);
      await sleep(1000);
      const run = spawnSync(cli, ["--version"], { encoding: "utf8", timeout: 10_000, shell: false });
      summary.first.version = (run.stdout ?? "").trim();
      if (run.status !== 0 || summary.first.version !== expected) {
        throw new Error(`the copied CLI printed "${summary.first.version}" (exit ${run.status}); expected "${expected}"`);
      }
      summary.first.app_running = !first.state.exited;
      if (first.state.exited) throw new Error(`the app exited after the copy (code ${first.state.code})`);
    } finally {
      await stopApp(first);
    }
    const before = { sha256: sha256(cli), mtime_ms: statSync(cli).mtimeMs };
    const second = startApp(app, oahHome);
    try {
      await sleep(SECOND_START_SETTLE_MS);
      summary.second.app_running = !second.state.exited;
      if (second.state.exited) throw new Error(`the second start exited (code ${second.state.code})`);
    } finally {
      await stopApp(second);
    }
    const after = { sha256: sha256(cli), mtime_ms: statSync(cli).mtimeMs };
    summary.second.unchanged = before.sha256 === after.sha256 && before.mtime_ms === after.mtime_ms;
    if (!summary.second.unchanged) throw new Error("the second start changed the copied CLI");
    summary.ok = true;
    return summary;
  } catch (error) {
    summary.error = error.message;
    return summary;
  } finally {
    await stopSupervisorDaemon(cli, process.env, oahHome);
    rmSync(oahHome, { recursive: true, force: true, maxRetries: 5, retryDelay: 250 });
  }
}

function fileSnapshot(file) {
  const stat = lstatSync(file, { throwIfNoEntry: false });
  if (!stat) return null;
  if (!stat.isFile() || realpathSync(file) !== file) {
    throw new Error(`expected a regular file at its own path: ${file}`);
  }
  return { sha256: sha256(file), mtime_ms: stat.mtimeMs };
}

function releaseApp(input) {
  const layout = nativeAppLayout(input, process.platform);
  return {
    ...layout,
    app_sha256: sha256(layout.app),
    legacy_runner_present: Boolean(lstatSync(layout.legacy_runner, { throwIfNoEntry: false })),
  };
}

function checkedOutput(program, args, options, label) {
  const result = spawnSync(program, args, { encoding: "utf8", timeout: 10_000, shell: false, ...options });
  if (result.status !== 0 || result.error) {
    const error = result.error?.message || result.stderr?.trim() || result.signal || `exit ${result.status}`;
    throw new Error(`${label} failed: ${error}`);
  }
  return result;
}

// An isolated home does not change Desktop's single-instance key. Refuse before an app can forward to it.
function assertDesktopIdle() {
  const windows = process.platform === "win32";
  const result = windows
    ? checkedOutput(join(process.env.SystemRoot || "C:\\Windows", "System32", "tasklist.exe"),
        ["/FI", "IMAGENAME eq oah-desktop.exe", "/FO", "CSV", "/NH"], {}, "Desktop process check")
    : checkedOutput("/bin/ps", ["-e", "-o", "comm="], {}, "Desktop process check");
  const running = result.stdout.split(/\r?\n/).some((line) => windows
    ? /^"oah-desktop\.exe",/i.test(line)
    : basename(line.trim()) === "oah-desktop");
  if (running) throw new Error("OAH Desktop is already running. Use an idle test machine for native release smoke.");
}

export function releaseEnvironment(root, platform = process.platform) {
  const home = join(root, "user");
  const temp = join(root, "tmp");
  const cwd = join(root, "repo");
  const oahHome = join(root, "oah");
  const state = join(root, "lease-state");
  for (const dir of [home, temp, cwd, oahHome]) mkdirSync(dir);
  const linuxDisplay = platform === "linux"
    ? /^(DISPLAY|XAUTHORITY|WAYLAND_DISPLAY|XDG_RUNTIME_DIR|DBUS_SESSION_BUS_ADDRESS|WEBKIT_DISABLE_DMABUF_RENDERER|OAH_NO_SUPERVISOR)$/
    : null;
  const env = {
    // Forward only system and command-discovery settings (plus display session variables on Linux).
    // Keep developer overrides and user tool settings out.
    ...Object.fromEntries(Object.entries(process.env).filter(([name]) =>
      /^(PATH|SYSTEMROOT|WINDIR|SYSTEMDRIVE|COMSPEC|PATHEXT|PROGRAMFILES(\(X86\))?|PROGRAMW6432)$/i.test(name)
      || Boolean(linuxDisplay?.test(name)))),
    HOME: home, USERPROFILE: home, APPDATA: join(home, "AppData", "Roaming"),
    LOCALAPPDATA: join(home, "AppData", "Local"), WEBVIEW2_USER_DATA_FOLDER: join(home, "WebView2"),
    XDG_CONFIG_HOME: join(home, "config"), XDG_DATA_HOME: join(home, "data"),
    XDG_CACHE_HOME: join(home, "cache"), XDG_STATE_HOME: join(home, "state"),
    TMPDIR: temp, TMP: temp, TEMP: temp, GIT_CONFIG_NOSYSTEM: "1",
    OAH_HOME: oahHome, OAH_STATE_DIR: state,
  };
  if (platform === "win32") {
    // Windows known-folder lookup requires these directories to exist in the synthetic profile.
    mkdirSync(env.LOCALAPPDATA, { recursive: true });
    mkdirSync(env.APPDATA, { recursive: true });
  }
  return { cwd, env };
}

export function appLaunchOptions(app, isolation, platform = process.platform) {
  if (platform === "linux") {
    const binDir = dirname(resolve(app));
    const usrDir = dirname(binDir);
    const appDir = dirname(usrDir);
    if (basename(binDir) === "bin" && basename(usrDir) === "usr" && existsSync(join(appDir, "AppRun"))) {
      return { ...isolation, cwd: usrDir, env: { ...isolation.env, APPDIR: appDir } };
    }
  }
  return isolation;
}

async function withReleaseApp(app, isolation, label, check) {
  const running = startApp(app, isolation.env.OAH_HOME, { ...appLaunchOptions(app, isolation), stdio: ["ignore", 2, 2] });
  try {
    await check(running);
    if (running.state.exited) throw new Error(`${label} Desktop exited prematurely (code ${running.state.code})`);
  } finally {
    await stopApp(running);
  }
}

async function observeReleaseCopy(label, release, observation, { cli, isolation, timeout }, previous) {
  await withReleaseApp(release.app, isolation, label, async (running) => {
    const expectedDigest = release.bundled_cli_sha256;
    const appeared = await waitFor(() => fileSnapshot(cli)?.sha256 === expectedDigest, timeout * 1000, running);
    if (!appeared) {
      const observed = fileSnapshot(cli)?.sha256;
      const detail = previous && observed === previous.cli_sha256
        ? `previous CLI (${previous.version}) remained in place`
        : observed ? `copied CLI has unexpected SHA-256 ${observed}` : "the CLI copy is missing";
      throw new Error(`${label} Desktop did not install its bundled CLI: ${detail} (app exited: ${running.state.exited}, code ${running.state.code})`);
    }
    observation.cli_sha256 = expectedDigest;
    const version = checkedOutput(cli, ["--version"], isolation, `${label} copied CLI --version`).stdout.trim();
    observation.version = version;
    if (version !== `oah ${release.expected_version}`) {
      throw new Error(`${label} copied CLI printed "${version}"; expected "oah ${release.expected_version}"`);
    }
    await sleep(1000);
    observation.app_running = !running.state.exited;
  });
}

function nativeStatus(cli, isolation) {
  const status = checkedOutput(cli, ["status", "--json"], isolation, "candidate copied CLI status --json");
  let value;
  try {
    value = JSON.parse(status.stdout);
  } catch {
    throw new Error("candidate copied CLI status --json did not return JSON");
  }
  if (!Array.isArray(value?.leases) || value.leases.length !== 0 || status.stderr !== "") {
    throw new Error("expected an empty lease list and no diagnostics from the candidate copied CLI");
  }
  if (lstatSync(isolation.env.OAH_STATE_DIR, { throwIfNoEntry: false })) {
    throw new Error("candidate copied CLI status --json created the missing lease state directory");
  }
  return { leases: value.leases, state_created: false };
}

export async function nativeReleaseSmoke(
  { app, timeout, expectedVersion, previousApp, previousVersion },
  { checkDesktopIdle = assertDesktopIdle, restartSettleMs = SECOND_START_SETTLE_MS } = {},
) {
  const summary = { mode: "native-release", app, first: {}, second: {}, ok: false };
  const platform = `${process.platform}/${process.arch}`;
  let root;
  let cli;
  let isolation;
  try {
    if (!["darwin/arm64", "win32/x64", "linux/x64"].includes(platform)) {
      throw new Error(`native release smoke requires macOS arm64, Windows x64 or Linux x64, found ${platform}`);
    }
    summary.platform = platform;
    summary.candidate = releaseApp(app);
    if (summary.candidate.legacy_runner_present) {
      throw new Error(`candidate contains the legacy packaged runner: ${summary.candidate.legacy_runner}`);
    }
    assertNativeAppPackage(summary.candidate, process.platform);
    const previous = previousApp ? releaseApp(previousApp) : null;
    if (previous) {
      summary.previous = previous;
      if (previous.app === summary.candidate.app) throw new Error("previous and candidate must be separate app executables");
    }
    for (const release of [summary.candidate, ...(previous ? [previous] : [])]) {
      const bundled = fileSnapshot(release.bundled_cli);
      if (!bundled) throw new Error(`missing bundled CLI beside Desktop: ${release.bundled_cli}`);
      release.bundled_cli_sha256 = bundled.sha256;
    }
    if (previous?.bundled_cli_sha256 === summary.candidate.bundled_cli_sha256) {
      throw new Error("previous and candidate bundled CLIs have identical bytes; replacement cannot be observed");
    }
    summary.candidate.expected_version = expectedVersion ?? workspaceVersion();
    checkDesktopIdle();
    root = mkdtempSync(join(realpathSync(tmpdir()), "oah-native-smoke-"));
    isolation = releaseEnvironment(root);
    cli = join(isolation.env.OAH_HOME, "bin", basename(summary.candidate.bundled_cli));
    summary.oah_home_was_empty = true;
    summary.cli_path = cli;
    summary.python_override = "unset";
    checkedOutput("git", ["init", "-q", "--template="], isolation, "disposable git init");
    const probe = { cli, isolation, timeout };
    if (previous) {
      previous.expected_version = previousVersion;
      await observeReleaseCopy("previous", previous, previous, probe);
    }
    await observeReleaseCopy("candidate", summary.candidate, summary.first, probe, previous);
    if (lstatSync(isolation.env.OAH_STATE_DIR, { throwIfNoEntry: false })) {
      throw new Error("lease state already exists before the read-only status probe");
    }
    summary.first.status = nativeStatus(cli, isolation);
    const before = fileSnapshot(cli);
    if (before?.sha256 !== summary.candidate.bundled_cli_sha256) {
      throw new Error("candidate CLI changed before the restart");
    }
    await withReleaseApp(summary.candidate.app, isolation, "restarted candidate", async (running) => {
      await sleep(restartSettleMs);
      summary.second.app_running = !running.state.exited;
    });
    const after = fileSnapshot(cli);
    summary.second.unchanged = after?.sha256 === before.sha256 && after.mtime_ms === before.mtime_ms;
    if (!summary.second.unchanged) throw new Error("the candidate restart changed the copied CLI");
    summary.ok = true;
  } catch (error) {
    summary.error = error.message;
  } finally {
    if (cli && isolation) {
      await stopSupervisorDaemon(cli, isolation.env, isolation.env.OAH_HOME, isolation.cwd);
    }
    if (root) rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 250 });
  }
  return summary;
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const options = parseArgs(process.argv.slice(2));
  const summary = await (options.nativeRelease ? nativeReleaseSmoke(options) : smoke(options));
  console.log(JSON.stringify(summary));
  process.exit(summary.ok ? 0 : 1);
}
