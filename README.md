<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/banner-dark.svg">
    <img src="docs/assets/banner-light.svg" alt="Open Agent Harness. Stop babysitting AI agents. Rules, file leases, and verification gates enforced automatically. OAH Desktop for macOS, Windows, and Linux." width="100%">
  </picture>
</p>

<p align="center">
  <a href="https://oah.rodeo/"><img src="docs/assets/badge-website.svg" alt="Website: oah.rodeo"></a>
  <a href="https://github.com/KenSuh/open-agent-harness/actions/workflows/ci.yml"><img src="https://github.com/KenSuh/open-agent-harness/actions/workflows/ci.yml/badge.svg?event=pull_request" alt="CI status"></a>
  <a href="LICENSE"><img src="docs/assets/badge-license.svg" alt="License: MIT"></a>
  <img src="docs/assets/badge-macos.svg" alt="macOS 13+">
  <img src="docs/assets/badge-windows.svg" alt="Windows 11, native">
  <img src="docs/assets/badge-linux.svg" alt="Linux x86_64">
</p>

<p align="center"><strong>English</strong> · <a href="README.ko.md">한국어</a></p>

# open-agent-harness (`oah`)

**`v1.9.10` · `100% Pure Rust` · `macOS / Windows / Linux`** — **Stop babysitting AI agents.** No more watching every worker or checking every diff — OAH locks down rules, path-reserving leases, deterministic impact maps, and evidence gates with an auto-starting 0-token local Rust Supervisor. Works with **any signed-in agent** across **Orca, tmux, VS Code, Cursor, or standalone terminals**.

<p>
  <a href="https://github.com/KenSuh/open-agent-harness/releases/download/v1.9.10/OAH_1.9.10_aarch64.dmg"><img src="docs/assets/badge-download-macos.png" width="208" alt="Download OAH for macOS 13 or later on Apple silicon"></a>
  <a href="https://github.com/KenSuh/open-agent-harness/releases/download/v1.9.10/OAH_1.9.10_x64-setup.exe"><img src="docs/assets/badge-download-windows.png" width="208" alt="Download OAH for Windows 11 x64"></a>
  <a href="https://github.com/KenSuh/open-agent-harness/releases/download/v1.9.10/OAH_1.9.10_amd64.AppImage"><img src="docs/assets/badge-download-linux.png" width="208" alt="Download OAH for Linux x86_64 AppImage"></a>
</p>

