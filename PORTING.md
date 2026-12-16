# Porting OAH to Rust

The baseline is OAH 1.7.13, commit `df7302196630eeb2b2798af5c25956505d221f6a`.
Keep its Python source CLI and its bundled Desktop CLI available under their existing
contracts until each replacement passes its own tests. A matching command name tells us
nothing about which caller, arguments, files or exit codes it supports.

## Ownership and order

| Packet | Owns | Completion evidence |
| --- | --- | --- |
| 0A | This contract, [synthetic inputs and expectations](conformance/v1.7.13/), [runner](tools/conformance/rust_port_phase0.py) and [tests](tests/test_rust_port_phase0.py) | Rebuild both verification routes in scratch. Reproduce Python unit results, original CLI replay and generated front-door replay. |
| 0B | Routing and integration tests in the existing `crates/oah-cli` binary | Replay the same source cases through the actual built `oah`, separately from the generated route. Exercise existing native commands, PATH and recursion failures. |
| 1 | One `oah-core` change at a time, shared by the CLI and Tauri | Config reads first, then doctor, sections, rules check, rules sync and skills. Compare reads before enabling writes. |
| 2 | Workflow and Desktop observation | Scope and leases, intent and packets, Impact Map and Evidence Gates, review and land (start with `land --check`), then Wiki. Close the remaining command and adapter inventory below. |
| Integration | One integrator for workspace manifests and locks, CI, staging, installers and updates | Verify the integrated commit and both clean installations before retiring Python. |

Keep the existing Cargo workspace. Generated `rust/app`, unit scaffolding and recorder
outputs live only in a disposable verification tree. Never link them into the product,
install the generated binary or let it claim PATH. The product entry remains
[crates/oah-cli](crates/oah-cli/src/main.rs), linked to `oah-core` like Tauri.

## Phase 1 evidence

The shared [config reader](crates/oah-core/src/config/mod.rs) passed cross-engine review
at `788629ff8567e111998282b31b0e873f315c1c82`. It preserves source bytes, accepted
wide TOML integers, default conversion and the release's error precedence on the
guarded inputs. The [config fixtures](conformance/v1.7.13/config/) replayed all 59
fixed CLI observations byte for byte with zero native fallback or skips. The
[locked config driver](tools/conformance/rust_port_config.py) passed all 19 upstream
checks, its held-out cases and both raw and decoded recording scans. Mutations
compare successful values, stable error codes and exception categories.

Public `oah doctor` and `oah doctor --json` use the native 1.7.14 tool report.
Exit 1 means a required tool is unusable. Node becomes required when the project
uses Gates. The native report omits the Python interpreter row. Compare parsed
JSON objects because Rust and Python differ in key order, escaping and formatting.
`doctor --agents` gives the Desktop roster and stage-based exit status, including
the existing JSON array when requested. `--use-project-commands` and
`--opencode-details` also select that agent report. The explicit scratch options
check the selected folder or a candidate path. The tool report counts leftovers
without creating the folder.

The [Doctor oracle](crates/oah-cli/tests/doctor_oracle.py) compares the built
binary with a clean 1.7.14 source export at `a02ace8a61a86562eced2d32a093739584f47150`,
using temporary homes and tool stubs. It compares the text and JSON from both
runtimes and checks that each fixture stays unchanged. The native report reads
saved MCP, update, and unpooled-model notices, plus Bridge state. Its text includes
the reviewer digest and Jev breaker.
The [stored selection backend](crates/oah-core/src/stored_models.rs) uses the local
Claude and Codex catalog and the stored or packaged benchmarks to report tier
choices. Doctor also classifies generated Claude tier files and checks whether
the configured SessionStart hook will update a stale file. These checks are
read-only and run offline. The backend exposes per-tier previews for later use by
`models` and `recommend`. CLI registration and the full recommendation admission
path are separate porting work.
Native probes use the [bounded process runner](crates/oah-core/src/app/doctor/tools.rs).
Injected child exits and launch failures are covered. Real launch boundaries,
Windows execution and Desktop UI verification remain open.

### Public skills inventory

`oah skills list [--json]` uses the built-in 1.7.14 toolkit catalog and reads the
bundled receipts, Git common-directory cache and four project/user skill folders.
It needs Git on PATH for the project root and shared state directory. Help and
listing use the native binary, with no Python, agent CLI or project-tools helper.
Desktop keeps its separate installed inventory. CLI consumers of that inventory
can use `oah skills list --installed [--json]` or the user-only `--global` / `--user`.

