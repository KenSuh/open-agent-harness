import { execFileSync, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { basename, dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const desktop = fileURLToPath(new URL("../", import.meta.url));
const [directory, head, signedDmg, signedSetup, destination] = process.argv.slice(2);
const signingKey = process.env.TAURI_SIGNING_PRIVATE_KEY_PATH;
const appleIdentity = process.env.APPLE_SIGNING_IDENTITY;
const windowsThumbprint = process.env.OAH_WINDOWS_CERTIFICATE_THUMBPRINT?.toUpperCase();
if (process.platform !== "darwin" || !directory || !/^[a-f0-9]{40}$/.test(head ?? "") ||
    !signedDmg || !signedSetup || !destination || !signingKey) {
  throw new Error("On macOS, set TAURI_SIGNING_PRIVATE_KEY_PATH and pass the CI installer directory, full source SHA, notarized DMG, Authenticode-signed EXE and new release directory.");
}
if (!appleIdentity?.startsWith("Developer ID Application: ")) {
  throw new Error("Set APPLE_SIGNING_IDENTITY to the full Developer ID Application certificate name.");
}
if (!/^[0-9A-F]{40}$/.test(windowsThumbprint ?? "")) {
  throw new Error("Set OAH_WINDOWS_CERTIFICATE_THUMBPRINT to the publisher's certificate thumbprint.");
}

const ciAssets = resolve(directory);
const release = resolve(destination);
if (existsSync(release)) throw new Error("The release directory must not exist: " + release);
const checkout = execFileSync("git", ["rev-parse", "HEAD"], { cwd: desktop, encoding: "utf8" }).trim();
if (checkout !== head) throw new Error("The publisher checkout does not match the requested source commit.");
const version = JSON.parse(readFileSync(join(desktop, "package.json"), "utf8")).version;
const config = JSON.parse(readFileSync(join(desktop, "src-tauri", "tauri.conf.json"), "utf8"));
if (!/^\d+\.\d+\.\d+$/.test(version) ||
    readFileSync(signingKey + ".pub", "utf8").trim() !== config.plugins.updater.pubkey) {
  throw new Error("The release version or signing key does not match the app configuration.");
}

const apps = {
  dmg: "OAH_" + version + "_aarch64.dmg",
  setup: "OAH_" + version + "_x64-setup.exe",
  update: "OAH_" + version + "_aarch64.app.tar.gz",
};
if (basename(signedDmg) !== apps.dmg) throw new Error("Expected a notarized " + apps.dmg + ".");
if (basename(signedSetup) !== apps.setup) throw new Error("Expected an Authenticode-signed " + apps.setup + ".");
const source = readFileSync(join(ciAssets, "SOURCE.txt"), "utf8").split(/\r?\n/);
if (!source.includes("commit: " + head)) {
  throw new Error("The installers were not built from the requested commit.");
}
const ciSums = readFileSync(join(ciAssets, "SHA256SUMS"), "utf8").split(/\r?\n/);
const digest = (path) => createHash("sha256").update(readFileSync(path)).digest("hex");
const checksum = (assets, file) => digest(join(assets, file)) + "  " + file;
for (const file of [apps.dmg, apps.setup]) {
  if (!ciSums.includes(checksum(ciAssets, file))) throw new Error("The rehearsal installer checksum differs from CI for " + file);
}
const windowsReceipt = JSON.parse(readFileSync(join(dirname(resolve(signedSetup)), "windows-signing.json"), "utf8").replace(/^\uFEFF/, ""));
const expectedWindowsFiles = [apps.setup, "oah-desktop.exe", "oah.exe", "oah-project-tools.exe"];
if (windowsReceipt?.commit !== head || windowsReceipt.installer !== apps.setup ||
    windowsReceipt.certificate_thumbprint !== windowsThumbprint ||
    !Array.isArray(windowsReceipt.verified) || expectedWindowsFiles.some((file) => !windowsReceipt.verified.includes(file))) {
  throw new Error("The Windows signature verification record does not match this release.");
}
const run = (command, args, options = {}) => execFileSync(command, args, { stdio: "inherit", ...options });
function hasWindowsSignature(bytes) {
  if (bytes.length < 64 || bytes.readUInt16LE(0) !== 0x5a4d) return false;
  const pe = bytes.readUInt32LE(0x3c);
  const optional = pe + 24;
  if (optional + 2 > bytes.length || bytes.readUInt32LE(pe) !== 0x4550) return false;
  const magic = bytes.readUInt16LE(optional);
  const directories = magic === 0x10b ? 96 : magic === 0x20b ? 112 : 0;
  if (!directories) return false;
  const certificateEntry = optional + directories + 4 * 8;
  const optionalSize = bytes.readUInt16LE(pe + 20);
  if (certificateEntry + 8 > Math.min(optional + optionalSize, bytes.length) ||
      bytes.readUInt32LE(optional + directories - 4) <= 4) return false;
  const offset = bytes.readUInt32LE(certificateEntry);
  const size = bytes.readUInt32LE(certificateEntry + 4);
  return offset > 0 && size > 8 && offset + size <= bytes.length &&
    bytes.readUInt16LE(offset + 6) === 2 &&
    bytes.readUInt32LE(offset) > 8 && bytes.readUInt32LE(offset) <= size;
}

const verifyIdentity = (file) => {
  // codesign writes its signature details to stderr even on success.
  const details = spawnSync("/usr/bin/codesign", ["--display", "--verbose=4", file], { encoding: "utf8" });
  if (details.status !== 0 || !details.stderr.split("\n").includes("Authority=" + appleIdentity)) {
    throw new Error("Unexpected Developer ID Application certificate for " + basename(file));
  }
};

const temp = mkdtempSync(join(dirname(release), ".oah-release-"));
const assets = join(temp, "assets");
let mounted = false;
try {
  mkdirSync(assets);
  copyFileSync(signedSetup, join(assets, apps.setup));
  if (windowsReceipt.sha256 !== digest(join(assets, apps.setup))) {
    throw new Error("The signed Windows installer checksum differs from its verification record.");
  }
  if (!hasWindowsSignature(readFileSync(join(assets, apps.setup)))) {
    throw new Error("The Windows installer has no embedded Authenticode signature.");
  }

  const dmg = join(assets, apps.dmg);
  copyFileSync(signedDmg, dmg);
  run("/usr/bin/codesign", ["--verify", "--strict", dmg]);
  run("/usr/bin/xcrun", ["stapler", "validate", dmg]);
  verifyIdentity(dmg);
  const mount = join(temp, "disk");
  mkdirSync(mount);
  run("/usr/bin/hdiutil", ["attach", "-readonly", "-nobrowse", "-mountpoint", mount, dmg]);
  mounted = true;
  try {
    const app = join(mount, "OAH.app");
    run("/usr/bin/codesign", ["--verify", "--deep", "--strict", app]);
    verifyIdentity(app);
    run("/usr/bin/syspolicy_check", ["distribution", app]);
    const plist = join(app, "Contents", "Info.plist");
    const appMetadata = execFileSync("/usr/libexec/PlistBuddy", [
      "-c", "Print :CFBundleIdentifier", "-c", "Print :CFBundleShortVersionString", plist,
    ], { encoding: "utf8" }).trim();
    if (appMetadata !== config.identifier + "\n" + version) {
      throw new Error("The DMG contains a different app identifier or version.");
    }
    run("/usr/bin/tar", ["-czf", join(assets, apps.update), "-C", mount, "OAH.app"], {
      env: { ...process.env, COPYFILE_DISABLE: "1" },
    });
  } finally {
    run("/usr/bin/hdiutil", ["detach", mount]);
    mounted = false;
  }

  const extracted = join(temp, "updater");
  mkdirSync(extracted);
  run("/usr/bin/tar", ["-xzf", join(assets, apps.update), "-C", extracted]);
  run("/usr/bin/syspolicy_check", ["distribution", join(extracted, "OAH.app")]);

  const cli = join(desktop, "node_modules", ".bin", "tauri");
  const releaseUrl = "https://github.com/KenSuh/open-agent-harness/releases/download/v" + version + "/";
  const platforms = {};
  for (const [platform, file] of [["darwin-aarch64", apps.update], ["windows-x86_64", apps.setup]]) {
    const asset = join(assets, file);
    run(cli, ["signer", "sign", "--app-version", version, asset], { stdio: ["ignore", "ignore", "inherit"] });
    platforms[platform] = { url: releaseUrl + file, signature: readFileSync(asset + ".sig", "utf8").trim() };
  }
  writeFileSync(join(assets, "latest.json"), JSON.stringify({ version, platforms }, null, 2) + "\n");
  writeFileSync(join(assets, "SHA256SUMS"), [...Object.values(apps), "latest.json"]
    .map((file) => checksum(assets, file)).join("\n") + "\n");
  writeFileSync(join(assets, "SOURCE.txt"), [
    ...source.filter((line) => line && !line.startsWith("signing: ")),
    "signing: macOS Developer ID and Apple notarization; Windows timestamped Authenticode",
  ].join("\n") + "\n");
  renameSync(assets, release);
} finally {
  if (!mounted) rmSync(temp, { recursive: true, force: true });
}
console.log("Prepared signed OAH v" + version + " updates for macOS arm64 and Windows x64.");
