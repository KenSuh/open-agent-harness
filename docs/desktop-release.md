# Desktop release updates

The desktop app checks GitHub Releases on startup and periodically while open. It verifies the update
signature and the version bound to that signature before it runs an installer. The configured public key
belongs to the stable release channel. Keep its private key in the publisher's secure storage and retain
a protected backup. Keep it out of the source tree, CI, and release assets.

Run the pinned installer workflow and download the combined artifact, including `SHA256SUMS` and
`SOURCE.txt`. It supplies the Windows installer for the stable release. The workflow's ad hoc macOS DMG
is for testing. For public downloads and updates, build the Developer ID signed DMG from a clean checkout
of the same commit on an Apple Silicon Mac.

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

Set `TAURI_SIGNING_PRIVATE_KEY_PATH` and, for an encrypted updater key, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`.
This is the existing stable updater key, independent of the Apple certificate. Prepare the release files
in a new directory.

```sh
node apps/desktop/scripts/prepare-updates.mjs \
  /path/to/installer-artifacts "$(git rev-parse HEAD)" "$dmg" /path/to/new-release-directory
```

The helper checks the Windows installer against the CI checksum, verifies the DMG's signature and
attached ticket, and runs macOS's distribution check on the app both inside the DMG and after extracting
the updater archive. It writes the installers, archive, `latest.json`, provenance and checksums only after
the checks and updater signing succeed.

Upload the verified installers, `*.app.tar.gz` and `latest.json` to the GitHub release draft. Include
those files and the other public assets in the published `SHA256SUMS`. Verify all assets and the source
tag before publishing the release as latest. The standalone updater signatures are represented in
`latest.json`.