To show local bundled locations, package the release's `skills/` (including each
`UPSTREAM.json`) alongside the binary or as a sibling of its `bin/` directory.
`OAH_KIT_DIR` points to a kit root containing `skills/` and takes precedence
even if the directory is missing. A binary distributed without those assets
still shows the embedded catalog, including linked installers and MCP pins.

Replay the release comparison offline from a checkout containing the pinned
commit `a02ace8a61a86562eced2d32a093739584f47150`. On Windows, use Git for Windows
and Python 3.11+ for the oracle, with the built native executable.

```powershell
cargo test --locked --offline -j 1 -p oah-cli --test skills list_
py -3 -B crates/oah-cli/tests/skills_list_oracle.py target/debug/oah.exe
```

On macOS, use the same Cargo command and run the oracle with `python3 -B` and
`target/debug/oah`. It runs both CLIs in disposable fixtures and compares exit
status, stdout and stderr. Windows execution is tracked separately.

### Public skills installation

Run `oah skills install NAME` from a Git worktree to copy a toolkit skill into
the project. `--all` selects the default bundles. Opt-in items and linked
installers require their names. Use `--global` or `--user` for the user folders
and `--yes` to consent to writes outside the project in a script.

`oah skills install --starter NAME --global` selects the Desktop starter
installer. Existing single-name user invocations for the four starters also
select that installer. Pass `--toolkit` to use the public toolkit lookup for
those names. The toolkit resolves local sources from the kit cache and
`OAH_KIT_DIR` or the packaged `skills/` directory. When no local source exists,
the native command fetches the catalog's exact commit, validates the selected
files and license, and installs the skill.

Run the isolated comparison with
`python3 -B -X utf8 crates/oah-cli/tests/skills_install_oracle.py target/debug/oah`.
On Windows, use `py -3 -B -X utf8` and `target/debug/oah.exe`.

### Queued Orca worker transport

The source contract is v1.7.14 at `a02ace8a61a86562eced2d32a093739584f47150`.
`oah call --launcher orca` still prepares and queues the run in the source CLI.
On macOS, `oah worker-run` can launch an ordinary Codex review in the existing
leased worktree when the project config names one absolute, regular Mach-O
executable. This form uses read-only Codex permissions and a retained ordinary
worker result. It admits a skill-free preparation, including empty advisory
selection metadata, with an ordinary review reservation and a timeout up to
540 seconds.

The queue writer adds `launcher.worker_authorization` to the existing
`result.json` under the released admission checks. It binds `launch.json`,
`prompt.md`, `lease.json`, `intent-binding.json`, the accepted packet and
Git HEAD, any empty advisory `skills.json`, the project config and executable,
and the task's review reservation and event history. The native runner
rechecks those records, the active lease in `leases.json`, and absence of
managed delivery under the task and state locks. It takes the existing
exclusive `worker.claim`, publishes the dispatch row, and keeps both locks
through contained process creation. The queue case uses the absolute deadline
from the saved timeout for the verification and process run.

Older queue records, new review worktrees, Claude, Codex initial and correction
stages, stage overrides, command shims and prefixes, Windows, and tasks with
managed Design, capability or skill inputs keep the source compatibility
route. That includes task selections, reviewed or installed inline skill
texts, multi-skill bundles, auxiliary inline files, references, plugin
fingerprints and native host offers. v1.7.14 exposes Gemini, Copilot, OpenCode
and Antigravity as configured owners and refuses them at the source runtime
boundary. An authorized run can spend its own reservation after ordinary
round-log entries are appended to its sealed history, subject to the current
round limit. The task binding uses only that task's events. When the sealed
launch still identifies an unclaimed queued run and the worker can safely
update it within its deadline, a verification refusal records its diagnostic
in the run result. A launch whose sealed evidence changes must be prepared again.

Run the offline capture and compatibility fixture with
`cargo build --offline --locked -p oah-cli` and
`python3 -B crates/oah-cli/tests/worker_run_native.py`. The fixture reads the
v1.7.14 commit from the local Git object store for the source comparison.

## Coverage and routing

The [source parser](src/oah/cli.py) discovers 35 commands from 28 `*_cli.py` modules.
It runs on Python 3.11+ with the standard library, package resources and external
adapters. The baseline has 155 `tests/test_*.py` modules using unittest. A source case
below means both the original and the generated forwarding route have been exercised.
Product parity remains open until the corresponding built-binary test passes.

