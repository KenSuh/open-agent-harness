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

test("native package validation checks the complete macOS app, Windows install and Linux package layouts", (t) => {
  const root = mkdtempSync(join(realpathSync(tmpdir()), "oah-package-test-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const bundle = join(root, "mounted or extracted", "OAH.app");
  const mac = join(bundle, "Contents", "MacOS");
  const framework = join(bundle, "Contents", "Frameworks", "Python.framework");
  const win = join(root, "Windows install");
  const linuxExtracted = join(root, "squashfs-root", "usr");
  const linuxFlat = join(root, "Linux install");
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
    ["linux", join(linuxExtracted, "bin", "oah-desktop"), join(linuxExtracted, "bin", "oah-desktop"), join(linuxExtracted, "bin", "oah"), [
      [join(linuxExtracted, "bin", "oah-project-tools"), /legacy packaged runner/],
      [join(linuxExtracted, "lib", "libpython3.12.so.1.0"), /bundled Python/],
      [join(linuxExtracted, "lib", "python3"), /bundled Python/],
      [join(linuxExtracted, "share", "oah", "base_library.zip"), /bundled Python/],
    ]],
    ["linux", join(linuxFlat, "oah-desktop"), join(linuxFlat, "oah-desktop"), join(linuxFlat, "oah"), [
      [join(linuxFlat, "oah-project-tools-linux"), /legacy packaged runner/],
      [join(linuxFlat, "libpython3.12.so"), /bundled Python/],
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

function publicNsisHook() {
  const tauri = new URL("../src-tauri/", import.meta.url);
  const config = JSON.parse(readFileSync(new URL("tauri.conf.json", tauri), "utf8"));
  const hook = config.bundle.windows?.nsis?.installerHooks;
  assert.ok(hook?.endsWith(".nsh"), "the NSIS hook file must be configured");
  return readFileSync(new URL(hook, tauri), "utf8").replaceAll("\r\n", "\n");
}

function nsisMacro(source, name) {
  const match = source.match(new RegExp(`^!macro ${name}(?: [^\\r\\n]*)?\\r?\\n([\\s\\S]*?)^!macroend\\b`, "m"));
  assert.ok(match, `missing NSIS macro ${name}`);
  return match[1];
}

test("NSIS uses Tauri's original app shutdown check before probing or removing the runner", () => {
  const source = publicNsisHook();
  const preinstall = nsisMacro(source, "NSIS_HOOK_PREINSTALL");
  const postinstall = nsisMacro(source, "NSIS_HOOK_POSTINSTALL");
  const firstInstruction = preinstall.split("\n").map((line) => line.trim()).find((line) => line && !line.startsWith(";"));
  assert.equal(firstInstruction, '!insertmacro CheckIfAppIsRunning "$INSTDIR\\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"');
  assert.doesNotMatch(preinstall, /\bDeleteFileW\b/);
  assert.match(source, /^!define OAH_RETIRED_RUNNER "oah-project-tools\.exe"$/m);
  assert.match(postinstall, /DeleteFileW\(w "\$INSTDIR\\\$\{OAH_RETIRED_RUNNER\}"\)/);
  assert.equal(source.match(/\bDeleteFileW\b/g)?.length, 1);
});

test("NSIS preflights both payloads and the runner and refuses file extraction failures", () => {
  const source = publicNsisHook();
  const probe = nsisMacro(source, "OAH_CHECK_FILE_ACCESS");
  const preinstall = nsisMacro(source, "NSIS_HOOK_PREINSTALL");
  const postinstall = nsisMacro(source, "NSIS_HOOK_POSTINSTALL");
  assert.match(probe, /CreateFileW\(w "\$INSTDIR\\\$\{name\}", i \$\{access\}, i \$\{share\}, p 0, i 3, i \$\{flags\}, p 0\) p\.r0 \?e'\s+Pop \$1/);
  assert.match(probe, /\$\{If\} \$0 P= -1[^\n]*\n\s*\$\{If\} \$1 != 2[^\n]*\n\s*Abort /);
  assert.match(probe, /\$\{Else\}\s+System::Call 'kernel32::CloseHandle\(p r0\)'/);
  assert.deepEqual(
    [...preinstall.matchAll(/!insertmacro OAH_CHECK_FILE_ACCESS (.+)/g)].map((match) => match[1]),
    [
      '"${MAINBINARYNAME}.exe" 0x40000000 1 0',
      '"oah.exe" 0x40000000 1 0',
      '"${OAH_RETIRED_RUNNER}" 0x00010000 7 0x00200000',
    ],
  );
  assert.match(preinstall, /GetFileAttributesW\(w "\$INSTDIR\\\$\{OAH_RETIRED_RUNNER\}"\).*\n[\s\S]*?IntOp \$0 \$0 & 1[^\n]*\n\s*\$\{If\} \$0 != 0\s+Abort /);
  assert.match(preinstall, /^\s*AllowSkipFiles off\s*$/m);
  assert.match(postinstall, /^\s*AllowSkipFiles on\s*$/m);
});
