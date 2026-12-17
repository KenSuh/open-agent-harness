# Install on macOS

**Want the Desktop app first?** Download the Apple silicon DMG (`macOS 13+`) and `SHA256SUMS` from the [README Desktop install section](../README.md#desktop-app), verify it with `shasum -a 256`, drag OAH into **Applications**, and allow the first launch in **System Settings → Privacy & Security → Open Anyway**. Then follow the [first-run setup](../README.md#desktop-app-path-set-up-your-team) to open a project, apply rules, and ask your agent to start.

Use this guide to install or build the **native Rust `oah` CLI** on macOS 13 or newer. As of v1.8.0, OAH is 100% Pure Rust and requires **no Python runtime**. The fastest way is to install OAH Desktop above and choose **Settings → General → Terminal command → Install 'oah' CLI to PATH**; or build directly from source with Rust (`cargo build --release -p oah-cli`).

## 1. Choose how to install

There are two ways. Both run the same installer and ask the same questions.

**From a clone.** You need `git` first. If
`git --version` fails, run `xcode-select --install` and finish the window that opens. Then:

```bash
git clone https://github.com/KenSuh/open-agent-harness.git
cd open-agent-harness
bash install/install.sh
```

**From a release.** Open the [latest stable release](https://github.com/KenSuh/open-agent-harness/releases/latest).
Download the source archive and `SHA256SUMS` from that release. Use the exact archive named in
`SHA256SUMS`. You still need Git to use `oah`.

Before unpacking, compute the archive’s SHA-256 (replace `<downloaded-archive>` with its filename).

```bash
shasum -a 256 "./<downloaded-archive>"
```

Compare the full digest with that file’s entry in the release’s `SHA256SUMS` (hexadecimal letter case
does not matter). **Refuse to unpack or run the installer unless they match.** If the digest differs
or the entry is missing, stop and download the matching archive and checksum file again from the
release page, or use a clone. After verification, unpack it, open a terminal in the extracted source
folder and run the included installer.

```bash
bash install/install.sh
```

The installer source documents this release link pattern:
`https://github.com/KenSuh/open-agent-harness/releases/download/<version>/install.sh`.
Find actual published files on the repository’s release page. Checkout copies still contain release-pin
placeholders; the verified source-archive method above does not assume a standalone installer is published.

## 2. What the installer does

To see every step first without changing anything, add `--dry-run`. The installer builds an ordered
plan and only prints it: it does not start tools, probe versions, run guided setup or load profiles.
The plan includes conditional commands because installed tools are checked only during a real run.
A dry run does not verify your manually downloaded archive; complete the checksum step above first.
Run without `--dry-run` to execute the plan with consent. Actual release downloads and all redirects must use HTTPS.

The installer goes through five steps.

1. **Check the Rust toolchain (source build only).** OAH Desktop already bundles the native `oah` binary with no Python runtime needed. If building from source, install Rust via [rustup](https://rustup.rs) and run `cargo build --release -p oah-cli`.
2. **Check the tools `oah` uses.** It prints a table of what is found and what is missing, then a
   plan. For each missing tool it shows the **exact official command**, a short note and the
   official page, and asks `Install now? [y/N]`. Only `y` installs it. Anything else skips it.
   Installers that need your password ask you for it themselves; `oah` never sees it.
3. **Install `oah`.** With uv: `uv tool install --force <this folder>`. Without uv it uses `pipx`,
   or `python -m pip install --user` as a last resort.
4. **Check that a new terminal finds `oah`.** It starts your shell the way a new Terminal window
   does and looks for `oah`. If it is not found, it offers `uv tool update-shell`, which edits your
   shell profile. It runs only if you answer `y`. For pipx or pip it prints the one line to add to
   `~/.zprofile` instead.
5. **Run `oah doctor`.** It lists every tool, and for each missing one the command that installs it.

The last line is `OAH_INSTALL_OK` when everything is ready, or `OAH_INSTALL_INCOMPLETE` when a
required tool still needs your attention. The list above it says what to do. Then open a new
Terminal window, go to your project folder and run `oah init`.

### Bridge on Gemini with Chrome and Antigravity

Open OAH Desktop once to install its bundled native CLI. If you also installed the source CLI with uv or pipx,
`oah bridge …` forwards to the native CLI at `~/.oah/bin/oah` (or the corresponding path under `OAH_HOME`).
`oah doctor` shows when PATH points to a different OAH executable. For an IDE MCP registration, keep the
absolute native path configured by Desktop.

1. In **OAH Desktop → Settings → Gemini connection**, connect the bridge. To enable Chrome remote debugging,
   open `chrome://inspect/#remote-debugging` in the Chrome instance you use for Gemini.
2. If the status is `needs_macos_permission`, allow **Google Chrome** for the app that started the MCP
   (for example, Antigravity or Terminal) in **System Settings → Privacy & Security → Files & Folders**.
   If the host is missing from that list, use **Full Disk Access**. Restart the host if it still reports
   a permission error. To open the settings page directly, run:

   ```sh
   open "x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders"
   ```

3. If `bridge_status` says `access: "unverified"`, use a verified local agent session or grant access under
   **Project Settings → Gemini worker access**. You can also grant access and launch Antigravity from Terminal.

   ```sh
   oah bridge workers allow
   oah bridge run agy
   ```

   An Antigravity GUI session opened separately is unverified, even when the project allows workers.
   Check that the new session reports `access: "worker"` or that a verified local session reports
   `access: "interactive"`.
4. At `chrome_approval_required`, choose **Request Chrome access** in OAH Desktop or run
   `oah bridge setup --check` in a supported local terminal. Choose **Allow** for OAH when Chrome prompts,
   sign in to Gemini if needed, and recheck `bridge_status`. The Chrome phase is `ready` after OAH
   verifies Gemini sign-in for the current Chrome session. A status check does not show the approval prompt.

Use [Chrome DevTools MCP’s Antigravity setup guide](https://github.com/ChromeDevTools/chrome-devtools-mcp/blob/main/docs/client-configurations.md#antigravity)
for browser automation. Its [auto-connect troubleshooting guide](https://github.com/ChromeDevTools/chrome-devtools-mcp/blob/main/docs/troubleshooting.md)
also helps check host permissions. Chrome approves each DevTools client separately. OAH discovers Chrome
through the local `DevToolsActivePort` file, so loading a Chrome extension or allowing another client
does not authorize OAH. The `oah-gemini-planner` MCP provides text advice. Use a browser tool for web UI
interaction, including opening Gemini’s image generation UI.

### Options

| Option | What it does |
|---|---|
| `--yes` | Installs every missing tool without asking about each one. It still never edits your shell profile. |
| `--dry-run` | Prints every step and changes nothing. |
| `--skip-tools` | Skips step 2 and only installs `oah`. |

## 3. Sign in to Claude Code and Codex

During step 2 the setup checks whether you are signed in. If you are not, it tells you:

1. Open a **new** Terminal window.
2. Run the command it shows: `claude auth login` for Claude Code, `codex login` for Codex.
3. Finish the sign-in in your browser, then come back and press Enter.

It then checks again with each tool's own status command (`claude auth status`,
`codex login status`). Your password and keys stay with those tools. You can skip with `s` and
sign in later; `oah doctor` checks it any time.

Claude Code needs a Pro, Max, Team, Enterprise or Console account. Codex accepts a ChatGPT plan or
an API key.

## The tools

| Tool | Needed? | Official command on macOS |
|---|---|---|
| git | required | `brew install git` or `xcode-select --install` |
| Rust (`cargo`) | source build only (not needed with Desktop) | `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \| sh` |
| Claude Code | required | `curl -fsSL https://claude.ai/install.sh \| bash` |
| Codex CLI | required | `brew install --cask codex` or `npm install -g @openai/codex` |
| uv | recommended | `curl -LsSf https://astral.sh/uv/install.sh \| sh` |
| Node.js | recommended; required in a project that uses gates | `brew install node` |
| unlazy | recommended (gates) | `oah init --with-unlazy`, at the commit `oah`'s gates are tested with |
| graphify | recommended | `uv tool install graphifyy` |
| gh | recommended | `brew install gh` |
| gitleaks | recommended | `brew install gitleaks` |
| jq | recommended | `brew install jq` |
| ripgrep (`rg`) | recommended | `brew install ripgrep` |

Commands that start with `brew` need [Homebrew](https://brew.sh). Without it, the setup shows the
tool's download page instead. `brew install node` installs the current Node.js release and puts it
on your PATH; unlazy needs Node 16 or newer.

The installer does not install unlazy. `oah init --with-unlazy` does, inside your project: it installs
the commit `oah`'s gates are tested with, and verifies that commit and its scripts digest before any gate
command runs.

`oah doctor` counts Node as required once your project uses gates: when it has
`.oah/tasks/*/GATES.md` files, or a `[gates]` section in `.oah/config.toml` that does not say
`enabled = false`. Before that it is only recommended.

Aside (browser tasks) and Orca (a desktop app) are optional and install from their own download
pages.

## When something goes wrong

- **`oah: command not found` after installing.** Open a new Terminal window. If it still fails, run
  `uv tool update-shell` (or add the line the installer printed to `~/.zprofile`).
- **pip says "externally managed environment".** Install uv with the command above and run the
  installer again.
- **A tool's installer failed.** Read its message, fix the cause, and run `bash install/install.sh`
  again. Tools that are already installed are not touched.
- **Check everything again:** `oah doctor`.