| Entry | Source CLI at the baseline | Desktop CLI at the baseline | Required coverage |
| --- | --- | --- | --- |
| Root, help, version | `oah.cli:main` and `python -m oah`, argparse diagnostics and command groups | clap, native version and help | 0A records `--version`. In 0B compare each parser's no-args, help, usage and unknown-command behavior. |
| `hook` | Resolves installed Python hook modules, passes the remaining arguments and streams through. Unknown names fail with `OAH_HOOK_UNKNOWN` and 2. | Hidden 0.4 compatibility reply prints a warning and returns 0 without running a hook. | 0A records the refusal. In 0B run real installed-hook scenarios against fixtures. Sending a live Python hook to the legacy reply would silently skip it. |
| `hooks` | Install, uninstall and status for Claude and Git hooks | No such command | 0A covers a stop hook's local settings, backup, edit and deletion. Also test Git executable bits, restoration and dry run. |
| `call`, `wait`, `worker-run` | [Orca](src/oah/launchers/orca.py) invokes PATH `oah worker-run <run-id> --stage <stage>` from the worktree. It refuses an overridden state directory. | No runner | Test PATH selection, stage mismatch before claim, one claim, prompt bytes, permissions, terminal exit and cancellation using fake engines. |
| `bridge` | [Python](src/oah/bridge_cli.py) forwards before normal parsing to the absolute Desktop executable under `OAH_HOME/bin`, with missing/self checks, POSIX exec or Windows wait. | Native status, on/off, workers, run, setup and hidden `mcp` and `serve-local` | Keep Bridge native in the dispatcher. Exercise both directions of entry, same-file aliases, missing executable, interruption and child status. A fallback to the forwarding Python route would loop. |
| Config and `doctor` | [Config reads](src/oah/config.py) and Python tool diagnostics, including JSON | Shared app config and native agent probes, opt-in project commands | Check defaults, merge, invalid TOML, types, encoding, precedence, missing helpers, diagnostics and both JSON shapes. |
| `sections show` | No top-level `sections` | Native section display and JSON, including upgrade information | Phase 0 product regression in 0B. Preserve its read-only behavior and test approval fingerprints with synthetic probes. Revisit in Phase 1. |
| `rules check`, `rules sync` | Managed block and Claude import, `--lang`, drift returns 1 | Thin files, JSON and explicit upgrade approval on sync | Check drift without writing. Then compare both write sets, refusals, line endings, user text and repeated sync. |
| `skills` | List, install, update, schedule, find (including hidden `--query`), select, review, candidates, read and plan | Installed inventory and GitHub review | Compare discovery, decisions, consent, destinations and update recovery per operation. |
| `project-tools` | No top-level command. A separate Python runner implements the sidecar protocol. | Native status, plan, apply | Test settings previews and approvals separately from the frozen sidecar's process and schema tests. |

Track the other source commands explicitly. The bootstrap and maintenance group covers
`init`, `update` (including hidden `--after-finish` and `--repo`), `ci` and `preflight`.
The workflow group covers `start`, `renew`, `status`, `finish`, `release`, `log`,
`intent`, `packet`, `impact`, `gates`, `check`, `review`, `fix`, `land`, `wiki`
and `graph`. Keep separate cases for `models`, `recommend`, `capabilities`, `design`,
`sources` and `eval`. Expand every family to its real verbs, aliases, refusal cases,
scheduled callers and output formats before marking it covered.

Also trace `python -m oah.setup`, `oah.setup.companions`, `oah.project_tools_wiki_index`
and [oah-project-tools](src/oah/project_tools_runner.py). The frozen executable has its
own version handshake, Impact Map (including database graph), Jev, wiki-index and
activity actions. Preserve JSON framing, stdin limits, path checks, cancellation,
deadlines and its own exit codes, including 70. Inventory calls to Git, GitHub CLI,
gitleaks, Node/TypeScript, graphify, indexing and search tools, Jev, HTTP providers,
engine CLIs, MCP, Orca, Aside, browser integration, OS scheduling, notifications and
installers. Use synthetic adapters for recordings and separate platform tests for
the real process contracts. Keep optional dependencies optional.

### Gate status and binding inputs

Native `oah gates status` reads the version-1 binding file and compares each
gate against a version-2 input manifest tied to the native executable, Git,
Node, shell and pinned unlazy scripts. Python-authored bindings stay stale even
when a Python compatibility executable is configured. The CLI keeps the
structural report when unlazy or Node is unavailable.

