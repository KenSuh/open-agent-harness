<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/banner-dark.svg">
    <img src="docs/assets/banner-light.svg" alt="Open Agent Harness. Set up your AI team. Open a Git project, assign roles and sync its rules. Then work in the agent tools you chose. OAH Desktop for macOS and Windows." width="100%">
  </picture>
</p>

<p align="center">
  <a href="https://oah.rodeo/"><img src="docs/assets/badge-website.svg" alt="Website: oah.rodeo"></a>
  <a href="https://github.com/KenSuh/open-agent-harness/actions/workflows/ci.yml"><img src="https://github.com/KenSuh/open-agent-harness/actions/workflows/ci.yml/badge.svg?event=pull_request" alt="CI status"></a>
  <a href="LICENSE"><img src="docs/assets/badge-license.svg" alt="License: MIT"></a>
  <img src="docs/assets/badge-macos.svg" alt="macOS 13+">
  <img src="docs/assets/badge-windows.svg" alt="Windows 11, native">
</p>

<p align="center"><strong>English</strong> · <a href="README.ko.md">한국어</a></p>

# open-agent-harness (`oah`)

**Set up your AI coding team in OAH Desktop.** Open a Git project and follow the first setup. See what the project is ready for, who is working on each change and which checks have evidence.

**Download OAH Desktop v1.9.0**

<p>
  <a href="https://github.com/KenSuh/open-agent-harness/releases/download/v1.9.0/OAH_1.9.0_aarch64.dmg"><img src="docs/assets/badge-download-macos.png" width="208" alt="Download OAH for macOS 13 or later on Apple silicon"></a>
  <a href="https://github.com/KenSuh/open-agent-harness/releases/download/v1.9.0/OAH_1.9.0_x64-setup.exe"><img src="docs/assets/badge-download-windows.png" width="208" alt="Download OAH for Windows 11 x64"></a>
</p>

<a name="skills-plugins-and-github-trending-in-v171"></a>

