import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { DESKTOP_DIR, StageError, hostTriple, parseArgs, sidecarName, stage, workspaceVersion } from "./stage-cli.mjs";

const stageCommand = fileURLToPath(new URL("./stage-cli.mjs", import.meta.url));
const cli = process.env.OAH_STAGE_TEST_CLI;
const realCli = { skip: !cli && "OAH_STAGE_TEST_CLI is not set to a built oah binary" };

function tempDir(t) {
  const dir = mkdtempSync(join(tmpdir(), "oah-stage-test-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}

test("sidecar names follow Tauri's target naming rule", () => {
  assert.equal(sidecarName("aarch64-apple-darwin"), "oah-aarch64-apple-darwin");
  assert.equal(sidecarName("x86_64-unknown-linux-gnu"), "oah-x86_64-unknown-linux-gnu");
  assert.equal(sidecarName("x86_64-pc-windows-msvc"), "oah-x86_64-pc-windows-msvc.exe");
});

test("Tauri packages only the native CLI sidecar", () => {
  const tauri = join(DESKTOP_DIR, "src-tauri");
  const config = JSON.parse(readFileSync(join(tauri, "tauri.conf.json"), "utf8"));
  assert.deepEqual(config.bundle.externalBin, ["binaries/oah"]);
  assert.equal(config.bundle.resources, undefined);
  assert.equal(config.bundle.category, "DeveloperTool");
  assert.equal(config.bundle.linux?.deb?.section, "devel");
  assert.equal(config.bundle.linux?.appimage?.bundleMediaFramework, false);
  assert.equal(existsSync(join(tauri, "tauri.macos.conf.json")), false);
  assert.equal(existsSync(join(tauri, "tauri.windows.conf.json")), false);
  assert.equal(existsSync(join(tauri, "tauri.linux.conf.json")), false);
});

test("options are parsed strictly and the former builder options are rejected", () => {
  assert.deepEqual(parseArgs(["--cli", "a", "--target", "t", "--out", "o"]), { cli: "a", target: "t", out: "o" });
  for (const name of ["--python", "--project-tools", "--bogus"]) {
    assert.throws(() => parseArgs([name, "value"]), /unknown option/);
  }
  assert.throws(() => parseArgs(["--cli"]), StageError);
  assert.throws(() => parseArgs(["--cli", "--out", "o"]), StageError);
});

test("the workspace version is read from the root manifest", (t) => {
  assert.match(workspaceVersion(), /^\d+\.\d+\.\d+/);
  const manifest = join(tempDir(t), "Cargo.toml");
  writeFileSync(manifest, '[workspace]\nmembers = []\n\n[workspace.package]\nedition = "2024"\nversion = "1.2.3"\n');
  assert.equal(workspaceVersion(manifest), "1.2.3");
  writeFileSync(manifest, '[workspace]\nmembers = []\n[package]\nversion = "9.9.9"\n');
  assert.throws(() => workspaceVersion(manifest), StageError);
});

test("the native staging command only needs rustc and the built CLI", realCli, (t) => {
  const out = tempDir(t);
  const sysroot = execFileSync("rustc", ["--print", "sysroot"], { encoding: "utf8" }).trim();
  const env = Object.fromEntries(Object.entries(process.env).filter(([name]) => !/^path$/i.test(name)));
  env.PATH = join(sysroot, "bin");
  env.OAH_PROJECT_TOOLS_PYTHON = join(out, "missing-python");
  env.OAH_PROJECT_TOOLS_BIN = join(out, "missing-runner");
  delete env.TAURI_ENV_TARGET_TRIPLE;
  for (const python of ["python", "python3", "python3.11"]) {
    assert.equal(spawnSync(python, ["--version"], { env, cwd: out }).error?.code, "ENOENT");
  }
  const host = hostTriple();
  const dest = join(out, sidecarName(host));
  for (let attempt = 0; attempt < 2; attempt += 1) {
    const stdout = execFileSync(process.execPath, [stageCommand, "--cli", cli, "--out", out], { env, encoding: "utf8" });
    assert.ok(stdout.includes(`(checked: oah ${workspaceVersion()})`));
  }
  assert.deepEqual(readdirSync(out), [sidecarName(host)]);
  assert.deepEqual(readFileSync(dest), readFileSync(cli));
  if (process.platform !== "win32") assert.equal(statSync(dest).mode & 0o777, 0o755);
  assert.throws(
    () => stage({ source: cli, triple: host, host, out, expectedVersion: "999.0.0" }),
    /did not print "oah 999\.0\.0"/,
  );
  assert.deepEqual(readdirSync(out), [sidecarName(host)]);
  assert.deepEqual(readFileSync(dest), readFileSync(cli), "a refused candidate leaves the existing CLI in place");
});

test("a wrong version and a wrong executable name are refused", { skip: process.platform === "win32" }, (t) => {
  const root = tempDir(t);
  const source = join(root, "candidate");
  const out = join(root, "stage");
  const host = hostTriple();
  for (const report of ["oah 999.0.0", `wrong-app ${workspaceVersion()}`]) {
    writeFileSync(source, `#!/bin/sh\nprintf '%s\\n' '${report}'\n`);
    assert.throws(() => stage({ source, triple: host, host, out, expectedVersion: workspaceVersion() }),
      (error) => error instanceof StageError && error.message.includes(`printed "${report}"`));
    assert.deepEqual(readdirSync(out), []);
  }
});

test("the command refuses stale runners before staging any CLI", (t) => {
  const out = tempDir(t);
  for (const name of ["oah-project-tools-macos", "OAH-Project-Tools-x86_64-pc-windows-msvc.exe"]) {
    const stale = join(out, name);
    writeFileSync(stale, "old file");
    const result = spawnSync(process.execPath, [stageCommand, "--cli", join(out, "absent"), "--out", out], { encoding: "utf8" });
    assert.equal(result.status, 1);
    assert.match(result.stderr, /package contains the legacy packaged runner/);
    assert.deepEqual(readdirSync(out), [name]);
    rmSync(stale);
  }
});

test("a missing built CLI is refused and nothing is staged", (t) => {
  const out = tempDir(t);
  const host = hostTriple();
  assert.throws(
    () => stage({ source: join(out, "absent"), triple: host, host, out, expectedVersion: "0.0.0" }),
    /does not exist/,
  );
  assert.deepEqual(readdirSync(out), []);
});

test("a cross target is staged without running it", (t) => {
  const root = tempDir(t);
  const source = join(root, "foreign");
  const out = join(root, "stage");
  const host = hostTriple();
  const other = host === "x86_64-unknown-linux-gnu" ? "aarch64-apple-darwin" : "x86_64-unknown-linux-gnu";
  writeFileSync(source, "foreign architecture");
  const result = stage({ source, triple: other, host, out, expectedVersion: "999.0.0" });
  assert.equal(result.version, null);
  assert.deepEqual(readdirSync(out), [sidecarName(other)]);
});
