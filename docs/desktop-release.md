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
Verify that the copied app and its bundled project-tools runner start. [Apple's instructions](https://support.apple.com/en-us/102445)

Publish the DMG, its SHA256SUMS and the source commit as a GitHub prerelease for manual download.
Include the first-launch steps in the release notes and on the download page. Keep the preview's
artifacts out of the stable updater feed.

## macOS with Apple notarization

Build on an Apple Silicon Mac.

Install the **Developer ID Application** certificate and its private key in the publisher's keychain.
Set `APPLE_SIGNING_IDENTITY` to the full certificate name, starting with `Developer ID Application: `.
Set `APPLE_API_ISSUER`, `APPLE_API_KEY` and `APPLE_API_KEY_PATH` for the Apple notary service, with the
`.p8` file stored outside the source tree. Use the pinned builder per the installer workflow, including
Python 3.11 with the locked PyInstaller requirements.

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
before packaging it. PyInstaller uses the same identity for the project-tools executable and its embedded
libraries. After Apple accepts the DMG and its ticket is attached, download that DMG on a clean Mac and
open the app from Finder with the default Gatekeeper settings. Confirm that the bundled project-tools
runner can also start and build an Impact Map.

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
publisher and installed app. Run the following check on the EXE and the directory it installed into.
It requires trusted, timestamped signatures from the expected publisher on the installer, app, CLI
and project-tools executable. Carry `windows-signing.json` with the EXE to the publisher Mac.

```powershell
.\apps\desktop\scripts\verify-windows-release.ps1 -Installer $setup -InstalledFolder $installed -CertificateThumbprint $env:OAH_WINDOWS_CERTIFICATE_THUMBPRINT -Source (git rev-parse HEAD)
```

Windows evaluates SmartScreen reputation separately. New builds can still show a prompt while
reputation accumulates. Keep SmartScreen and Smart App Control enabled during the install check.
For projects accepted by the SignPath Foundation, use its open-source signing service with an
approved project signing policy. Sign the same installer and executables and run the same
Windows verification against the certificate issued for the project. <https://signpath.org/>

## Assemble the stable release

Set `TAURI_SIGNING_PRIVATE_KEY_PATH` and, for an encrypted updater key, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`.
This is the existing stable updater key.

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
inside the DMG and after extracting the updater archive. It writes the installers, archive,
`latest.json`, provenance and checksums after the checks and updater signing succeed.

Upload the verified installers, `*.app.tar.gz` and `latest.json` to the GitHub release draft. Include
those files and the other public assets in the published `SHA256SUMS`. Verify all assets and the source
tag before publishing the release as latest. The standalone updater signatures are represented in
`latest.json`.