[Install Desktop](#desktop-app) · [Set up & ask your agent](#desktop-app-path-set-up-your-team) · [What's new in v1.9.0](#whats-new-in-v190) · [Layered search vs. grep](#layered-search-vs-plain-grep) · [Project tools](#configure-project-tools) · [Manage skills](#find-install-and-update-skills-in-desktop) · [Manage plugins](docs/release-history.md#skills-plugins-and-github-trending-in-v171) · [Release notes](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.9.0) · [Checksums](https://github.com/KenSuh/open-agent-harness/releases/download/v1.9.0/SHA256SUMS) · [Native CLI](#source-cli)

## Install

### Desktop app

Have [Git 2.31 or later](https://git-scm.com/downloads) on your `PATH` (`git --version`) and a local checkout of a Git repository.

1. **Download and verify.** Get the installer and [`SHA256SUMS`](https://github.com/KenSuh/open-agent-harness/releases/download/v1.9.0/SHA256SUMS) from the [v1.9.0 downloads](#open-agent-harness-oah). Verify the file before opening it:
   - **macOS (Apple silicon, macOS 13+):** run `shasum -a 256 OAH_1.9.0_aarch64.dmg` and confirm it matches `SHA256SUMS`.
   - **Windows (Windows 11 x64):** run `Get-FileHash -Algorithm SHA256 .\OAH_1.9.0_x64-setup.exe` in PowerShell and confirm it matches `SHA256SUMS`.
2. **Install and open for the first time.**
   - **macOS.** Open the verified DMG, drag OAH into **Applications**, and launch it. Because the app is ad hoc signed (not Apple-notarized), macOS may block the first launch — open **System Settings → Privacy & Security → Open Anyway** and confirm. macOS remembers this choice for OAH on this Mac. [Apple’s guide to opening apps](https://support.apple.com/en-us/102445)
   - **Windows.** Run the verified NSIS installer (`OAH_1.9.0_x64-setup.exe`). Because it is unsigned, Microsoft Defender SmartScreen may warn ("Windows protected your PC") — after confirming the SHA-256 hash matches `SHA256SUMS`, choose **More info → Run anyway** (organization policies may still restrict unsigned installers). If OAH detects Git older than 2.31 on launch, it shows the installed and required versions before closing — update Git for Windows and reopen OAH.

Already using OAH? Open **Settings → General → Check for app updates**, then choose **Install and restart**. OAH verifies the release signature before installing. For versions before v1.2.0, use the current installer. Want to use the CLI directly in a terminal? See [Native CLI](#source-cli) ([macOS guide](docs/install-macos.md) · [Windows guide](docs/install-windows.md) · [Linux guide](docs/install-linux.md)).

## First run

### Desktop app path: set up your team

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/desktop-v1.7.11/start-dark-en.jpg">
  <img src="docs/assets/desktop-v1.7.11/start-en.jpg" alt="OAH Desktop Home with Open Project, three first-setup steps and a card to continue the example bookstore project." width="960">
</picture>

Choose the app language and theme under **Settings → General → Preferences**. Then follow four quick steps to connect your project and start working with your agent:

1. **Open your project in OAH Desktop.** On **Home**, choose **Open Project…** and pick a local Git worktree. To reopen a recent worktree, choose **Continue This Project** or expand **Remembered projects**.
2. **Check agents and sign-in.** **First setup** shows the agents assigned to this project and what needs attention.
   Use **Details** for sign-in guidance. If an agent is missing, install it and rescan, or change its assignment.
   The **Agents** page shows all eight capabilities and which OAH could verify on this computer. From the
   **OpenCode** card you can check saved provider connections and the default model when available. This check
   may start OpenCode's background service.

   [![First setup in OAH Desktop showing the assigned agents, their login status and setup actions.](docs/assets/desktop-v1.7.11/first-setup-en.jpg)](docs/assets/desktop-v1.7.11/first-setup-en.jpg)

3. **Apply project rules.** Choose **Next: Project Rules**. Review the files OAH would write (`AGENTS.md`, `.oah/config.toml`, and agent instruction files) and the stage assignments, then choose **Apply Rules** or **Later**. Review the worktree changes before committing them.
   If `GEMINI.md` is missing after you install Gemini CLI, rescan agents and review the rules again.
4. **Ask any agent to install skills, MCPs, plugins, and finish setup.** **Preparation result** shows the Wiki and Impact Map status — choose **See Next Step** to see what is ready. Then open the same project in **any agent you use** (**Claude Code**, **Codex**, **Antigravity**, etc.) and paste the setup prompt below (OAH's applied rules guide the agent automatically):
   - *One-shot install & setup (skills · MCP · plugins · rules):* “Read this project's OAH rules and `AGENTS.md`. Check what is missing on this computer and in this project, then install and configure the OAH starter skills, recommended optional MCP servers (such as `context-mode` or Aside), required plugins, and project rules — asking for my confirmation before any global install or settings change.”
   - *Start a feature or fix:* “Build login with oah.”
   - *Check review and gates:* “Is the review done? Did all the gates pass?”
   - *Land after inspecting the result:* “Land this version.”

**Change the assignments in Team Workflow.** Pick a conversation agent for **Project guided design**, then
assign feature design and packets, implementation, review and fixes under **Feature workflow**. You can preview
**Default role assignment** or **Research and build** before applying it. OAH saves feature assignments in
`.oah/config.toml`. To require a separate reviewer, keep **Write Code** checked under **Use a different agent than**
on the **Code Review** card. [Guided design walkthrough](docs/skills-and-capabilities.md#guided-design)

[![Team Workflow in OAH Desktop showing project guided design and feature-stage assignments.](docs/assets/desktop-v1.7.11/team-workflow-en.jpg)](docs/assets/desktop-v1.7.11/team-workflow-en.jpg)

In the **Research and build** preview, OAH suggests Gemini CLI when it is available for feature design.
You can choose another installed agent for that role. To confirm Gemini CLI sign-in, run `gemini` in a terminal.
If Google sign-in succeeds but Code Assist reports a license or project permission error, ask your Google
Cloud administrator to check the subscription and project access. For individual Google accounts, follow
Google's current transition guide. You can choose Antigravity as a workflow agent when it is installed.
[Code Assist licenses](https://docs.cloud.google.com/gemini/docs/codeassist/manage-licenses) · [Antigravity CLI transition](https://developers.googleblog.com/an-important-update-transitioning-gemini-cli-to-antigravity-cli/)

The screenshots show OAH Desktop with sample project data.
[Install skills](#find-install-and-update-skills-in-desktop) · [Configure project tools](#configure-project-tools)

The desktop app uses `~/.oah` on macOS or `%USERPROFILE%\.oah` on Windows. It writes `settings.toml`
and places its helper in `bin/`. These bundled commands work with the desktop configuration.

To use the bundled CLI in a terminal, choose **Settings → General → Terminal command → Install 'oah' CLI to PATH**.
Open a new terminal and run `oah --version`. If Settings shows a verified CLI location and asks for a manual step,
add that location's parent folder to PATH in your shell's startup file, then open a new terminal.

If **Project rules** reports OAH 0.4 settings, review the upgrade notice and choose
**Upgrade settings and apply**. This keeps the original settings in `.oah/config.toml.v0.4.bak` and syncs
the rules. From the bundled CLI, `oah sections show --json` shows the upgrade warning and `config_sha256`.
Use that fingerprint with `oah rules sync --approve-upgrade SHA256`.

### Configure project tools

When you open a folder, OAH prepares the Wiki and then the Impact Map on your computer. It adds missing standard
Wiki files and reuses existing notes and a current map. Folder choices, settings upgrades and copies wait for your
review. Select the status beside the project name to open the preparation result and see what is ready.

Use **Wiki** or **Impact Map** beside the project name to open that view directly.

[![OAH Desktop preparation result showing the Wiki and Impact Map and actions for this project.](docs/assets/desktop-v1.7.11/preparation-en.jpg)](docs/assets/desktop-v1.7.11/preparation-en.jpg)

- **Project Wiki.** Open **Wiki Setup & Search**, or **Search the Wiki** once the wiki step is complete, to choose a
  Markdown folder, review a setup or create a wiki. Use the
  text search in that panel to find notes. To search by meaning, commit your notes to Git and install gbrain.
  Start Ollama and run `ollama pull bge-m3:latest` for a new project, or pull the model set in the project's
  settings. Existing BGE-M3 and Qwen3 indexes keep using their model when the project model is blank. To switch models,
  select the desired model in the project settings and rebuild the index. In **Local Wiki Index**,
  select **Check Tools**, then **Build Index**. Set a custom gbrain path or Ollama port in **Local Tools Setup** if needed.
- **Import existing documents.** Open **Wiki → Import existing documents**. Select the documents to include,
  then start integration with a signed-in Claude Code installation. The result shows how many notes were saved or reused and
  how many documents were found but left out. Expand **Show note paths** to see what was written. OAH keeps the
  original documents intact.

  [![Wiki import result in OAH Desktop with one saved note, one reused note and the documents left out of the selection.](docs/assets/desktop-v1.7.11/wiki-import-en.jpg)](docs/assets/desktop-v1.7.11/wiki-import-en.jpg)
- **Wiki graph.** Open **Wiki Graph** from the project header to explore how your project notes link to each other, search across notes, and inspect the evidence behind each connection.

  [![Wiki Graph in OAH Desktop showing linked project notes and relationship evidence.](docs/assets/desktop-v1.7.16/wiki-graph-en.jpg)](docs/assets/desktop-v1.7.16/wiki-graph-en.jpg)
- **Impact Map & Database map.** Preparation builds or refreshes the Impact Map once the worktree has its first commit. A plain folder has no
  Impact Map. When the checkout changes, use **Refresh Impact Map**. Open **Database Map** from the project header to inspect SQL tables, routines, grants, and triggers visually. If you have an existing Graphify file, the optional **Check Graphify** action checks
  whether it matches this checkout. Run native `oah impact` on macOS, Linux, or Windows to query affected files, DB objects, and checks.
  To find who calls a TypeScript function at a specific Git revision, use the [direct call query](docs/commands.md#find-direct-typescript-calls).

  [![Database Map in OAH Desktop showing SQL tables, routines, relationships and connection evidence.](docs/assets/desktop-v1.7.16/db-map-en.jpg)](docs/assets/desktop-v1.7.16/db-map-en.jpg)
- **Jev.** Use **Settings → Jev** to save your API key, check the connection and configure automatic use on this
  device. Use **Project Settings → Jev** to edit the project's configuration and review its approved features.
  [Key and approval settings](docs/keys.md#a-key-alone-never-turns-the-re-ranker-on)
- **Gemini.** Connect the device under **Settings → Gemini connection**. Use **Project Settings → Gemini worker
  access** to allow or revoke access for agents OAH starts in the open project.

### See sessions, impact and verification

In **Working**, choose a session to see the lease, the paths it covers, any overlap with another session and
the first- and second-order impact. Open **Session details** or **Evidence for this session** for the record.

[![Working in OAH Desktop with changed files at left, direct impact in the middle and one more link at right. An orange connection marks another session.](docs/assets/desktop-v1.7.11/working-en.jpg)](docs/assets/desktop-v1.7.11/working-en.jpg)

In **Verification**, switch between **By gate**, **By session** and **Failures**. Open **Evidence** to see
the recorded result and its ledger. A gate counts as passed when it has recorded passing evidence.
Automatic lease and gate tracking works natively with the bundled `oah` CLI and approved gate tooling.

[![Verification in OAH Desktop with a progress bar, gate groups by ledger, session badges and links to recorded evidence.](docs/assets/desktop-v1.7.11/verification-en.jpg)](docs/assets/desktop-v1.7.11/verification-en.jpg)

### Find, install and update skills in Desktop

1. **Find a skill folder.** Browse the [OAH toolkit catalog](docs/toolkit.md) for repositories and licenses, or find
   a GitHub folder containing `SKILL.md`. In **Find Skills & Plugins** under **Skills**, paste `dietrichgebert/ponytail/skills/ponytail` into
   **GitHub skill folder or link** to try Ponytail (MIT). You can also paste a GitHub link to a repository, a skill
   folder or its `SKILL.md`. A repository link lists the skill folders at the default branch's current commit, and you
   choose one when there are several. A repository with a recognized plugin manifest also offers agent-specific plugin choices.
   When you type a folder, use `owner/repo/folder` with the full folder path.
2. **Review and install.** Select **Review** to see the source pinned to a commit, the license and the review decision.
   To install an eligible skill, choose a place. **This project only** needs an open project, and **Your user skills
   (all projects)** works without one. Choose an installed, compatible agent and check the destination. Claude Code uses
   `.claude/skills/` in the project or `~/.claude/skills/` in your home folder. Codex uses `.agents/skills/` or
   `~/.agents/skills/`, and other agents that read `~/.agents/skills/` can load the skill too. OAH copies only the reviewed
   folder, not the plugin or repository around it. Acknowledge any warnings, then select **Confirm install**.
   [Install a reviewed skill from Explore](docs/skills-and-capabilities.md#install-a-reviewed-skill-from-explore)

   [![Find Skills & Plugins showing the skill source field and discovery results in OAH Desktop.](docs/assets/desktop-v1.7.11/skills-discovery-en.jpg)](docs/assets/desktop-v1.7.11/skills-discovery-en.jpg)
3. **Find installed copies and check for updates.** **Skill Management** shows copies in the open project and your user
   folders, with the agent, scope and path for each copy. Choose an agent to see its own skills and shared skills.
   **Refresh inventory** rereads those folders. For an eligible
   OAH-managed project copy, select **Check for update** to review the upstream revision. When a compatible new
   revision passes review, read the result, acknowledge any warnings and select **Apply update** to confirm.

   [![Skill Management in OAH Desktop showing installed copies and their management controls.](docs/assets/desktop-v1.7.11/skills-installed-en.jpg)](docs/assets/desktop-v1.7.11/skills-installed-en.jpg)

   *Installed with a sample inventory.*

4. **Register or remove an existing skill.** In **Skill Management**, open **Manage…** next to the skill. Use **Register Git source**
   to review a GitHub folder or `SKILL.md` link. A Claude Code or Codex project copy that matches the reviewed files
   can use **Check for update**. Use **Remove…** to check the folder and its agents before moving it to a recovery location.

In **Skill Management**, **Manage skills with the CLI** lists the matching native `oah` CLI commands.
The bundled native CLI lists local skill folders with `oah skills list`. Use `--json` to include
`compatible_agents` when other agents use a location. See [Installed skill management](docs/skills-and-capabilities.md#manage-a-skill-already-installed-on-your-computer).

For search by technology and toolkit management, use the [native `oah` CLI](#inspect-and-choose-skills-in-the-cli).

## What's new in v1.9.0

> [!TIP]
> **OAH v1.9.0 ships a Built-in Auto-Starting Supervisor and Engine/Multiplexer-Neutral Orchestration.** Run multi-agent or single-agent workflows cleanly with **any single logged-in agent** across **Orca, tmux, VS Code, Cursor, or standalone CLI** — no multiplexer lock-in required.

| Area | What changed in v1.9.0 |
|---|---|
| **Built-in Auto-Starting Supervisor** | OAH Desktop and `oah` CLI automatically launch and keep a local supervisor alive for live run state, heartbeat tracking, worker recovery, and structured coordination without manual daemon setup. |
| **`oah mcp serve`** | Exposes the 6 canonical OAH Supervisor tools (`oah_worker_spawn`, `oah_worker_status`, `oah_worker_watch`, `oah_lease_status`, `oah_rule_bundle`, `oah_evidence_check`) — plus SHA-256-pinned rule bundle hints and live watchdog notifications — over standard stdio MCP so any MCP-capable client or IDE agent can drive OAH directly. |
| **`oah checkin`** | Lightweight CLI check-in command lets active agents register status, report progress, and receive supervisor directives from any terminal or hook. |
| **Engine & Multiplexer-Neutral Orchestration** | Works with any single logged-in agent (Claude Code, Codex, Antigravity, Gemini CLI, OpenCode, or others) across Orca, tmux, VS Code, Cursor, or a standalone CLI terminal. |

## What's new in v1.8.0

> [!TIP]
> **v1.8.0 is 100% Pure Rust — zero Python runtime required.** Install OAH Desktop or build `oah-cli` once and run every native workflow command across macOS, Linux, and Windows.

| Area | What changed in v1.8.0 |
|---|---|
| **Pure Rust CLI & Desktop** | Completed the full transition across `oah-core`, `oah-cli`, and `oah-desktop`. Removed `src/oah/`, `pyproject.toml`, and `source_compat`; embedded templates now live in `crates/oah-core/templates/`. |
| **All-platform native `oah impact`** | Impact Map builds, incremental refreshes, and affected-file / DB / call-site queries run natively in Rust on macOS, Linux, and Windows. |
| **Auto effort cap at `high`** | Automatic difficulty-based reasoning effort is capped at `high` for predictable latency and cost while preserving explicit user overrides. |
| **`context-mode` Option A stdio MCP** | Native `oah context-mode` setup registers the stdio MCP server so large logs and test runs stay indexed outside the agent context window. |
| **Wiki Graph & Database Map** | Inspect linked notes in **Wiki Graph** and SQL tables, routines, grants, and triggers in **Database Map** directly from the Desktop header. |

## Layered search vs. plain grep

Plain `grep` and full-repository reads burn context tokens on false positives while missing semantic decisions, cross-file call chains, and downstream SQL dependencies. OAH combines two three-layer lookup pipelines so agents read only the exact notes, callers, and checks that matter.

### 1. Wiki layered search (`gbrain` → `Graphify` → curated wiki rollover)

[![Three-layer wiki search depth graph: gbrain semantic vector grids at the bottom, Graphify knowledge graph links in the middle, and curated wiki notes highlighted at the top.](docs/assets/desktop-v1.8.0/wiki-search-depth-graph.jpg)](docs/assets/desktop-v1.8.0/wiki-search-depth-graph.jpg)

| Layer | Role | Advantage over plain grep / full-repo read |
|---|---|---|
| **1. `gbrain` semantic recall** | Local embedding search (`bge-m3:latest`) over committed notes | Finds prior decisions by meaning even when wording or file names changed. |
| **2. `Graphify` knowledge graph** | Traverses explicit note links, communities, and shortest paths | Surfaces connected constraints and multi-hop architecture rationale without opening unrelated docs. |
| **3. Curated wiki rollover** | Reads only the cited primary Markdown notes (`index.md`, `log.md`, decisions) | Keeps ground truth compact across sessions so agents never re-read stale chat logs. |

### 2. Code & DB Impact Map search (affected files → TS call sites → DB impact map)

[![Three-layer code and database impact depth graph: a changed source module at the top, TypeScript direct call sites in the middle, and downstream SQL tables, routines, and triggers at the bottom.](docs/assets/desktop-v1.8.0/code-impact-depth-graph.jpg)](docs/assets/desktop-v1.8.0/code-impact-depth-graph.jpg)

| Layer | Role | Advantage over plain grep / full-repo read |
|---|---|---|
| **1. Affected files & gates (`oah impact`)** | Maps changed paths to `pin`, `exec`, `link`, and `mention` dependents | Tells you the exact tests, workflows, and gate checks to re-run instead of running everything blindly. |
| **2. TypeScript direct call sites (`--call-sites`)** | Compiler-backed call-site lookup at an exact Git revision | Separates real calls to a symbol from comments, strings, and same-named methods. |
| **3. DB impact map (`db_table:` / `db_routine:`)** | Traces SQL tables, routines, grants, and triggers across migrations and code | Catches downstream schema, RLS, and stored-procedure callers that text search misses. |

<a name="release-history"></a>
<a name="desktop-workflow-in-v1711"></a>

[Earlier release highlights](docs/release-history.md) · [Upcoming updates](#upcoming-updates) · [Full release index on GitHub Releases](https://github.com/KenSuh/open-agent-harness/releases)

<details>
<summary>Link to the archived v0.4.0 release notes</summary>

## New in v0.4.0

See the [v0.4.0 release history](docs/release-history.md#new-in-v040) for the original features and the historical `OAH_SKILLS_BUDGET_EXCEEDED` error. See the [current admission rules](docs/skills-and-capabilities.md#ordinary-work-and-managed-admission) for today's behavior.

</details>

## Work with the CLI

### Source CLI

Install the bundled native Rust `oah` CLI directly from OAH Desktop (**Settings → General → Terminal command → Install 'oah' CLI to PATH**), or build from source with Rust (`cargo build --release -p oah-cli`). Only Git 2.31 or later is required at runtime — no Python runtime is needed.

- **macOS:** Download [install.sh](https://github.com/KenSuh/open-agent-harness/releases/download/v1.9.0/install.sh) or build from the [v1.9.0 release](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.9.0). [macOS CLI guide](docs/install-macos.md)
- **Windows:** Download [install.ps1](https://github.com/KenSuh/open-agent-harness/releases/download/v1.9.0/install.ps1) or build from the [v1.9.0 release](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.9.0). [Windows CLI guide](docs/install-windows.md)
- **Linux (`x86_64`):** Download the standalone CLI `.tar.gz` or Desktop `.AppImage` / `.deb` from GitHub Releases, or build from source. [Linux install guide](docs/install-linux.md)

Then open a new terminal and check the version.

```console
$ oah --version
oah 1.9.0
```

### Alternative: initialize a separate project with the source CLI

Use a separate working copy for this walkthrough. Source CLI commands `oah init` and `oah rules sync` can
replace the managed `AGENTS.md` block. In a Git repository with a remote, run `oah init` after installing
the source CLI. Review and confirm the setup plan, then commit the project files it creates. Open your AI
in that project and ask in plain words.

- “Build login with oah.”
- “Is the review done? Did all the gates pass?”
- “Land this version.” Say this after inspecting the result and the checks.

[Source CLI first-task walkthrough](examples/hello-oah/README.md).
[Setup details](docs/how-it-works.md#first-run) explain the plan and the generated files.

### Inspect and choose skills in the CLI

Run these commands with the native [`oah` CLI](#source-cli) from a Git project folder. Start with a built-in catalog search by technology, which needs no design.

```sh
oah skills find --tech database=postgresql --provider seed
oah skills review --seed S1
oah skills read --review REVIEW_ID
```

The seed search lists `S1` for `supabase-postgres-best-practices`. Use the ID printed by `review` in place of
`REVIEW_ID` to read the reviewed text. A review records the source commit and license. For a provider that returns
stored query hits, use `--hit QUERY_ID:N` with the query ID and result index from `find --json`.

For an existing design, search with `oah skills find --design PROJECT/DESIGN --provider seed`. Link a review to a
stage with the `link-skill` operation in `oah design coverage edit PROJECT DESIGN --from EDITS.json`, then run the
`oah design save` command it prints.
[Finding and reviewing skills](docs/skills-and-capabilities.md#finding-and-reviewing-skills) · [Design stages](docs/skills-and-capabilities.md#the-nine-design-stages)

For a project install, choose a bundled or linked entry by name from `oah skills list`. Preview the bundled
`ponytail` entry for Codex, then run the install without `--dry-run` to apply it.

```sh
oah skills list
oah skills install ponytail --project --target codex --dry-run
oah skills install ponytail --project --target codex
```

Use `oah skills update --project --check` to check for updates and `oah skills update --project` to apply updates
to OAH toolkit copies tracked in that project. The install targets are `claude`, `codex` and `both`. [Toolkit commands](docs/toolkit.md#commands)

v1.7.0 ships with no qualified host profile for managed worker delivery. `oah skills find --task` needs
that profile to create the needs file used by `oah skills select --needs FILE --review REVIEW_ID`.
[Managed delivery requirements](docs/skills-and-capabilities.md#required-managed-delivery)

## Purpose: a harness that keeps adapting

A **harness** is the tools, rules and records that guide a coding agent. OAH lets you share those rules with
the agents you use in each Git project. Update the assignments and skills as your team or tools change.

### Choose an agent for each role

In **Team Workflow**, set the agents that handle planning, implementation, review and fixes. OAH saves
the assignments in `.oah/config.toml` and syncs the managed rules in `AGENTS.md`. Each agent uses its own
tool to work through the stage you assigned.

<a id="use-it-with-any-ai-setup"></a>

### Supported agents and commands

The desktop app offers **Claude Code, Codex, Gemini CLI, Copilot CLI, OpenCode and Antigravity** as workflow
choices. **Agents** also lists Cursor for skills and rules. Choose from the tools available on your machine.

The native Rust CLI handles `init`, `doctor`, `sections`, `rules`, `impact`, `wiki`, `context-mode`, `bridge`, design tasks, leases and finish, gates, packets, and skill and source management directly with no Python runtime. Use other assigned agents in their own tools.

## What oah does for you

The Desktop project tools and the native Rust `oah` CLI help you trace which files, checks and decisions a change affects.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/features-dark.svg">
  <img src="docs/assets/features-light.svg" alt="The impact map, path-reserving leases and optional TypeSafe Jev judgement support build and review. You choose agents by stage. Gates and the wiki keep evidence and decisions. You answer when the loop pauses and confirm before landing." width="100%">
</picture>

- **[Impact map](docs/concepts.md#the-impact-map).** When your AI changes a file, the impact map shows related code,
  documents and the checks to rerun, so a small edit is easier to follow through.
- **[Project wiki](docs/concepts.md#the-project-wiki).** Your AI keeps the task history, decisions and reasons
  beside the code. The next session has a record to read instead of making you explain everything again.
- **[Leases](docs/concepts.md#leases).** A lease reserves the paths a task changes, and an overlapping lease
  is refused. Each task has a clear scope, and its changes are checked against that scope when it finishes.
- **[Gates](docs/concepts.md#gates).** Your AI turns “done” into checks with recorded results.
  You can ask what passed and see the evidence.
- **[Build and review](docs/concepts.md#the-review-loop-and-corrections).** Agents assigned to build, review and
  fix carry the work through. A repeated problem or a design choice pauses the loop for your answer.
- **[TypeSafe Jev](docs/how-it-works.md#jev-the-optional-judge).** The recommended, optional judge re-orders
  chosen skills and judges difficulty so its tier can pick the model, subject to confidence and minimum-level
  rules. Without a key, the rules decide.

## How it works

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/how-it-works-v1-dark.svg">
  <img src="docs/assets/how-it-works-v1-light.svg" alt="Describe a change. The installed rules guide intent, scope, leases and impact checks. Assigned agents build, review and fix. Gates record checks and the wiki keeps decisions. You answer when a decision is needed and confirm landing. Jev is optional. Guided design uses your chosen agent and the Python source CLI." width="100%">
</picture>

In the full source CLI workflow, the rules installed by `oah init` and each command’s next-step message guide the agent
through recording your goal and scope, reserving paths, choosing the model and skills, and checking the impact
map between review rounds. If you enable Jev, it can judge difficulty and rank chosen skills.
The agent assigned to build implements the change. Gates record the checks and the wiki keeps the reasons.
The reviewer checks the change and the agent assigned to fixes addresses the findings. The loop can stop for
your answer when a problem repeats or a design decision is needed. A round limit is optional.

Ask “Is the review done?” or “Did all the gates pass?” Inspect the result and confirm before it lands in your
project's main branch. The [CLI walkthrough](docs/how-it-works.md) shows the underlying commands.
Start or resume a [guided design conversation](docs/skills-and-capabilities.md#guided-design) in your chosen agent
with the native `oah` CLI.

## Roadmap

Plans can change as the tools change. See the [project plan](docs/PLAN.md) and [release history](https://github.com/KenSuh/open-agent-harness/releases).

### Guided design

[Guided design](docs/skills-and-capabilities.md#guided-design)

### Upcoming updates

<a name="planned-work"></a>

#### Pure Rust architecture (completed in v1.8.0)

As of v1.8.0, OAH CLI (`oah-cli`), core library (`oah-core`), and OAH Desktop (`oah-desktop`) are 100% Pure Rust. The legacy `src/oah/` Python package, `pyproject.toml`, and `source_compat` Python relay have been removed, and templates live directly under `crates/oah-core/templates/`.

<details>
<summary>Migration steps and open decisions</summary>

1. **Record current behavior.** Review and pin the migration and review tools to full commit SHAs. Inventory Python dependencies and tests, and map the CLI entry point and Python fallback onto `oah-cli`. Use isolated synthetic fixtures, a controlled clock where supported, and secret scans. Record stdout, stderr, exit codes, and filesystem side effects. Keep `.oah/config.toml`, packet and lease records, error codes, and commit trailers compatible. [rust-anything](https://github.com/erkamyaman/rust-anything/tree/f30047fe935e2aabc672bab1b582740322364b7c) · [BeautifulRust](https://github.com/morganlinton/BeautifulRust)
2. **Port one command family at a time.** Verify configuration handling in `oah-core` and the native `doctor`, `sections`, and `rules` commands. Fill the gaps in `skills` and unify how the bundled `oah` is installed on `PATH`. Wire each group into the CLI, replay recorded behavior, and require 100% agreement on those cases. Check formatting, Clippy, stubs, and unsafe Rust usage. Test terminal interaction, worktree operations, and adapters directly, and require independent Rust review.
3. **Migrate the core workflow in order.** Move leases and scope, intent and packets, Impact Map, Evidence Gates, Review and `oah land --check`, then Wiki. Check for drift from Python behavior along the way. Publish local state atomically and have Tauri watch the files so CLI activity appears live in Desktop and `NEEDS_DECISION` can trigger an OS notification. Keep external AI and search tools behind adapters.
4. **Prove the cutover before removing Python.** Once command behavior and side effects match and no commands use the fallback, verify clean installs on Apple silicon macOS and Windows 11 x64. Install the bundled `oah` on `PATH` and run native `doctor`, `gates check`, and `land --check` on systems without Python or `uv`. Check installer and updater safety, macOS signing and notarization, Windows executable locks, and detection of older Python CLI entries on `PATH`.

The design review will decide how Cargo exposes the CLI entry point, whether to use system Git or read-only `gix`, which Rust coding and error rules OAH will follow, whether local state uses JSON/JSONL or SQLite WAL, and the first migration packet's scope and lease boundaries.

</details>

Open proposals cover project-specific stack suggestions, refreshing registered sources when work resumes,
and tracking which task instructions, reviews and wiki records are affected when an accepted design changes.
Other proposals cover managed skill delivery on qualified hosts and tracing repeated review findings to their
cause. See the project plan for scope and prerequisites.

## Documentation

| Page | What it covers |
|---|---|
| [How it works](docs/how-it-works.md) | How the parts fit, the full loop, checks, requirements and setup details. |
| [Commands](docs/commands.md) | Find a command and understand its result. |
| [Worked example](examples/hello-oah/README.md) | One task through the whole loop, step by step. |
| [Concepts](docs/concepts.md) | Leases, packets and intent, difficulty, skills, impact map, wiki, designs, gates, review, landing, updates, toolkit, scratch folders, CI and companion apps. |
| [Design sources](docs/design-sources.md) | Following a design's libraries and documents, snapshots, licenses and daily checks. |
| [Skills and capabilities](docs/skills-and-capabilities.md) | The nine design stages, finding and reviewing skills, native subagents, tool routes and managed delivery limits. |
| [Troubleshooting](docs/troubleshooting.md) | The common `OAH_*` refusals, what they mean and what to run next. |
| [Keys](docs/keys.md) | Where each optional key lives, and what is off without it. |
| [Upgrade](docs/upgrade.md) | Updating `oah`, your project files, skills, MCP templates and models, and what changes by release. |
| [Install on macOS](docs/install-macos.md), [on Windows](docs/install-windows.md), [on Linux](docs/install-linux.md) | The installers, step by step. |
| [CI starter](docs/ci-starter.md) | `oah ci init`, reading CI results and making checks required. |
| [Companion apps](docs/companions.md) | Orca and Aside: what they add and how to set them up. |
| [Toolkit](docs/toolkit.md) | Every bundled or linked skill, MCP template and CLI, with its source and license. |
| [The plan](docs/PLAN.md) | The full design and the reasons behind each rule. |

Every page has a Korean version under [`docs/ko/`](docs/ko/).

## Development

See the [contribution guide](CONTRIBUTING.md).
[Development checks](docs/how-it-works.md#development) covers tests, CI, privacy scans and commit attribution.

## Security

No API key, token, password, cookie, OAuth secret or account identifier may appear in the repository,
its history, releases, issues or CI logs.
[Security rules](docs/how-it-works.md#security) explains key storage, scans and the full policy. Report vulnerabilities privately. [Security policy](SECURITY.md)

## License and third-party notices

`oah` is released under the [MIT License](LICENSE), copyright open-agent-harness contributors.
Bundled skills under `skills/` carry their upstream texts where their licenses allow it, with their own licenses.
The diagram HTML and SVGs adapt the MIT-licensed diagram-design templates and styles.
[Third-party notices](THIRD_PARTY_NOTICES.md) credits these works and the tools oah runs or links to,
including unlazy, superpowers, graphify, Claude Code and Codex CLI.