Native status accepts current design evidence and same-basis carry keys for a
verified open lease or finished design record in the selected worktree.
Unresolved design authority leaves the gate stale. Input collection refuses
submodules, non-UTF-8 Git paths, and Git listings beyond the capture limit.
Gate execution and publication of native bindings remain part of the
`gates check` port.

## Rules for each slice

Use these as the initial `rust-anything rules` in the isolated port setup. Add a
reviewed correction there with `rust-anything rules <scratch-repo> --add "<rule>"`
and keep the durable decision here.

1. Choose the route before executing. Check the Python fallback's absolute executable,
   entry point, version and file identity against the dispatcher and aliases. Never
   resolve a second `oah` on PATH. Run the selected route once and propagate its own
   result, including refusals and partial failures. Never retry a write on another route.
2. Preserve raw OS arguments and paths, working directory, stdin, stdout and stderr bytes,
   line endings, JSON order, error codes and per-command statuses including 0, 1, 2, 69
   and 75. Test pipes and terminals, signals, Ctrl-C, cancellation, child trees and
   Windows quoting separately. Preserve file modes, data, unknown fields, config,
   packet and lease formats, and commit trailers such as `Agent-Engine`.
3. Use system Git 2.31+ for reads and writes. Consider read-only `gix` only after
   measuring an actual bottleneck and proving parity for linked worktrees, common
   directories, refs, index states, rename detection and native paths.
4. Keep JSON/JSONL at `<git-common-dir>/oah` or the existing `OAH_STATE_DIR` override
   canonical. Preserve the app's `v1/` namespace. Keep one writer under the existing
   lock, transaction journal, atomic replacement, flush and directory durability
   rules. Preserve event identity, crash recovery and corruption refusals. Test
   [lease publication](src/oah/lease.py) under contention and interruption.
5. Publish per-worktree GUI snapshots atomically under `.oah/state/`. A watcher event
   prompts Desktop to reread a complete snapshot. Ignore partial or stale publications,
   coalesce repeats and alert only on new, unresolved `NEEDS_DECISION` items. Deduplicate
   by stable project, task and decision identity across restarts and clear on resolution.
6. No new domain `unsafe`, reachable input panics, stubs, recording lookups or
   fixture-specific behavior. Require explicit review of OS boundaries, including
   any necessary unsafe code, handles, links, permissions and cleanup on failure.

## Reviewed inputs

Both upstream projects use MIT. Retain their respective copyright and license notices
with redistributed copies. Treat the skill texts as review references. No global setup,
agent configuration or vendored tool source is needed.

