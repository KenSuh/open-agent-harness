import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { test } from "node:test";

import { assertNativeAppPackage, hasNativeWindowsReleaseLayout, nativeAppLayout } from "./native-package.mjs";

function write(file) {
  mkdirSync(dirname(file), { recursive: true });
  writeFileSync(file, "fixture");
}

test("native package validation checks the complete macOS app and Windows install layouts", (t) => {
  const root = mkdtempSync(join(realpathSync(tmpdir()), "oah-package-test-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const bundle = join(root, "mounted or extracted", "OAH.app");
  const mac = join(bundle, "Contents", "MacOS");
  const framework = join(bundle, "Contents", "Frameworks", "Python.framework");
  const win = join(root, "Windows install");
  const inputs = [
    ["darwin", bundle, join(mac, "oah-desktop"), join(mac, "oah"), [
      [join(mac, "oah-project-tools"), /legacy packaged runner/],
      [join(bundle, "Contents", "Resources", "oah-project-tools-macos"), /legacy packaged runner/],
      [join(framework, "Versions", "3.11", "Python"), /bundled Python/, framework],
      [join(bundle, "Contents", "Frameworks", "libpython3.11.dylib"), /bundled Python/],
    ]],
    ["win32", join(win, "oah-desktop.exe"), join(win, "oah-desktop.exe"), join(win, "oah.exe"), [
      [join(win, "OAH-PROJECT-TOOLS.EXE"), /legacy packaged runner/],
      [join(win, "resources", "python311.DLL"), /bundled Python/],
      [join(win, "resources", "pythonw.exe"), /bundled Python/],
      [join(win, "resources", "base_library.zip"), /bundled Python/],
    ]],
  ];
  for (const [platform, input, app, cli, unexpected] of inputs) {
    assert.throws(() => nativeAppLayout(input, platform), /expected a regular Desktop executable/);
    write(app);
    const layout = nativeAppLayout(input, platform);
    assert.throws(() => assertNativeAppPackage(layout, platform), /missing regular bundled CLI/);
    write(cli);
    assert.doesNotThrow(() => assertNativeAppPackage(layout, platform));
    for (const [file, error, cleanup = file] of unexpected) {
      write(file);
      assert.throws(() => assertNativeAppPackage(layout, platform), error);
      rmSync(cleanup, { recursive: true });
    }
    assert.doesNotThrow(() => assertNativeAppPackage(layout, platform));
  }
});

test("the Windows update receipt requires exactly the installer and two native executables", () => {
  const installer = "OAH_1.2.3_x64-setup.exe";
  const files = [installer, "oah-desktop.exe", "oah.exe"];
  const check = (verified) => hasNativeWindowsReleaseLayout({ native_only: true, verified }, installer);
  assert.equal(check(files), true);
  assert.equal(hasNativeWindowsReleaseLayout({ verified: files }, installer), false);
  for (const extra of ["oah-project-tools.exe", "python311.dll"]) {
    assert.equal(check([...files, extra]), false);
  }
  assert.equal(check(files.slice(0, -1)), false);
  assert.equal(check([installer, "oah.exe", "oah.exe"]), false);
});

test("the public NSIS installer includes preinstall cleanup for the retired sidecar", () => {
  const tauri = new URL("../src-tauri/", import.meta.url);
  const config = JSON.parse(readFileSync(new URL("tauri.conf.json", tauri), "utf8"));
  const hook = config.bundle.windows?.nsis?.installerHooks;
  assert.ok(hook?.endsWith(".nsh"), "the NSIS hook file must be configured");
  const source = readFileSync(new URL(hook, tauri), "utf8");
  const preinstall = source.match(/^!macro NSIS_HOOK_PREINSTALL\r?\n([\s\S]*?)^!macroend\b/m);
  assert.ok(preinstall, "the installer must run cleanup before replacing the app");
  assert.match(preinstall[1], /"\$INSTDIR\\oah-project-tools\.exe"/);
});