[Quick Install](#desktop-app) · [1-Shot Setup Prompt](#desktop-app-path-set-up-your-team) · [Auto-Supervisor](#how-auto-supervisor-works) · [Save 80% Tokens](#how-oah-saves-up-to-80-tokens--time) · [Workflow Swimlane](#how-it-works) · [Docs](#documentation) · [Release Notes](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.9.10) · [SHA256SUMS](https://github.com/KenSuh/open-agent-harness/releases/download/v1.9.10/SHA256SUMS) · [♡ Sponsor](https://github.com/sponsors/KenSuh)

---

## Quick Install

### Desktop app

Requires [Git 2.31+](https://git-scm.com/downloads) on `PATH` (`git --version`) — **zero Python runtime required**. Verify downloads against [`SHA256SUMS`](https://github.com/KenSuh/open-agent-harness/releases/download/v1.9.10/SHA256SUMS) before opening.

| Platform | Download & Verify | First-Launch & CLI Note |
|---|---|---|
| **macOS** (Apple silicon, 13+) | [`OAH_1.9.10_aarch64.dmg`](https://github.com/KenSuh/open-agent-harness/releases/download/v1.9.10/OAH_1.9.10_aarch64.dmg) · `shasum -a 256` | Drag to **Applications**. Ad hoc signed: allow once in **System Settings → Privacy & Security → Open Anyway**. [macOS guide](docs/install-macos.md) |
| **Windows** (Windows 11 x64) | [`OAH_1.9.10_x64-setup.exe`](https://github.com/KenSuh/open-agent-harness/releases/download/v1.9.10/OAH_1.9.10_x64-setup.exe) · `Get-FileHash -Algorithm SHA256` | Unsigned NSIS installer: after verifying SHA-256, choose **More info → Run anyway** on SmartScreen. [Windows guide](docs/install-windows.md) |
| **Linux** (`x86_64`) | [`OAH_1.9.10_amd64.AppImage`](https://github.com/KenSuh/open-agent-harness/releases/download/v1.9.10/OAH_1.9.10_amd64.AppImage) · [`.deb` / `.tar.gz`](https://github.com/KenSuh/open-agent-harness/releases/tag/v1.9.10) · `sha256sum` | `.deb` installs `/usr/bin/oah`; for `.AppImage` add `~/.oah/bin` to `PATH`, or extract the standalone CLI `.tar.gz`. [Linux guide](docs/install-linux.md) |

- **Terminal CLI:** In OAH Desktop, open **Settings → General → Terminal command → Install 'oah' CLI to PATH** (or build from source with `cargo build --release -p oah-cli`), then verify `oah --version` (`oah 1.9.10`).
- **In-app updates:** Open **Settings → General → Check for app updates → Install and restart** (release signature verified).

---

## First Run & One-Shot Agent Setup

### Desktop app path: set up your team

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/desktop-v1.7.11/start-dark-en.jpg">
  <img src="docs/assets/desktop-v1.7.11/start-en.jpg" alt="OAH Desktop Home with Open Project, three first-setup steps and a card to continue the example bookstore project." width="960">
</picture>

1. **Open your Git project** in OAH Desktop (**Home → Open Project…**), review detected agents under **First setup**, and click **Apply Rules** to sync `AGENTS.md` and `.oah/config.toml`.
2. **Open the same project in any coding agent you use** (Claude Code, Codex, Antigravity, Gemini CLI, Cursor, Copilot, OpenCode, etc.) and paste this one-shot setup prompt:

```text
Read this project's OAH rules and AGENTS.md. Run `oah init` if the project is not initialized, install and configure the OAH starter skills and MCP servers (`oah mcp serve` for direct supervisor control, plus optional `context-mode` Option A with PreToolUse OFF and Aside if missing), and verify `oah supervisor status` — asking for my confirmation before any global install or settings change.
```

3. **Work in plain words:** *"Build login with oah."* → *"Is the review done? Did all the gates pass?"* → *"Land this version."*

---

## How Auto-Supervisor Works

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme-v1.9.0/supervisor-2layer-en-dark.svg">
  <img src="docs/assets/readme-v1.9.0/supervisor-2layer-en-light.svg" alt="Pick any signed-in coding agent as Root; the built-in Pure Rust daemon handles rule injection, leases, and watchdog alerts at zero token cost." width="100%">
</picture>

- **Does the supervisor auto-connect?** Yes. **Path A (CLI & hooks)** auto-connects whenever `oah start`, `oah checkin`, or `oah finish` runs in Orca, tmux, VS Code, Cursor, or any terminal. **Path B (MCP direct control)** exposes 6 canonical tools (`oah_worker_spawn`, `oah_worker_status`, `oah_worker_watch`, `oah_lease_status`, `oah_rule_bundle`, `oah_evidence_check`) plus live alerts via `oah mcp serve` — registered automatically by the one-shot setup prompt above.
- **Can I pick any agent as Root / Supervisor?** Yes. **Layer 2** is a 0-token Pure Rust daemon handling mechanical supervision; **Layer 1** is any signed-in agent you choose (`Claude`, `Codex`, `Antigravity`, `Gemini`, `Cursor`, `Copilot`, `OpenCode`, `Grok`, or custom). Run with a **single signed-in agent** (acts as both Root & Worker) or route build/review/fix across multiple agents with `oah_worker_spawn(engine: "...")`.
- **Zero missed rules or tools:** Every spawned or checked-in worker automatically receives SHA-256 pinned rules, deliverable `SKILL.md` skills, optional MCPs (`context-mode` Option A `PreToolUse` OFF, Aside, Wiki/Impact Map), automatic reasoning cap (`effort <= high`), lease scope checks, and raw-evidence discipline.
- **Event-driven watchdog:** Uses OS/Tokio events (zero polling storms) to detect stalls, exit traps, and lease expiry, pushing structured alerts to Root and OAH Desktop with graceful idle auto-shutdown. Opt out anytime with `--no-supervisor`. ([Full v1.9.0 Supervisor design](docs/design/v1.9.0-auto-supervisor.md))

---

## How OAH Saves Up to 80% Tokens & Time

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme-v1.9.0/search-methods-en-dark.svg">
  <img src="docs/assets/readme-v1.9.0/search-methods-en-light.svg" alt="Replace noisy grep and full-repo reads with OAH's 3-layer wiki and code impact lookup to save up to 80% tokens and time." width="100%">
</picture>

| Pipeline | OAH 3-Layer Lookup | Advantage Over Plain `grep` / Full-Repo Read |
|---|---|---|
| **Project Wiki** | `gbrain` (BM25 + local `bge-m3` vector) → `Graphify` (`path` / `explain`) → Direct read of cited notes | Finds past decisions by meaning even when wording changed, without re-reading stale chat logs. |
| **Code & DB Impact** | `oah impact` (`pin` / `exec` / `link`) → `--call-sites` (compiler TS callers) & `db_table:` / `db_routine:` → Targeted read | Pinpoints exact callers, SQL triggers/RLS, and affected gates so unaffected tests are skipped. |

---

## What OAH Keeps Together

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/features-dark.svg">
  <img src="docs/assets/features-light.svg" alt="The impact map, path-reserving leases and optional TypeSafe Jev judgement support build and review. You choose agents by stage. Gates and the wiki keep evidence and decisions. You answer when the loop pauses and confirm before landing." width="100%">
</picture>

- **[Impact Map](docs/concepts.md#the-impact-map) & [Project Wiki](docs/concepts.md#the-project-wiki)** — Trace affected code, SQL objects, gates, and decision rationale locally in Pure Rust.
- **[Leases](docs/concepts.md#leases) & [Evidence Gates](docs/concepts.md#gates)** — Reserve paths per task, refuse overlaps, and turn "done" into recorded passing evidence.
- **[Build, Review & Fix](docs/concepts.md#the-review-loop-and-corrections) + Pure Rust Local Router & Optional [TypeSafe Jev](docs/how-it-works.md#jev-the-optional-judge)** — Pause for repeated issues or design choices; the built-in `<1ms` 15-dim Pure Rust router selects models & effort across signed-in agents (fail-closed, auto effort capped at `high`), while optional Jev is reserved for skill routing and ImpactMap re-ranking.

---

## How It Works

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/how-it-works-v1-dark.svg">
  <img src="docs/assets/how-it-works-v1-light.svg" alt="Describe a change. The installed rules guide intent, scope, leases and impact checks. Assigned agents build, review and fix. Gates record checks and the wiki keeps decisions. You answer when a decision is needed and confirm landing. Jev is optional. Guided design uses your chosen agent and the Pure Rust oah design CLI." width="100%">
</picture>

### Guided design

[Guided design](docs/skills-and-capabilities.md#guided-design)

### Desktop Visual Inspectors (Wiki Graph & Database Map)

Open **Wiki Graph** and **Database Map** directly from the OAH Desktop project header to inspect note links, SQL tables, routines, grants, triggers, and connection evidence visually.

| Wiki Graph | Database Map |
|---|---|
| [![Wiki Graph in OAH Desktop showing linked project notes and relationship evidence.](docs/assets/desktop-v1.7.16/wiki-graph-en.jpg)](docs/assets/desktop-v1.7.16/wiki-graph-en.jpg) | [![Database Map in OAH Desktop showing SQL tables, routines, relationships and connection evidence.](docs/assets/desktop-v1.7.16/db-map-en.jpg)](docs/assets/desktop-v1.7.16/db-map-en.jpg) |

---

## Documentation

| Guide | What It Covers |
|---|---|
| [v1.9.0 Auto-Supervisor Design](docs/design/v1.9.0-auto-supervisor.md) | 2-layer architecture, `oah mcp serve`, `oah checkin`, watchdog, and local IPC security. |
| [Commands Reference](docs/commands.md) | Native Rust `oah` CLI commands, `--call-sites`, `oah impact`, skills, and supervisor controls. |
| [How It Works](docs/how-it-works.md) · [Worked Example](examples/hello-oah/README.md) | Full workflow loop, requirements, and step-by-step walkthrough. |
| [Concepts](docs/concepts.md) · [Skills & Capabilities](docs/skills-and-capabilities.md) | Leases, packets, effort cap, guided design, skill review, and managed admission rules. |
| [Install: macOS](docs/install-macos.md) · [Windows](docs/install-windows.md) · [Linux](docs/install-linux.md) | Platform-specific Desktop and CLI install steps, PATH setup, and verification. |
| [Troubleshooting](docs/troubleshooting.md) · [Keys](docs/keys.md) · [Upgrade](docs/upgrade.md) | `OAH_*` refusal codes, optional API keys, and version upgrades. |
| [Toolkit](docs/toolkit.md) · [Companions](docs/companions.md) · [CI Starter](docs/ci-starter.md) | Bundled skills, MCP templates, Orca/Aside companions, and `oah ci init`. |
| [Release History](docs/release-history.md) · [Project Plan](docs/PLAN.md) · [oah.rodeo](https://oah.rodeo/) | Past releases, roadmap, and live showcase site. |

Every guide has a Korean twin under [`docs/ko/`](docs/ko/).

<details>
<summary>Archived v0.4.0 release notes link</summary>

## New in v0.4.0

See the [v0.4.0 release history](docs/release-history.md#new-in-v040) for the original features and the historical `OAH_SKILLS_BUDGET_EXCEEDED` error. See the [current admission rules](docs/skills-and-capabilities.md#ordinary-work-and-managed-admission) for today's behavior.

</details>

---

## Development, Security & License

- **Development:** See [CONTRIBUTING.md](CONTRIBUTING.md) and [development checks](docs/how-it-works.md#development) for tests, CI, and privacy scans.
- **Security:** No API key, token, password, cookie, OAuth secret, or account identifier may appear in the repo, history, releases, or logs. See [SECURITY.md](SECURITY.md) and [security rules](docs/how-it-works.md#security).
- **License:** [MIT License](LICENSE), copyright open-agent-harness contributors. Bundled skills under `skills/` keep their upstream licenses; diagrams adapt MIT-licensed diagram-design templates. See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
