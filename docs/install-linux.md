# Install on Linux (`x86_64`)

Use this guide to install **OAH Desktop** (`.AppImage` or `.deb`) or the standalone **native Rust `oah` CLI** (`oah-<version>-linux-x86_64.tar.gz`) on 64-bit Linux (`x86_64` / `amd64`). OAH is 100% Pure Rust and requires **no Python runtime** — only **Git 2.31 or later** (`git --version`) on your `PATH`.

> **Note:** Official Linux release artifacts are unsigned and published on GitHub Releases alongside `SHA256SUMS`. Always verify the SHA-256 digest before installing or running any downloaded file.

## 1. Choose how to install

Open the [latest stable release](https://github.com/KenSuh/open-agent-harness/releases/latest) and download `SHA256SUMS` together with the Linux artifact you want:

| Artifact | Best for | Format |
|---|---|---|
| `oah-<version>-linux-x86_64.tar.gz` | Headless servers, SSH boxes, terminal-only workflows | Standalone native `oah` CLI binary |
| `OAH_<version>_amd64.deb` | Debian, Ubuntu, Linux Mint, Pop!_OS | System package (`/usr/bin/oah-desktop` and `/usr/bin/oah`) |
| `OAH_<version>_amd64.AppImage` | Portable desktop app across Linux distributions | Self-contained executable AppImage |

Replace `<version>` in the commands below with the numeric release version listed in `SHA256SUMS` (for example `1.9.11`).

### Verify the checksum first

Before unpacking, installing, or executing any downloaded artifact, verify its SHA-256 checksum against the release `SHA256SUMS`:

```bash
sha256sum --check --ignore-missing SHA256SUMS
```

Or compute the hash for a single file and compare the full 64-character hex digest with its entry in `SHA256SUMS`:

```bash
sha256sum "./<downloaded-file>"
```

**Refuse to unpack, install, or run the download unless the digest matches `SHA256SUMS`.** If the checksum differs or is missing, stop and download both the artifact and `SHA256SUMS` again from the release page, or build from source.

## 2. Install the standalone `oah` CLI (`.tar.gz`)

After verifying `oah-<version>-linux-x86_64.tar.gz` against `SHA256SUMS`, extract the single `oah` binary into a directory on your `PATH` (such as `~/.local/bin`):

```bash
mkdir -p ~/.local/bin
tar -xzf "oah-<version>-linux-x86_64.tar.gz" -C ~/.local/bin oah
chmod 0755 ~/.local/bin/oah
```

If `~/.local/bin` is not yet on your `PATH`, add it to your shell profile (`~/.bashrc`, `~/.profile`, or `~/.zshrc`):

```bash
export PATH="$HOME/.local/bin:$PATH"
```

Open a new terminal and confirm:

```bash
oah --version
oah doctor
```

## 3. Install OAH Desktop

OAH Desktop uses the system GTK3 / WebKitGTK runtime (`libwebkit2gtk-4.1-0`, `libgtk-3-0`) and bundles the matching native `oah` CLI beside `oah-desktop`. On launch, OAH Desktop writes user settings to `~/.oah/settings.toml` and syncs its bundled CLI to `~/.oah/bin/oah`.

### Option A: Debian / Ubuntu package (`.deb`)

After verifying `OAH_<version>_amd64.deb` against `SHA256SUMS`, install it with `apt` so Debian resolves any missing WebKitGTK runtime libraries automatically:

```bash
sudo apt-get update
sudo apt-get install "./OAH_<version>_amd64.deb"
```

The package installs `/usr/bin/oah-desktop` and `/usr/bin/oah` along with the desktop menu entry and icons. Start OAH from your application launcher or run `oah-desktop` in a terminal.

To uninstall later:

```bash
sudo apt-get remove oah
```

### Option B: Portable AppImage (`.AppImage`)

After verifying `OAH_<version>_amd64.AppImage` against `SHA256SUMS`, mark it executable and launch it:

```bash
chmod +x "./OAH_<version>_amd64.AppImage"
"./OAH_<version>_amd64.AppImage"
```

If your distribution does not have FUSE 2 (`libfuse2` / `libfuse2t64`) installed — common on Ubuntu 24.04+ and container environments — you can run without FUSE using `--appimage-extract-and-run`:

```bash
"./OAH_<version>_amd64.AppImage" --appimage-extract-and-run
```

Then follow the [first-run setup](../README.md#desktop-app-path-set-up-your-team) to open a Git project, apply rules, and connect your agents. To use `oah` directly in a terminal with the AppImage, add `~/.oah/bin` to your `PATH` (or install the standalone `.tar.gz` CLI into `~/.local/bin`; the `.deb` package already installs `/usr/bin/oah`).

## 4. Build from source

To build the native CLI directly from a Git checkout instead of using prebuilt binaries, install Rust via [rustup](https://rustup.rs) and run:

```bash
git clone https://github.com/KenSuh/open-agent-harness.git
cd open-agent-harness
cargo build --release --locked -p oah-cli
install -m 0755 target/release/oah ~/.local/bin/oah
```

To build OAH Desktop locally on Debian/Ubuntu, install the Tauri v2 system libraries first (`libwebkit2gtk-4.1-dev`, `libgtk-3-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`, `libxdo-dev`, `libssl-dev`, `patchelf`, `file`) and follow [Desktop release updates](desktop-release.md#linux-x86_64-bundles-and-standalone-cli).
