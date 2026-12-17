# Desktop release updates

The desktop app checks GitHub Releases on startup and periodically while open. It verifies the update
signature and the version bound to that signature before it runs an installer. The configured public key
belongs to the stable release channel. Keep its private key in the publisher's secure storage and retain
a protected backup. Keep it out of the source tree, CI, and release assets.

Run the pinned installer workflow and download the combined artifact, including `SHA256SUMS` and
`SOURCE.txt`. Verify that the workflow succeeded for the intended commit and that its run and attempt
match `SOURCE.txt`. For OS publisher signing, build the public files from clean checkouts of that commit.

## macOS manual preview

Build the Apple silicon DMG from the exact preview commit with the pinned installer workflow. For a
local build, use the locked tools below, leave Apple signing and notary credentials unset, and pass
`--config '{"bundle":{"macOS":{"signingIdentity":"-"}}}'` before Tauri's final `-- --locked` arguments.
Check the DMG checksum and verify the mounted application's ad hoc code signature. On a test Mac,
download the DMG and verify the checksum. Copy OAH into Applications and try to open it. If Gatekeeper
blocks the first launch, choose **Open Anyway** in **System Settings → Privacy & Security** and confirm.
Verify that the copied app starts and can build an Impact Map. [Apple's instructions](https://support.apple.com/en-us/102445)

Publish the DMG, its SHA256SUMS and the source commit as a GitHub prerelease for manual download.
Include the first-launch steps in the release notes and on the download page. Keep the preview's
artifacts out of the stable updater feed.

## macOS with Apple notarization

Build on an Apple Silicon Mac.

Install the **Developer ID Application** certificate and its private key in the publisher's keychain.
Set `APPLE_SIGNING_IDENTITY` to the full certificate name, starting with `Developer ID Application: `.
Set `APPLE_API_ISSUER`, `APPLE_API_KEY` and `APPLE_API_KEY_PATH` for the Apple notary service, with the
`.p8` file stored outside the source tree. Use the locked build tools from the installer workflow.

```sh
npm ci --prefix apps/desktop
npm ci --prefix apps/desktop/ui
npm --prefix apps/desktop run tauri -- build --ci --bundles dmg --target aarch64-apple-darwin -- --locked

dmg="$PWD/target/aarch64-apple-darwin/release/bundle/dmg/OAH_VERSION_aarch64.dmg"
xcrun notarytool submit "$dmg" --key "$APPLE_API_KEY_PATH" \
  --key-id "$APPLE_API_KEY" --issuer "$APPLE_API_ISSUER" --wait
xcrun stapler staple "$dmg"
```

Replace `VERSION` with the version in `apps/desktop/package.json`. Tauri signs and notarizes the app
before packaging it. After Apple accepts the DMG and its ticket is attached, download that DMG on a
clean Mac and open the app from Finder with the default Gatekeeper settings. Confirm that the app
can build an Impact Map.

## Windows Authenticode signing

Use a trusted Authenticode code-signing certificate with its matching private key available to SignTool
on the Windows x64 signing host. Keep the publisher identity consistent across versions. Install the
locked desktop build tools per the installer workflow, then configure Tauri's Windows bundle signing
options in PowerShell.

```powershell
$thumbprint = $env:OAH_WINDOWS_CERTIFICATE_THUMBPRINT
$timestamp = $env:OAH_WINDOWS_TIMESTAMP_URL
if ($thumbprint -notmatch '^[A-Fa-f0-9]{40}$' -or -not $timestamp) {
    throw 'Set the publisher certificate thumbprint and the certificate provider’s RFC 3161 timestamp URL.'
}
$signing = @{
    bundle = @{ windows = @{
        certificateThumbprint = $thumbprint
        digestAlgorithm = 'sha256'
        timestampUrl = $timestamp
        tsp = $true
    } }
} | ConvertTo-Json -Depth 5 -Compress
$config = Join-Path ([IO.Path]::GetTempPath()) "oah-windows-signing-$PID.json"
try {
    [IO.File]::WriteAllText($config, $signing)
    npm --prefix apps/desktop run tauri -- build --ci --bundles nsis --target x86_64-pc-windows-msvc --config $config -- --locked
    if ($LASTEXITCODE -ne 0) { throw 'The signed installer build failed.' }
} finally {
    Remove-Item -LiteralPath $config -ErrorAction SilentlyContinue
}
```

On a clean Windows 11 machine, download that exact EXE, open it via Explorer, and check the displayed
publisher and installed app. With Node.js 24 on PATH, run the following check on the EXE and its install directory.
It checks the installed app for a legacy runner or bundled Python and requires trusted, timestamped
signatures from the expected publisher on the installer, app and CLI. Carry `windows-signing.json`
with the EXE to the publisher Mac.

```powershell
.\apps\desktop\scripts\verify-windows-release.ps1 -Installer $setup -InstalledFolder $installed -CertificateThumbprint $env:OAH_WINDOWS_CERTIFICATE_THUMBPRINT -Source (git rev-parse HEAD)
```

Windows evaluates SmartScreen reputation separately. New builds can still show a prompt while
reputation accumulates. Keep SmartScreen and Smart App Control enabled during the install check.
For projects accepted by the SignPath Foundation, use its open-source signing service with an
approved project signing policy. Sign the same installer and executables and run the same
Windows verification against the certificate issued for the project. <https://signpath.org/>

## Linux x86_64 bundles and standalone CLI

The pinned installer workflow (`rust.yml` with `installers=true` and the full 40-character candidate
`SHA`) builds three Linux x86_64 (`x86_64-unknown-linux-gnu`) release artifacts on `ubuntu-latest`
and combines them with the macOS DMG and Windows NSIS installer into the single `SHA256SUMS` and
`SOURCE.txt` output:

- `OAH_<version>_amd64.AppImage` — portable OAH Desktop AppImage containing `oah-desktop` and the
  bundled `oah` sidecar
- `OAH_<version>_amd64.deb` — Debian/Ubuntu package installing `/usr/bin/oah-desktop` and `/usr/bin/oah`
- `oah-<version>-linux-x86_64.tar.gz` — standalone Pure Rust `oah` CLI archive (single `oah` binary)

For a local build on Ubuntu 24.04 / Debian x86_64, install the Tauri v2 system packages and run the
locked build commands from a clean checkout:

```sh
sudo apt-get update
sudo apt-get install -y --no-install-recommends \
  libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev \
  librsvg2-dev libxdo-dev libssl-dev patchelf file xvfb

npm ci --prefix apps/desktop
npm ci --prefix apps/desktop/ui
APPIMAGE_EXTRACT_AND_RUN=1 NO_STRIP=true \
  npm --prefix apps/desktop run tauri -- build --ci --bundles appimage,deb \
    --target x86_64-unknown-linux-gnu -- --locked
```

Verify both bundles and the standalone CLI archive before publishing:

```sh
# 1. Verify checksums against the combined SHA256SUMS
sha256sum --check --strict SHA256SUMS

# 2. Extract and verify the .deb layout and headless startup smoke
dpkg-deb -x "OAH_${version}_amd64.deb" /tmp/oah-deb-check
node apps/desktop/scripts/native-package.mjs /tmp/oah-deb-check/usr/bin/oah-desktop
WEBKIT_DISABLE_DMABUF_RENDERER=1 xvfb-run -a \
  node apps/desktop/scripts/smoke-start.mjs --native-release --app /tmp/oah-deb-check/usr/bin/oah-desktop

# 3. Extract and verify the .AppImage layout and headless startup smoke
chmod +x "OAH_${version}_amd64.AppImage"
./"OAH_${version}_amd64.AppImage" --appimage-extract
node apps/desktop/scripts/native-package.mjs squashfs-root/usr/bin/oah-desktop
WEBKIT_DISABLE_DMABUF_RENDERER=1 xvfb-run -a \
  node apps/desktop/scripts/smoke-start.mjs --native-release --app squashfs-root/usr/bin/oah-desktop
```

End-user installation and SHA-256 verification steps are documented in
[Install on Linux](install-linux.md) and [Linux(x86_64)에 설치하기](ko/install-linux.md).

## Assemble the stable release

Install Cargo and the Rust toolchain on the publisher Mac. Set `TAURI_SIGNING_PRIVATE_KEY_PATH` and,
for an encrypted updater key, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`. Use the existing stable updater key.

For a release authorized to distribute the CI installers directly, use the combined artifact from
the successful installer workflow for the exact clean source commit. The helper verifies both
installer checksums, the mounted app, and the app extracted from the macOS update archive. It signs
the update for each platform with the stable updater key. The Apple Gatekeeper and Windows
SmartScreen notices belong in the public release notes and download instructions.

```sh
node apps/desktop/scripts/prepare-updates.mjs --from-ci \
  /path/to/installer-artifacts "$(git rev-parse HEAD)" /path/to/new-release-directory
```

For a release with OS publisher signatures, set `OAH_WINDOWS_CERTIFICATE_THUMBPRINT` to the same Windows
publisher thumbprint used during verification. Prepare the release files in a new directory.

```sh
node apps/desktop/scripts/prepare-updates.mjs \
  /path/to/installer-artifacts "$(git rev-parse HEAD)" "$dmg" "$signed_windows_exe" /path/to/new-release-directory
```

The helper checks the rehearsal files against CI, the signed EXE against the Windows verification
record, and the DMG signature and attached ticket. It runs macOS's distribution check on the app both
inside the DMG and after extracting the updater archive.

In both locations, the app and CLI must be arm64 and the app must be free of the legacy runner
and bundled Python. The Windows installer is tied to the native layout verified by CI or by the
Windows signing check.

In either mode, the helper verifies the exact macOS archive and Windows installer bytes against the
app's pinned updater public key. It checks that both signatures bind the release version before
writing `latest.json` or moving the completed release into place.

On an idle Apple Silicon Mac or Windows x64 test machine, run the startup smoke against a
separately installed 1.7.14 build and the candidate. Pass the macOS app bundle paths or the paths
to the Windows `oah-desktop.exe` files. The smoke checks replacement of the CLI in a disposable
OAH home, the candidate version, and a restart that leaves the CLI intact.

```sh
node apps/desktop/scripts/smoke-start.mjs --native-release --app "$candidate" \
  --previous-app "$previous" --previous-version 1.7.14
```

Upload the verified installers, `*.app.tar.gz` and `latest.json` to the GitHub release draft. Include
those files and the other public assets in the published `SHA256SUMS`. Verify all assets and the source
tag before publishing the release as latest. The standalone updater signatures are represented in
`latest.json`.

## Verify downloaded updater assets

Download `latest.json`, the `*.app.tar.gz` archive, and the `*-setup.exe` installer from the published
release. Use Bash or Zsh with `jq` and Cargo from a trusted source checkout with the installed app's
pinned updater key. Set `version` to the numeric version from the release tag and `downloads` to the
download directory. Each command checks the feed version and verifies the signature from the matching
platform entry using the downloaded file. The verifier takes only public inputs.

```sh
set -e
set -o pipefail
version=1.2.3
downloads=/path/to/downloads

verify_download() {
  jq -erj --arg version "$version" --arg platform "$1" \
    'select(.version == $version) | .platforms[$platform].signature | strings' "$downloads/latest.json" |
    env -i PATH="$PATH" HOME="$HOME" cargo run --locked --release \
      --manifest-path apps/desktop/scripts/verify-updater/Cargo.toml \
      --target-dir target/verify-updater -- "$version" "$downloads/$2"
}

verify_download darwin-aarch64 "OAH_${version}_aarch64.app.tar.gz"
verify_download windows-x86_64 "OAH_${version}_x64-setup.exe"
```
