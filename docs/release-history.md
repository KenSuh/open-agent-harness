**English** · [한국어](ko/release-history.md)

# Release history

[README and current downloads](../README.md) · [Full release index on GitHub Releases](https://github.com/KenSuh/open-agent-harness/releases)

## Supervisor IPC FD-leak fix, external lease sync, auto skill usage tracking, and YAML frontmatter parser in v1.9.11

- Fixed a Supervisor daemon Unix socket / semaphore permit leak in `handle_subscribe` (`OAH_SUP_IPC_UNAUTHENTICATED: unexpected end of file` after 64 disconnected subscribers), added immediate peer-EOF reclamation via `tokio::io::split`, returned typed `OAH_SUP_IPC_OVERLOADED` when at connection capacity (preserving mutual peer auth), and enabled safe PID-verified force recovery in `oah supervisor stop --force`, `ensure_started_async`, and Desktop **Supervisor**.
- Synced external workers (`origin: external`) with lease re-issuance and cleanup (`HeartbeatParams.lease_id` re-binding + expired-lease `Alert` recovery, and automatic completion when `.git/oah/leases.json` no longer has the task's lease), added automatic skill/plugin usage tracking via Claude Code `PostToolUse` (`oah hooks install usage-track`) plus a bounded incremental session log scanner for Claude Code, Codex, and Antigravity (deduplicated via hashed `tool_use_id`), and relaxed the `SKILL.md` YAML frontmatter parser for indented plain multiline scalars and unquoted colons in `description:`. [Full v1.9.11 release notes](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.9.11)

## Grok 5 support, Grok CLI headless fix, benchmarks, and Supervisor alert collapse in v1.9.10

- Added full **Grok 5 (`grok-5-beta` / `grok-5`)** support across Grok CLI live model discovery (unified ANSI-stripping `Available models:` parser and verified documented specs: `low`/`medium`/`high`/`max`, 576k context, 128k default output, tools/vision/structured output, $2/$6 list price), Epoch AI & Artificial Analysis (`xai`) benchmark ingestion, `2027-01-02` packaged Epoch AI snapshot with `grok-4.5`/`grok-4.6`/`grok-4.7`, live-only Grok generation superseding, headless `-p` (`--single`) spawn fix, and updated Grok CLI docs URL (`https://docs.grok.com/build/overview`).
- Added a default-collapsed disclosure toggle for acknowledged historical alerts in Desktop **Supervisor** so unacknowledged watchdog alerts stay focused at the top (EN/KO). [Full v1.9.10 release notes](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.9.10)

## Expired merged-lease cleanup and one-click Working release in v1.9.9

- Extended automatic merged-branch lease cleanup (`reconcile_project_leases_async`) to also auto-release already-expired (`stale == true`) linked-worktree leases whose feature branch is strictly proven merged into the integration branch (`main`/`master`/`trunk`/`develop`/`origin/HEAD`), while keeping unmerged expired leases visible as expired, and ran reconciliation on Desktop project restore/switch with live `WorkingView` refresh via `onSupervisorChanged`.
- Fixed the `session-expired` Impact panel copy in **Working** to clearly state that the session's lease expired (instead of blaming Impact Map / showing **Open Impact Map**), and added project-pin + `lease_id`-pinned one-click **Release Lease** buttons (`project_release_lease`) for expired leases. [Full v1.9.9 release notes](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.9.9)

## Auto-release of merged worktree leases and linked worktree Impact Map refresh in v1.9.8

- Automatically detected and released stale active leases for linked Git worktrees whose feature branch has already merged into the integration branch (`main`/`master`/`trunk`/`develop`/`origin/HEAD`) using strict Git ancestry and merge-commit proofs (`is_lease_landed_on_main`, rejecting `git rebase` / `git merge --ff-only` and post-merge edits) with TOCTOU `lease_id`-pinned release (`release_lease_by_id`), while also reconciling on Desktop launch and releasing the pinned lease when killing a lease-synced worker from Supervisor UI.
- Refreshed active linked Git worktree Impact Maps alongside the main checkout when clicking **Impact Map → Refresh** (deduplicated, selection-fenced, cancellation-aware, with a 15-second budget), and wired **Working → Check Again** to immediately re-fetch per-session impact freshness without remounting. [Full v1.9.8 release notes](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.9.8)

## Automatic lease-session sync and worktree supervising in v1.9.7

- Automatically synced active lease sessions (`oah start`, `oah renew`, `oah release`) into the built-in Supervisor daemon and reconciled pre-existing on-disk leases on Desktop, CLI (`oah supervisor status`), and MCP (`oah_worker_status`, `oah_lease_status`) reads without falsely completing expired leases or resurrecting operator-killed leases.
- Unified Supervisor `project_id` resolution across main checkouts and linked Git worktrees (including Orca workspaces) via `ProjectKind::Git { common_dir }`, and fixed end-to-end worktree supervising in `oah_evidence_check` (working-tree scope, rules drift, and task `GATES.md` evaluation against the lease worktree), `oah hook pre-commit` (`ScopeViolation` alerts), and `oah gates check` (`EvidencePassed`/`EvidenceFailed` events and worker heartbeats). [Full v1.9.7 release notes](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.9.7)

## Canonical project root fix for `oah impact` queries in v1.9.6

- Fixed `oah impact <path>` and `oah impact --changed-since <ref>` failing with `OAH_IMPACT_PATH` (`'...' is outside this repository`) or `OAH_IMPACT_GIT_FAILED` (`cannot change to '~/...'`) on repositories located inside the user's home directory (`$HOME`) by passing the session's verified canonical project root `PathBuf` from `cmd/impact/native.rs` to `cmd/impact/query.rs` instead of the UI-shortened `~/...` display string in `ProjectDto.root`.
- Added cross-platform regression test `impact_home_path` covering `oah impact build`, relative/absolute file queries, and `--changed-since` under a `$HOME`-prefixed repository path. [Full v1.9.6 release notes](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.9.6)

## Impact Map binary asset support and `exclude_globs` in v1.9.5

- Fixed `OAH_IMPACT_INPUT_LIMIT` on media-rich repositories by skipping raw content reads for well-known binary media, font, archive, and compiled asset extensions (`.mp4`, `.png`, `.webp`, `.otf`, `.ttf`, etc.) across worktree capture, `build_data`, revision/default-branch snapshots, and live queries while preserving `files` indexing, streaming SHA-256 fingerprinting for dirty/untracked binary assets (`Folder::sha256_working_file`), symlink/hardlink checks (`Folder::check_working_file`), and `.svg`/`.gltf`/custom `db_globs` text scanning.
- Added optional `[impact] exclude_globs` in `.oah/config.toml` to exclude large non-code paths from worktree and revision Impact Maps (preserving legacy `tool` hashes when unset/empty), clarified `OAH_IMPACT_INPUT_LIMIT` guidance, and resolved Rust 1.101.0 clippy warnings in `skills/toolkit/install/publication.rs`. [Full v1.9.5 release notes](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.9.5)

## Updated model benchmarks, 8-agent live routing, low effort, and auto skill selection in v1.9.4

- Updated packaged Epoch AI benchmarks to the `2026-12-25` snapshot (25 models including `gpt-6.3-astra`, `gpt-6.2-sol`, `gpt-6.2-astra`, `claude-opus-5-6`, `claude-sonnet-5-6`, and `claude-fable-5-2`), excluded superseded older generations from automatic local-router selection unless explicitly allowed/pinned, and auto-refreshed pre-v1.9.1 `catalog.json` entries missing liveness metadata.
- Added live read-only catalog discovery for signed-in non-legacy agents (`antigravity`/`agy`, `gemini`, `opencode`, `copilot`, `cursor`, `grok`), extracting exact literal effort suffixes (`-low`, `-medium`, `-high`, `-xhigh`) for Antigravity models and parsing CLI `--help` effort choices without inventing capabilities.
- Enabled `low` reasoning effort end-to-end across concise EN/KO Stage-1 prompts and `oah supervisor` automatic effort selection (when `--effort` is omitted), and upgraded automatic skill selection with `code-review`, `design`, and `modern-web-guidance` rules plus attach-mode Supervisor skill injection that preserves all project-local skills. [Full v1.9.4 release notes](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.9.4)

## macOS Bridge Full Disk Access guidance and cross-platform Chrome setup in v1.9.3

- Prioritized **Full Disk Access** (`Privacy_AllFiles`) from initial Bridge setup on ad-hoc signed macOS builds, adding a one-click System Settings button (`bridge_open_macos_settings`), explicit `Cmd + Q` quit/reopen steps, and a **Restart OAH** action (`app_restart`).
- Added automatic fallback to the **Full Disk Access** step on Developer ID signed macOS builds (which start on the **Files & Folders** path) immediately after one failed **Check again** attempt.
- Added Linux Chrome detection for `XDG_CONFIG_HOME` and `/opt/google/chrome/google-chrome` alongside clearer Windows and Linux `chrome_debugging_unavailable` guidance. [Full v1.9.3 release notes](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.9.3)

## Stabilization, lock parity, and README updates in v1.9.2

- Added explicit `flock(LOCK_UN)` `Drop` releases and duplicate-fd regression tests across Unix/macOS (`lease_document`, `impact_map_store`, `wiki_build_lock`, `fsx/staging`) to eliminate zero-wait lock contention flakes during concurrent `fork/exec`.
- Added bounded-deadline retry on transient Linux `ETXTBSY` (`ExecutableFileBusy`) spawn errors in `proc::capture` and `proc::tree::run_with_stdio`.
- Enabled GitHub Sponsors (`.github/FUNDING.yml` and README links) and updated README architecture diagrams to light/dark auto-switching SVGs. [Full v1.9.2 release notes](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.9.2)

## Native CLI expansion and Desktop tools in v1.7.15

- The bundled Rust CLI expanded native coverage across project initialization, design tasks, leases and finish, and skill and source management.
- On macOS and Windows, OAH Desktop handled Wiki indexing, Impact Map, and device-level Jev settings in native code.
- Install the bundled `oah` command to `PATH` from **Settings → General**, manage project-specific tools in **Project Settings**, and check for Desktop updates from **Settings → General** (with Windows checks for a running `oah.exe`). [Full v1.7.15 release notes](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.7.15)

## Bundled CLI setup and Project Settings in v1.7.14

- Install the bundled `oah` command from **Settings → General** on macOS and Windows. Open a new terminal to use it.
- Manage project-specific tools and connections in **Project Settings**. Check for Desktop updates from **Settings → General**.
- On Windows, OAH checks whether its bundled CLI (`oah.exe`) is running before applying an update. [Full v1.7.14 release notes](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.7.14)

## Desktop setup and Bridge diagnostics in v1.7.13

- Install starter skills from **Home** for Claude Code or Codex. Install the Orca skills separately when you need them.
- Choose a signed-in Claude Code or supported Codex install when integrating existing documents into the wiki.
- **Bridge on Gemini** guides Chrome connection setup and shows permission and worker diagnostics. [Full v1.7.13 release notes](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.7.13)

## Wiki and database maps in v1.7.12

- Open the **Wiki graph** and **Database map** in separate windows from the project header. Search notes and SQL relationships and inspect the evidence behind a connection.
- **Wiki** and **Impact Map** have shorter descriptions and illustrated help. **Settings** groups controls under General, Jev, and Gemini connection.
- Desktop restores the last project more reliably and uses short fades when opening and closing. On macOS, `Cmd+Q` opens OAH's quit confirmation. Leases and evidence gates show the last known results while refreshing. [Full v1.7.12 release notes](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.7.12)

## Desktop workflow in v1.7.11

- **First setup** leads from a project folder to agent sign-in, a preview of the rule changes and the preparation result. **Next Step** shows the project's current status and the next action.
- **Wiki** shows which imported notes were saved or reused and which documents were left out. **Working** shows which paths each agent session has reserved and the files up to two links away. **Verification** gathers each gate's recorded result and evidence.
- **Jev** can apply a project's approved features automatically on this device. **Antigravity** shows the CLI sign-in result when available. **OpenCode** shows saved provider connections and when a check is needed.
- OAH has a new app icon and illustrated launch and farewell screens. The quit prompt summarizes active sessions and recorded checks when their status is available. [Full v1.7.11 release notes](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.7.11)

<details>
<summary>See launch, quit and farewell</summary>

[![OAH launch screen with the new artwork and progress as it reads agents and restores the example project.](assets/desktop-v1.7.11/launch-en.jpg)](assets/desktop-v1.7.11/launch-en.jpg)
[![OAH quit confirmation showing the example project's work in progress before closing the window.](assets/desktop-v1.7.11/quit-en.jpg)](assets/desktop-v1.7.11/quit-en.jpg)
[![OAH farewell screen with the new app icon and the number of active task markers.](assets/desktop-v1.7.11/farewell-en.jpg)](assets/desktop-v1.7.11/farewell-en.jpg)

</details>

## Bridge on Gemini in v1.7.10

In OAH Desktop, open **Settings → Bridge on Gemini** and turn the switch on. OAH installs stable Chrome when missing on macOS or Windows, opens Gemini for sign-in on a new install, and opens `chrome://inspect/#remote-debugging` when needed. Enable remote debugging and choose **Allow** in Chrome's own window. OAH checks Gemini sign-in without sending a question.

OAH Desktop and eligible local sessions share the approved connection while it stays open. If Chrome restarts or the connection drops, use **Check sign-in again** in Bridge settings and approve the new connection in Chrome.

Use Node.js 22 or newer and a compatible [Bridge on Gemini checkout](https://github.com/xodn-sell/bridge-on-gemini/tree/8ecf68f2979ca20fdef6c22729e81d5fd9f87013). OAH checks for a copy in `~/Projects/bridge-on-gemini` and `~/bridge-on-gemini`. If the copy is elsewhere, enter its folder when prompted.

The bridge commands use the native CLI installed by OAH Desktop at `~/.oah/bin/oah` on macOS or `%USERPROFILE%\.oah\bin\oah.exe` on Windows. Use the equivalent path under `OAH_HOME` if you set it. In an interactive terminal, run that executable with `bridge on`, `bridge setup --check`, `bridge setup --status`, or `bridge off`.

Restart or reload agy, Claude Code and Codex after changing their registrations. OAH registers `oah-gemini-planner`. If a separate `bridge` skill already exists, OAH adds `/oah-bridge` (or `$oah-bridge` in Codex).

The default is off. When on, agents in verified local macOS and Windows terminals can ask Gemini Web for design, exploration or diagnosis help automatically. `/bridge` and Codex's `$bridge` also work in authorized sessions. Gemini receives only the question text. The bridge refuses known sensitive paths and credentials, including in links. Gemini's output is advisory.

OAH Desktop and eligible agent sessions share one approved Chrome connection. When Chrome disconnects, choose **Check sign-in again** in OAH Desktop or run `bridge setup --check` from a verified local terminal. Approved background workers use the existing connection and report when it needs attention.

To allow local workers or unattended CLI use, finish Chrome setup and run `bridge workers allow` with the native CLI from your project in a regular local terminal. For example, launch Claude with `"$HOME/.oah/bin/oah" bridge run claude -- -p "Summarize the public design choices"` on macOS. The command also accepts `codex` and `agy`.

For local Orca CLI workers, set the agent's custom command in **Orca → Settings → Agents** to the quoted absolute path of the native CLI followed by `bridge run claude --`. Substitute the agent name as needed. The bridge recognizes supported local interactive and print/exec invocations, such as Claude Code `--print`, Codex `exec`, and Antigravity `-p` with a phrase as the prompt. It starts other modes with bridge access disabled. Approved launches register the selected Claude Code or Codex profile under your home. A project permission covers registered Git worktrees or a standalone folder. Use `bridge workers status` to see permission and the registered CLI path, and `bridge workers revoke` to withdraw permission. The Desktop switch applies to every profile managed by the bridge.

Worker access applies to the agent started directly by the native CLI. Use a native provider installation on `PATH` if an npm launcher starts the provider as a separate process. An agent's subprocesses need their own approved launch. If the selected Claude Code or Antigravity profile has remote control enabled at startup, turn it off there and restart the worker to use the local bridge.

## Bundled toolkit and wiki search in v1.7.8

- New semantic wiki indexes default to `bge-m3:latest` in Ollama. Existing Qwen3 indexes keep their model so they can still be searched and rebuilt.
- Updated the bundled Orca CLI, orchestration, TypeSafe and skill-creator skills and the Matt Pocock, Ponytail and Humanize Korean plugins. The Context7 template uses 4.9.7. See the [toolkit catalog](toolkit.md#bundled-skills-vendored-under-skills).

## One-click project tools in v1.7.7

- **Wiki** next to the project name opens the wiki index. If there is no index yet, OAH opens the existing search or setup view.
- **Impact Map** opens the selected project's explorer. Search for a file, table or routine and load additional relationships as needed.
- The title bar wraps at narrower window widths so the project name and both shortcuts stay visible.

## Desktop updates in v1.7.4

- **Plugin Management** refreshes the selected Claude Code marketplace before updating a plugin and checks the installed revision.
- **Skill Management** lets you review and apply updates to OAH-managed user skills directly from the installed list.

## Background wiki integration and Grilling in v1.7.3

- In **Project Tools → Import existing documents**, select a folder or all results and start integration with a signed-in Claude Code installation. Progress shows the analyzed and saved counts. OAH organizes the documents into linked wiki notes and can use Jev when configured and approved. [Document integration](concepts.md#the-project-wiki)
- **Team Workflow** uses Grilling one question at a time when starting or resuming a project design interview.

## Project preparation and task skills in v1.7.2

- Open a project in Desktop to prepare the wiki first and then build the Impact Map. Project Tools shows the current step and any action it needs. It reuses a wiki and map that are already ready.
- Managed Claude and Codex tasks check fresh skill and plugin state. UI changes can select installed frontend and visual QA skills. The Python source CLI shows local plugin status with `oah capabilities show --engine claude` or `--engine codex`. [Skill selection and use records](skills-and-capabilities.md)

## Skills, plugins and GitHub Trending in v1.7.1

- **Find Skills & Plugins** brings skill and plugin discovery together. Paste a repository link to see its skill folders and verified plugin choices. OAH shows an agent when it confirms an installed plugin or an available install from that exact repository. You can review each skill folder independently.
- **Today's GitHub Trending** appears below search. OAH caches each result and makes at most one automatic request every 24 hours, including across restarts. **Refresh now** fetches immediately. Select a repository to open it in your browser. The page shows the last successful refresh and marks the list as stale if a refresh fails.
- **Skill Management** lists standalone skill folders. **Plugin Management** uses the same seven agent choices and shows the status and actions each agent supports. Select **Codex** in **Plugin Management** to find Ponytail when it is installed as a Codex plugin.
- Plugin actions require confirmation. Available actions depend on the agent, the plugin and its scope. Follow the provider guidance shown in OAH for operations the agent handles in its own interface.

## Agent checks and updates in v1.7.0

- In **Agents**, select Claude Code, Codex, Gemini CLI, Copilot CLI, OpenCode, Antigravity, or Cursor. Open the capability table and choose **Check** on a row or **Check all 8 on this computer**. OAH reports the result beside each capability and gives a reason when the check cannot run.
- Choose **Install** for a missing agent when OAH supports an installation method. For an installed agent, check for updates and choose **Update** when a newer version is available. OAH checks the installed version after the operation.
- Open the model controls to fetch the available models. Choose a model and confirm the save when OAH can write the agent's model setting.

## Jev fixes in v1.6.2

- Save the API key once in Desktop Settings. The same key can serve Impact Map ordering, skill ordering, difficulty advice, and model choice after you approve each use for the project.
- The connection check and CLI explain when the key is missing, the key store is unavailable, or a feature needs approval. [Jev setup and approval](keys.md#a-key-alone-never-turns-the-re-ranker-on)

## Fixes in v1.6.1

- **Windows console pop-ups.** Background agent checks and project commands run without opening extra console windows.
- **Older Git on Windows.** If OAH detects Git below 2.31, it shows the installed and required versions. OAH closes when you dismiss the warning.

[Full v1.6.1 release notes](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.6.1)

## New in v0.4.0

The [v0.4.0 release](https://github.com/KenSuh/open-agent-harness/releases/tag/v0.4.0) introduced the features
below before the v1.0.0 desktop app. [Upgrade notes for v0.4.0](upgrade.md#7-from-030-to-040)

- **Designs you keep.** `oah design` introduced numbered design revisions and acceptance records in the project
  wiki. `oah packet new --design` bound each task to an accepted revision and taught the task loop to check that
  binding. [Designs](concepts.md#designs)
- **Sources you can check.** `oah sources` added verified snapshots of public design sources with version and
  license evidence, and checks when upstream moves. [Design sources](design-sources.md)
- **Nine design stages and reviewed skills.** `oah design coverage` showed open checks and what needed a
  re-check. The release added `oah skills find --design`, pinned skill reviews and selections linked to a design
  or a task.
- **Native subagents and tool routes.** `oah call ... --launcher native` introduced checked briefs the lead could
  hand to a native subagent. The `oah capabilities` commands added inspection, tool routing and relay records.
  Managed delivery and `oah skills find --task` required a qualified host profile. The release shipped without
  one, so those operations stopped with `OAH_SKILLS_BUDGET_EXCEEDED(target-capacity-unknown)` before sending
  anything. [Ordinary-work admission](skills-and-capabilities.md#ordinary-work-and-managed-admission)
- **Safer reviews, Jev calls and landing.** v0.4.0 added Codex version pinning, a cooldown after repeated Jev
  errors and an exact-HEAD CI check for deferred gates. It also moved temporary review and evaluation files
  under a private scratch directory. [Scratch folders](concepts.md#scratch-folders)