[rust-anything 5.3.1](https://github.com/erkamyaman/rust-anything/tree/f30047fe935e2aabc672bab1b582740322364b7c)
is pinned to `f30047fe935e2aabc672bab1b582740322364b7c`. The supplied transport
`rust-anything-f30047fe935e.tar.gz` has SHA-256
`0d1bc96800e50cdd3c8a8a4e9c426c605842cc2a410434dbea2466d074788e51`.
A recompressed archive may have different transport bytes. Review a replacement
before accepting it. Check extracted source bytes independently.

The complete selected tree has 203 regular files and manifest SHA-256
`c644bf0c3fa1218ad1cf207c9014277474ab2253dd29194e5e7252dd1499382f`.
The manifest maps every selected path relative to the pinned archive root to the
SHA-256 of its uncompressed file bytes. Encode the map as UTF-8 JSON with sorted
keys, two-space indentation and a final LF. Selection includes the Cargo manifest
and lock, MIT license, `CONTRIBUTING.md`, `docs/{inputs,STATUS,types}.md`, and all
files under `src/` and `skills/rust-anything/`. Archive order, compression and file
metadata do not enter the digest. The runner verifies the manifest and each
highlighted digest before writing the selected bytes into an empty scratch tree.
For a check without Cargo, run the following with `INPUTS` set to the supplied
input directory.

```sh
python3.11 -B -c 'import sys
from pathlib import Path
from tools.conformance import rust_port_phase0 as p
archive = p.pinned(Path(sys.argv[1]) / p.ARCHIVE, p.INPUTS[p.ARCHIVE])
files = p.verified_source(archive)
print(len(files), p.SOURCE_MANIFEST)' "$INPUTS"
```

| Source in the archive | SHA-256 |
| --- | --- |
| `Cargo.toml` | `910fe02be64ad127a30d2dc37e9896ecad3fa4498eaa6627f739402da10f04cc` |
| `Cargo.lock` | `e831c4b0b8ba9712ff439409f797650442a62bac9d27af5cc249fb5adc3e4d9c` |
| `LICENSE-MIT` | `f7c6d76768cf5bdcd8fbc9f4df6b040789ed9802707e49987dd8357a6bd92759` |
| `src/main.rs` | `d8b4e8167f8f730d85866d4202f21f980e798eb8a48cebd41b7b1004c79fcedd` |
| `src/app.rs` | `c0e966156570e5f493502719ec4f9214de46c92e461e1cd1895b0a3fe701a2bd` |
| `src/front_door.rs` | `df44300ca75e99c03c69029b2e70d7f6193cd8c7c96747adb29d7fd5f54ddbb2` |
| `src/from_tests.rs` | `0851bdb3d78c860ee7b289e0082c71000b0806cafa2a7de1cd3aca9ec177671b` |
| `src/harness_py.rs` | `1aa2e8d1511aa780ab07f6ef0f14004df69f2d080f093e41cf2abc5236fd82e5` |
| `skills/rust-anything/SKILL.md` | `2e77ad3c28e55ff668c27933f4765329ce76f113a457a94ada674ff2a1974ae8` |
| `skills/rust-anything/whole-app.md` | `922ce85492f3a47eac0204c0f3a6eb52d047a61da7436ebf4dbfacca97cae9a9` |
| `skills/rust-anything/languages/python.md` | `c33cfd14161b25c23459df282f4ef86c1a920b3ab1f6e718f1c0890b7989f621` |

[BeautifulRust](https://github.com/morganlinton/BeautifulRust/tree/355776404b0a115df476401f86e3cbe2bc9cd15d)
is pinned to `355776404b0a115df476401f86e3cbe2bc9cd15d`. These three supplied files
are the source bytes themselves.

| File | SHA-256 |
| --- | --- |
| `beautifulrust-license-355776404b0a.txt` | `fe7214bea08bfb3d6b8c34841b54f7bc8ee84b080c83888aed9b0df321705d7c` |
| `beautifulrust-rust-port-355776404b0a.md` | `f7c8ee4f328ae52086245b4ef628a9ed5d8f306c4dbee7f41551871cac93d073` |
| `beautifulrust-rust-review-355776404b0a.md` | `50d381f9774bda9a674fe93e47fcd62cb688f95f20dd258cfd2d73b49aa795f7` |

## Reproduce Phase 0A

Use macOS with `sandbox-exec`, a system installation of Python 3.11,
Git with the baseline object locally available, gitleaks 8.30.1 and a Rust
toolchain meeting the recorder's 1.97 minimum. The reference run used arm64 macOS
26.5.2, Python 3.11.15 and Rust/Cargo 1.100.0. Set `INPUTS` to the directory with the
four files above and `PROOF` to a new external file. Run from this repo's root.

```sh
python3.11 -B -m unittest -v tests.test_rust_port_phase0
python3.11 -I -S -B tools/conformance/rust_port_phase0.py \
  --inputs "$INPUTS" --cargo-bin "$(dirname "$(rustup which --toolchain 1.100 cargo)")" \
  --gitleaks "$(command -v gitleaks)" --proof "$PROOF"
cargo test --locked --offline -p oah-conformance --test tree --test privacy
```

The runner checks hashes before use. Only the upstream `cargo build --locked` may
fetch dependencies, with a private cache, two retries and a timeout. The runner reads
the exact Python package and test blobs using Git plumbing. It runs them in private
temporary directories outside the checkout, with an empty home, a pip-free interpreter,
constructed environment and PATH, Git configuration disabled and a fake Git that only
answers the four repository discovery queries. The outer sandbox denies networking,
restricts execution and confines writes to scratch. No user checkout supplies case data.

Recording trusts the pinned recorder, committed Python baseline, standard library and
the four fixed cases. The Seatbelt profile limits file data reads to the lab, named
system paths, the resolved Python runtime and required shared libraries. For Homebrew,
those extra reads are the resolved OpenSSL `libssl.3.dylib` and `libcrypto.3.dylib` and
SQLite `libsqlite3.dylib`, which the baseline CLI needs during import. Execution is
limited to the Python launcher, its framework executable and the lab's tool directory.
File metadata and other operations such as Mach lookups retain the system defaults.
The two Cargo builds execute trusted build inputs in a private build environment outside
Seatbelt. The generated front door builds offline from the private dependency cache.

Each launch has a deadline and its own process session. On interruption or abnormal
completion of capture, the wrapper kills the process group, checks its macOS session for
groups created by the recorder, and reaps the direct child. The recorder's watchdogs
run inside the 90-second outer deadline. It caps external helpers at 15 seconds,
uses the unit driver's 10-second case limit and 30-second startup floor, and uses
a 10-second case timeout for app record and both replays.

* The package uses dynamic imports. The upstream analyzer carries that package flag
  onto the single file, so `bridge --force` creates a disposable scaffold restricted
  to `src/oah/scope.py` with only `overlaps` exported. The unchanged
  `tests.test_scope.OverlapTest.test_overlap_table` runs via `python3 -m unittest`.
  `record --from-tests --count 0 --explore-states 0 --pin-clock` captures 12 distinct
  calls. Capture precedes clock pinning and rejects the tool's own `--sandbox`.
  The test uses fixed arguments. Recording pins UTC, epoch 1700000000000 ms and seed 1.
* `app record` runs each fixed input twice with `--no-traps --stderr exact` and
  `python3 -S -m oah`. There is no app clock flag. These inputs expose no clock or
  random values. Reject noise, instability, timeouts and unexpected cases. Replay
  Python first. Generate the real front door with `--no-check` to separate generation
  from compilation, build it offline and run `app replay --build front-door` explicitly.
  Expect 4/4 for each route with four generated fallbacks and zero skipped cases.
* [cases.json](conformance/v1.7.13/cases.json) fixes argv and input files, initially
  mode 0644. [contract.json](conformance/v1.7.13/contract.json) stores expected results
  and a digest of the ordered unittest calls. Encode strings as UTF-8 without newline
  translation. On fresh trees, compare the two processes directly, including status,
  exact streams, created and modified bytes and modes, and deleted paths. Compare the
  recorder's files too. This also checks mixed LF/CRLF output that text replay could miss.
* Validate recording paths before reads, including directory components, and refuse
  links, special files and configured scratch ancestors. Scan raw and decoded text,
  including JSON, JSONL, TOML, nested strings, hex bytes and Python wire forms for
  bytes, paths, UTF-16 units and code points. Refuse unreadable text, unrecognized
  wire encodings and opaque captured data. Apply the repository privacy rules to
  the original decoded text, including both macOS temp path spellings. Stage the
  text for gitleaks with Unicode boundaries in place of lone surrogates and NUL.
  Require the synthetic detector control and the redacted recording scan to pass.
  Only a strict match writes the sanitized proof and prints `PHASE0_MATCH`. Keep
  the v0.4.0 goldens byte-identical.
  Adding a case requires reviewing its input pin and separately reviewing the expected
  behavior. The runner never refreshes tracked fixtures.

## Evidence and removal criteria

For each slice, record the baseline and candidate commits, caller and dependency map,
Python API and test to Rust mappings, deliberate differences with approval, preserved
quirks, tool versions, commands and results. Port the characterization tests before
changing the route. Keep a count of recorded, matched, skipped, dropped and fallback
cases per platform and route. Require all relevant cases to match, zero unexplained
differences, raw and decoded privacy checks and direct safety and protocol tests.
Include failed writes, recovery and permission errors. Carry unchanged checks by
input identity. Run the full integration checks once on the converged candidate.

Use the pinned BeautifulRust port and review criteria. Review soundness and correctness,
typed errors and causes, ownership and API shape, unnecessary complexity and size,
documentation and missing tests. Respect the workspace edition and compiler floor.
Report each finding by severity, location, consequence and concrete fix. Require
`cargo fmt --all --check`, locked tests and `cargo clippy --locked --all-targets -p <crate> -- -D warnings`
on affected Rust crates. Require independent Claude review of Codex changes, with
Antigravity in parallel for recording and process isolation.

Before lift, require each unit gate, zero fallback, complete explicit coverage of
the inventory above, `rust-anything obligations <scratch-repo> --check` and a successful
`app lift` on a disposable copy. Verify the real product separately. Inspect staged
artifacts and trace process launches to prove the general Python fallback and frozen
`oah-project-tools` runtime are both gone. The recorder cannot establish that by itself.

The release target is one Desktop installation and one PATH action. On clean arm64
macOS and Windows 11 x64 with Git 2.31+ and without Python or uv, test fresh install,
upgrade, stale PATH entries, rollback and uninstall. Run native `doctor`, `gates check`,
`land --check`, installed hooks, worker and Bridge routes. Verify Apple signing and
notarization, Windows `oah.exe` in-use locks and recovery from interrupted updates,
and passing CI on the exact release commit. Git remains an external dependency.
