import { lstatSync, readdirSync, realpathSync } from "node:fs";
import { basename, dirname, join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const LEGACY_RUNNER = "oah-project-tools";
const LEGACY_RUNNER_NAME = /^oah-project-tools(?:$|[.-])/i;
const PYTHON_PAYLOAD = /^(?:pythonw?(?:[0-9][0-9.]*)?(?:_d)?(?:\.exe|\.dll|\.dylib|\.so|\.zip|\.framework)?|libpython[\d.]*[a-z]*\.(?:dylib|so(?:\.\d+)*)|base_library\.zip|site-packages|_internal|_mei.*|pyinstaller)$/i;

export function assertNoLegacyPayload(directory) {
  if (!lstatSync(directory, { throwIfNoEntry: false })) return;
  for (const entry of readdirSync(directory, { withFileTypes: true })) {
    const file = join(directory, entry.name);
    if (LEGACY_RUNNER_NAME.test(entry.name)) {
      throw new Error(`package contains the legacy packaged runner: ${file}`);
    }
    if (PYTHON_PAYLOAD.test(entry.name) || /\.(?:py[co]?|pyd)$/i.test(entry.name)) {
      throw new Error(`package contains bundled Python: ${file}`);
    }
    if (entry.isDirectory()) assertNoLegacyPayload(file);
  }
}

function isMacExecutable(file) {
  const macos = dirname(file);
  const contents = dirname(macos);
  return basename(file) === "oah-desktop" && basename(macos) === "MacOS"
    && basename(contents) === "Contents" && basename(dirname(contents)).endsWith(".app");
}

export function nativeAppLayout(input, platform) {
  let app = resolve(input);
  if (platform === "darwin" && basename(app).endsWith(".app")) {
    app = join(app, "Contents", "MacOS", "oah-desktop");
  }
  const windows = platform === "win32";
  const valid = windows ? (file) => basename(file) === "oah-desktop.exe" : isMacExecutable;
  const expected = windows ? "oah-desktop.exe" : "<app>.app/Contents/MacOS/oah-desktop";
  if (!valid(app) || !lstatSync(app, { throwIfNoEntry: false })?.isFile()) {
    throw new Error(`expected a regular Desktop executable at ${expected}: ${app}`);
  }
  app = realpathSync(app);
  if (!valid(app)) throw new Error(`Desktop executable resolves outside the ${expected} layout: ${app}`);
  const suffix = windows ? ".exe" : "";
  return {
    app,
    bundled_cli: join(dirname(app), `oah${suffix}`),
    legacy_runner: join(dirname(app), `${LEGACY_RUNNER}${suffix}`),
  };
}

export function assertNativeAppPackage({ app, bundled_cli: cli }, platform) {
  const directory = dirname(app);
  assertNoLegacyPayload(platform === "darwin" ? dirname(dirname(directory)) : directory);
  if (!lstatSync(cli, { throwIfNoEntry: false })?.isFile()) {
    throw new Error(`missing regular bundled CLI beside Desktop: ${cli}`);
  }
}

export function hasNativeWindowsReleaseLayout(receipt, installer) {
  const expected = [installer, "oah-desktop.exe", "oah.exe"];
  const files = receipt?.verified;
  return receipt?.native_only === true && Array.isArray(files)
    && files.length === expected.length && expected.every((file) => files.includes(file));
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const [app, ...extra] = process.argv.slice(2);
  if (!app || extra.length || !["win32", "darwin"].includes(process.platform)) {
    throw new Error("usage on macOS or Windows: node native-package.mjs APP");
  }
  assertNativeAppPackage(nativeAppLayout(app, process.platform), process.platform);
}
