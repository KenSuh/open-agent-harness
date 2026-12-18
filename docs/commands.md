# Commands at a glance

[README](../README.md) · [How it works](how-it-works.md) · [한국어](ko/commands.md)

Use this page to find a command. The [worked example](../examples/hello-oah/README.md) puts them in order.
A packet is a written task; a lease claims its files; gates record proof; an impact map lists what a change
affects; the wiki keeps decisions; a tier is a difficulty level; and skills are instructions for the AI.

| Command | What it does |
|---|---|
| `oah init` | Guided setup: tools, sign-ins, project files, the first impact map and `oah mcp serve` registration in detected agent configs (`--no-mcp` skips MCP registration). |
| `oah doctor` | Checks the tools `oah` uses and prints the install command for each missing one. |
| `oah packet new` / `check` / `design` | Creates or checks a task packet (`.oah/tasks/<task>/PACKET.md`); `design` writes the Design section that names the design a task follows. |
| `oah intent show` / `check` | Shows a task's intent, its digest and its binding state. |
| `oah preflight` | Checks the base branch, the working tree and the leases before you start. |
| `oah start`, `renew`, `status`, `finish`, `release`, `log` | Leases: claim paths, extend, list, close with checks, drop, note. |
| `oah recommend` | Picks a tier from the four difficulty axes. |
| `oah models` | Shows, and with `--refresh` re-reads, the model each tier uses. |
| `oah call`, `oah wait` | Launches Claude Code or Codex for one stage and records the run; waits for a background run. `oah call --launcher native` only offers the brief for your own AI's subagent, and `oah call settle` records what it returned (see [Skills and capabilities](skills-and-capabilities.md#native-subagents)). |
| `oah gates` | Writes, lints and checks a task's gate ledger. |
| `oah check` | Portable assertions for gate CHECK lines. |
| `oah wiki` | Keeps the project wiki linked, sourced and tidy. |
| `oah design` | Keeps each product's design: its revisions, which one is accepted, and its pages in the wiki. `oah design task` shows the design a task follows and its state; `oah design carry` records that a change leaves the task unchanged. |
| `oah sources` | Follows the public libraries and documents a design builds on, keeps a verified snapshot of each version and checks a design's material decisions against them. See [Design sources](design-sources.md). |
| `oah impact` | Lists what to re-check when files or database objects change. |
| `oah eval` | Replays real cases with hidden expected answers and reports each variant, with its limits. |
| `oah graph` | Uses the graphify knowledge graph when graphify is installed. |
| `oah review` | Runs one Codex review round and records its receipt; `review summary` prints a block for the pull request. |
| `oah fix` | Has Codex correct the latest review's findings, then binds the committed correction. |
| `oah land` | Checks that the exact reviewed head may land, or lands it after you confirm. |
| `oah rules` | Keeps the shared rules block in `AGENTS.md` in sync. |
| `oah skills` | Lists, installs and updates bundled and linked skills; finds and reviews specialist skills, checks the ones a design links again, selects them for a task's own needs and plans the skill texts a dispatch carries. |
| `oah capabilities` | Shows the child engine's configured tools, plans a task's capability needs and records a lead's relay result. See [Skills and capabilities](skills-and-capabilities.md). |
| `oah hooks` | Installs or removes the opt-in Claude Code and git hooks. |
| `oah ci` | Sets up GitHub Actions checks for your project. |

Every command takes `--help`. Exit codes are `0` done, `1` refused, `2` usage or an `ABORT` verdict from
`oah preflight`, `69` environment and `75` when `oah wait` reaches its timeout with the run still active
(run `oah wait <run-id>` again). Every refusal starts with an `OAH_*` code and says what to run next.

Optional TypeSafe Jev can choose a model and effort among the allowed candidates;
in v0.3.0 it can also judge difficulty. See
[Jev](how-it-works.md#jev-the-optional-judge) for how these judgements work.
[The loop](how-it-works.md#the-loop) explains what each stage guarantees, and
[Troubleshooting](troubleshooting.md) explains refusals.

## Find direct TypeScript calls

From a Git worktree, give the native `oah` CLI the file that defines the function and its name.
The input path is relative to your current directory. The definition can be a function declaration or a
`const` bound to a function or arrow expression.

```sh
oah impact src/format.ts --call-sites format --ref HEAD
```

The query reads a local commit, using `HEAD` by default, and returns the commit SHA, repository-relative paths,
and one-based lines and UTF-16 columns. It follows TypeScript imports, aliases and re-exports. Use `--json`
for structured output and `--top 0` to see all confirmed locations. The default preview lists 40 locations.

Install Node.js and TypeScript 5.9 outside the repository you are analyzing. OAH finds a standard `tsc` installation on
`PATH`. For another trusted installation, pass `--typescript /absolute/path/to/lib/typescript.js`.
The query uses committed source and supporting configuration. It does not fetch or execute project code.

The count covers direct calls in tracked TypeScript, with tracked JavaScript available for import resolution.
Installed dependencies, ignored or uncommitted files, and calls through values passed at runtime are outside its scope.
Read `incomplete` results as confirmed lower bounds. Inspect the diagnostics for missing files, unresolved imports,
compiler errors or snapshot limits. A missing or ambiguous definition has its own status.
