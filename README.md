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

**Download OAH Desktop v1.7.11**

<p>
  <a href="https://github.com/KenSuh/open-agent-harness/releases/download/v1.7.11/OAH_1.7.11_aarch64.dmg"><img src="docs/assets/badge-download-macos.png" width="208" alt="Download OAH for macOS 13 or later on Apple silicon"></a>
  <a href="https://github.com/KenSuh/open-agent-harness/releases/download/v1.7.11/OAH_1.7.11_x64-setup.exe"><img src="docs/assets/badge-download-windows.png" width="208" alt="Download OAH for Windows 11 x64"></a>
</p>

[Set up your first project](#desktop-app-path-set-up-your-team) · [Install the desktop app](#desktop-app) · [Project tools](#configure-project-tools) · [Manage skills](#find-install-and-update-skills-in-desktop) · [Manage plugins](#skills-plugins-and-github-trending-in-v171) · [Release notes](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.7.11) · [Checksums](https://github.com/KenSuh/open-agent-harness/releases/download/v1.7.11/SHA256SUMS) · [Source CLI](#source-cli)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/desktop-v1.7.11/start-dark-en.jpg">
  <img src="docs/assets/desktop-v1.7.11/start-en.jpg" alt="OAH Desktop Home with Open Project, three first-setup steps and a card to continue the example bookstore project." width="960">
</picture>

[Follow the first-project guide](#desktop-app-path-set-up-your-team) with OAH Desktop v1.7.11 screenshots of an example workspace.

## Desktop workflow in v1.7.11

- **First setup** leads from a project folder to agent sign-in, a preview of the rule changes and the preparation result. **Next Step** shows the project's current status and the next action.
- **Wiki** shows which imported notes were saved or reused and which documents were left out. **Working** shows which paths each agent session has reserved and the files up to two links away. **Verification** gathers each gate's recorded result and evidence.
- **Jev** can apply a project's approved features automatically on this device. **Antigravity** shows the CLI sign-in result when available. **OpenCode** shows saved provider connections and when a check is needed.
- OAH has a new app icon and illustrated launch and farewell screens. The quit prompt summarizes active sessions and recorded checks when their status is available. [Full v1.7.11 release notes](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.7.11)

<details>
<summary>See launch, quit and farewell</summary>

[![OAH launch screen with the new artwork and progress as it reads agents and restores the example project.](docs/assets/desktop-v1.7.11/launch-en.jpg)](docs/assets/desktop-v1.7.11/launch-en.jpg)
[![OAH quit confirmation showing the example project's work in progress before closing the window.](docs/assets/desktop-v1.7.11/quit-en.jpg)](docs/assets/desktop-v1.7.11/quit-en.jpg)
[![OAH farewell screen with the new app icon and the number of active task markers.](docs/assets/desktop-v1.7.11/farewell-en.jpg)](docs/assets/desktop-v1.7.11/farewell-en.jpg)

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
- Updated the bundled Orca CLI, orchestration, TypeSafe and skill-creator skills and the Matt Pocock, Ponytail and Humanize Korean plugins. The Context7 template uses 4.9.7. See the [toolkit catalog](docs/toolkit.md#bundled-skills-vendored-under-skills).

## One-click project tools in v1.7.7

- **Wiki** next to the project name opens the wiki index. If there is no index yet, OAH opens the existing search or setup view.
- **Impact Map** opens the selected project's explorer. Search for a file, table or routine and load additional relationships as needed.
- The title bar wraps at narrower window widths so the project name and both shortcuts stay visible.

## Desktop updates in v1.7.4

- **Plugin Management** refreshes the selected Claude Code marketplace before updating a plugin and checks the installed revision.
- **Skill Management** lets you review and apply updates to OAH-managed user skills directly from the installed list.

## Background wiki integration and Grilling in v1.7.3

- In **Project Tools → Import existing documents**, select a folder or all results and start integration with a signed-in Claude Code installation. Progress shows the analyzed and saved counts. OAH organizes the documents into linked wiki notes and can use Jev when configured and approved. [Document integration](docs/concepts.md#the-project-wiki)
- **Team Workflow** uses Grilling one question at a time when starting or resuming a project design interview.

## Project preparation and task skills in v1.7.2

- Open a project in Desktop to prepare the wiki first and then build the Impact Map. Project Tools shows the current step and any action it needs. It reuses a wiki and map that are already ready.
- Managed Claude and Codex tasks check fresh skill and plugin state. UI changes can select installed frontend and visual QA skills. The Python source CLI shows local plugin status with `oah capabilities show --engine claude` or `--engine codex`. [Skill selection and use records](docs/skills-and-capabilities.md)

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
- The connection check and CLI explain when the key is missing, the key store is unavailable, or a feature needs approval. [Jev setup and approval](docs/keys.md#a-key-alone-never-turns-the-re-ranker-on)

## Fixes in v1.6.1

- **Windows console pop-ups.** Background agent checks and project commands run without opening extra console windows.
- **Older Git on Windows.** If OAH detects Git below 2.31, it shows the installed and required versions. OAH closes when you dismiss the warning.

[Full v1.6.1 release notes](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.6.1)

## Install

### Desktop app

The DMG supports Apple silicon Macs running macOS 13 or later. The NSIS installer supports Windows 11 x64.
Get the installer and `SHA256SUMS` from the [v1.7.11 downloads](#open-agent-harness-oah). Check the downloaded
file with `shasum -a 256` on macOS or `Get-FileHash -Algorithm SHA256` in PowerShell. Open it only after the
digest matches the corresponding entry.

- **macOS.** Open the DMG and drag OAH into Applications. macOS may warn on the first launch because the
  app uses an ad hoc signature and has no Apple notarization. Follow Apple's instructions after verifying
  the file. [Apple’s guide to opening apps](https://support.apple.com/en-us/102445)
- **Windows.** Run the installer. The installer is unsigned, so Microsoft Defender SmartScreen may warn and
  your organization’s policy may restrict installation.

Already using OAH? Choose **Check for app updates** in the lower-left sidebar. When an update is available,
choose **Install and restart**. OAH verifies the release signature before installing. For versions before
v1.2.0, use the current installer.

[Open your first project in OAH Desktop](#desktop-app-path-set-up-your-team)

## First run

### Desktop app path: set up your team

Have [Git 2.31 or later](https://git-scm.com/downloads) on your PATH and a local checkout of a Git repository.
Run `git --version` in a terminal to check your installation.
On Windows, if OAH detects an older Git version, it shows the installed and required versions before closing.
Update Git for Windows and reopen OAH.

Use **Settings → App language** to choose English, Korean, or the system language. OAH remembers your choice.

1. **Open a project.** On **Home**, choose **Open Project…** and pick a local Git worktree. To reopen a recent
   worktree, choose **Continue This Project** or expand **Remembered projects**.
2. **Check agents and sign-in.** **First setup** shows the agents assigned to this project and what needs attention.
   Use **Details** for sign-in guidance. If an agent is missing, install it and rescan, or change its assignment.
   The **Agents** page shows all eight capabilities and which OAH could verify on this computer. From the
   **OpenCode** card you can check saved provider connections and the default model when available. This check
   may start OpenCode's background service.

   [![First setup in OAH Desktop showing the assigned agents, their login status and setup actions.](docs/assets/desktop-v1.7.11/first-setup-en.jpg)](docs/assets/desktop-v1.7.11/first-setup-en.jpg)

3. **Review the project rules.** Choose **Next: Project Rules**. Review the files OAH would write and the stage
   assignments, then choose **Apply Rules** or **Later**. Review the worktree changes before committing them.
   If `GEMINI.md` is missing after you install Gemini CLI, rescan agents and review the rules again.
4. **See what is ready.** **Preparation result** lists the Wiki and Impact Map outcomes. Choose **See Next Step**
   to return to that project and open the action it needs. Open the project in your implementation agent's own
   tool to try a small change, then review the diff with your assigned reviewer.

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
- **Impact Map.** Preparation builds or refreshes it once the worktree has its first commit. A plain folder has no
  Impact Map. When the checkout changes, use **Refresh Impact Map**. If you have an existing Graphify file, the optional **Check Graphify** action checks
  whether it matches this checkout. Use `oah impact` in the Python source CLI to query affected files and checks.
  To find who calls a TypeScript function at a specific Git revision, use the [direct call query](docs/commands.md#find-direct-typescript-calls).
- **Jev.** Save your API key under **Settings → Jev API key** and choose **Check connection**. The key is stored
  in macOS Keychain or Windows Credential Manager. In **Settings → Use Jev automatically**, turn on the device
  preference and review the features approved for the open project. Approved features are available when you open
  that project when the key has been verified. Each project's feature approvals and opt-out setting apply.
  [Key and approval settings](docs/keys.md#a-key-alone-never-turns-the-re-ranker-on)

### See sessions, impact and verification

In **Working**, choose a session to see the lease, the paths it covers, any overlap with another session and
the first- and second-order impact. Open **Session details** or **Evidence for this session** for the record.

[![Working in OAH Desktop with changed files at left, direct impact in the middle and one more link at right. An orange connection marks another session.](docs/assets/desktop-v1.7.11/working-en.jpg)](docs/assets/desktop-v1.7.11/working-en.jpg)

In **Verification**, switch between **By gate**, **By session** and **Failures**. Open **Evidence** to see
the recorded result and its ledger. A gate counts as passed when it has recorded passing evidence.
Automatic lease and gate tracking requires the Python source CLI and approved gate tooling.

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

In **Skill Management**, **Manage skills with the source CLI** lists the matching Python source CLI commands.
The bundled native CLI lists local skill folders with `oah skills list`. Use `--json` to include
`compatible_agents` when other agents use a location. See [Installed skill management](docs/skills-and-capabilities.md#manage-a-skill-already-installed-on-your-computer).

For search by technology and toolkit management, use the [Python source CLI](#inspect-and-choose-skills-in-the-cli).

## Work with the source CLI

### Source CLI

Use the source CLI for project setup, skills and the full task loop. It needs Git and Python 3.11 or later.
The installers check prerequisites and ask before installing missing tools.

- **macOS.** Download [install.sh](https://github.com/KenSuh/open-agent-harness/releases/download/v1.7.11/install.sh), verify it against `SHA256SUMS`, then run `bash ./install.sh` from its folder. [macOS CLI guide](docs/install-macos.md)
- **Windows.** Download [install.ps1](https://github.com/KenSuh/open-agent-harness/releases/download/v1.7.11/install.ps1), verify it against `SHA256SUMS`, then run `powershell -ExecutionPolicy Bypass -File .\install.ps1` from its folder. [Windows CLI guide](docs/install-windows.md)

You can also verify and unpack the [macOS source archive](https://github.com/KenSuh/open-agent-harness/releases/download/v1.7.11/open-agent-harness-v1.7.11.tar.gz)
or [Windows source archive](https://github.com/KenSuh/open-agent-harness/releases/download/v1.7.11/open-agent-harness-v1.7.11.zip),
then run the corresponding installer under `install/`. Add `--dry-run` (`-DryRun` on Windows) to preview the steps.

Then open a new terminal and check the version.

```console
$ oah --version
oah 1.7.11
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

Use the full [Python source CLI](#source-cli) for these commands. Desktop ships its own helper. Run the commands
from a Git project folder. Start with a built-in catalog search by technology, which needs no design.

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

The Desktop helper provides `doctor`, `sections show`, `rules check` and `rules sync`. The Python source CLI
reads the build, review and fix assignments. Its `oah call` command directly launches Claude Code and Codex CLI.
Use other assigned agents in their own tools. The source CLI's `oah review` uses Codex, and automatic
`oah fix` requires Codex as the fix agent.

## What oah does for you

The project tools and the full Python source CLI help you trace which files, checks and decisions a change affects.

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
with the Python source CLI.

## Release history

<details>
<summary>v0.4.0 release details</summary>

## New in v0.4.0

The [v0.4.0 release](https://github.com/KenSuh/open-agent-harness/releases/tag/v0.4.0) introduced the features
below before the v1.0.0 desktop app. [Upgrade notes for v0.4.0](docs/upgrade.md#7-from-030-to-040)

- **Designs you keep.** `oah design` introduced numbered design revisions and acceptance records in the project
  wiki. `oah packet new --design` bound each task to an accepted revision and taught the task loop to check that
  binding. [Designs](docs/concepts.md#designs)
- **Sources you can check.** `oah sources` added verified snapshots of public design sources with version and
  license evidence, and checks when upstream moves. [Design sources](docs/design-sources.md)
- **Nine design stages and reviewed skills.** `oah design coverage` showed open checks and what needed a
  re-check. The release added `oah skills find --design`, pinned skill reviews and selections linked to a design
  or a task.
- **Native subagents and tool routes.** `oah call ... --launcher native` introduced checked briefs the lead could
  hand to a native subagent. The `oah capabilities` commands added inspection, tool routing and relay records.
  Managed delivery and `oah skills find --task` required a qualified host profile. The release shipped without
  one, so those operations stopped with `OAH_SKILLS_BUDGET_EXCEEDED(target-capacity-unknown)` before sending
  anything. [Ordinary-work admission](docs/skills-and-capabilities.md#ordinary-work-and-managed-admission)
- **Safer reviews, Jev calls and landing.** v0.4.0 added Codex version pinning, a cooldown after repeated Jev
  errors and an exact-HEAD CI check for deferred gates. It also moved temporary review and evaluation files
  under a private scratch directory. [Scratch folders](docs/concepts.md#scratch-folders)

</details>

## Roadmap

Plans can change as the tools change. See the [project plan](docs/PLAN.md) and [release history](https://github.com/KenSuh/open-agent-harness/releases).

### Guided design

[Guided design](docs/skills-and-capabilities.md#guided-design)

### Planned work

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
| [Install on macOS](docs/install-macos.md), [on Windows](docs/install-windows.md) | The installers, step by step. |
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
