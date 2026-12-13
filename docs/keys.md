# Keys: where they live

`oah` itself needs no key. Claude Code and Codex sign in on their own, and the optional features that use a
key stay off without one. This page says where each key lives, what is off without it, and the one rule that
never bends.

[한국어](ko/keys.md)

## The hard rule

No API key, token, password, cookie, OAuth secret or account identifier ever goes into a project file, a
commit, an issue, a log or a screenshot. That includes `.oah/config.toml`, `.mcp.json`, `AGENTS.md` and test
fixtures.

- Keys are read only at runtime, from an environment variable or the OS keychain.
- Templates and docs use placeholder names such as `${TYPESAFE_API_KEY}`, never values.
- `oah` never asks you to paste a key into a file, and never writes one, prints one or puts one in a brief, a run
  record or an error message.

## Which keys exist

| Key | Used by | Without it |
|---|---|---|
| none | `oah` itself: leases, packets, gates, impact map, wiki, review, landing | everything works |
| your Claude Code sign-in | Claude Code. `oah` checks it with `claude auth status` and never reads it. | `oah call claude` cannot run |
| your Codex sign-in | Codex CLI. `oah` checks it with `codex login status` and never reads it. | `oah review` and `oah fix` cannot run |
| `TYPESAFE_API_KEY` | the optional TypeSafe Jev re-ranker | The fixed rules decide alone. The result reports why Jev was unused. |
| `ARTIFICIAL_ANALYSIS_API_KEY` | optional scores from Artificial Analysis for choosing models; see [below](#artificial-analysis-scores) | Epoch AI's public scores choose, and nothing is sent to Artificial Analysis |
| `CONTEXT7_API_KEY`, `OPENAI_API_KEY` | MCP servers from the toolkit's templates in `mcp/`, read by Claude Code or Codex when they start the server | that server does not start, or runs without the optional key; see [Toolkit](toolkit.md) |

## Claude Code and Codex use their own sign-ins

Run each tool's own sign-in in your terminal. `oah init` and `oah doctor` tell you when one is missing.

- **Claude Code:** `claude auth login`.
- **Codex with a ChatGPT plan:** `codex login`.
- **Codex with an API key:** Codex reads the key from standard input, so it never appears on the command line:

  ```sh
  printenv OPENAI_API_KEY | codex login --with-api-key
  ```

  On Windows PowerShell: `$env:OPENAI_API_KEY | codex login --with-api-key`.

Both tools keep the credential in their own configuration folder, outside your project. `oah` only runs their
status commands (`claude auth status`, `codex login status`) and reads the answer "signed in" or not.

## Where `oah` looks for a key

`oah.secrets` looks up a key named `<NAME>` in the following order. Jev also applies the destination and approval
rules below.

1. **The environment variable `<NAME>`**, when it is set and not empty.
2. **The OS keychain**, under the service `oah` and the account `<NAME>`:
   - macOS: the login keychain, through the built-in `security` tool.
   - Windows: Credential Manager, a generic credential with the target `oah:<NAME>`.
3. **Nothing.** An otherwise permitted request reports `unused(no key)`.

### Store a key in the environment

macOS (zsh), in `~/.zshrc`, outside any project:

```sh
export TYPESAFE_API_KEY="<your key>"
```

Windows, for your user, then open a new terminal:

```powershell
setx TYPESAFE_API_KEY "<your key>"
```

### Store a key in the OS keychain

The keychain keeps the key out of your shell profile. Both commands prompt for the value, so it never lands in
your shell history.

macOS:

```sh
security add-generic-password -s oah -a TYPESAFE_API_KEY -w
```

Windows (Command Prompt or PowerShell):

```powershell
cmdkey /generic:oah:TYPESAFE_API_KEY /user:oah /pass
```

## A key alone never turns the re-ranker on

Guided `oah init` explains what TypeSafe receives and that it may charge for requests. It saves the project
setting in `.oah/config.toml`.

```toml
[rerank]
enabled = true
provider = "typesafe"
```

In Desktop, open **Settings → Jev → Jev API key** and paste the key. The app confirms it can read the saved key from
the device key store. Use **Check connection** to send one test request to the official TypeSafe address.
You can replace or remove the key here for all projects on this device.

In **Project Settings → Jev → Edit Jev Settings**, turn on **Use Jev in this project**. Open **Review Jev Approvals** and choose
the features you want. Select **Review Selected Features** to see the data, limits and destination for each
selected feature, then **Approve on This Device**. For Impact Map ordering, also enable **Re-order Impact Map
results with Jev** (`[impact].rerank = true`).

The saved key works with the official TypeSafe address for approved Impact Map ordering, skill ordering,
difficulty advice and model choice. An existing Impact approval covers Impact only until you review and
approve other features. Choosing **Disable on this device** also stops the project's CLI Jev requests.

The CLI still gives `TYPESAFE_API_KEY` from its environment precedence where that credential is permitted.
Other CLI judgements use the environment and their own settings.
Use OAH CLI v1.6.2 or later when a project has any of the new feature approvals. Older versions treat that
project's device approval record as unreadable.

Packet plans, briefs, run records and impact results report the outcome.

| Result | Meaning |
|---|---|
| `rerank=used` | The re-ranker ran and re-ordered the candidates. It never adds or drops one. |
| `rerank=unused(not-enabled)` | `[rerank] enabled` is not `true`. This is the default. |
| `rerank=unused(no key)` | No credential was available for the request. Check **Settings → Jev → Jev API key**. |
| `rerank=unused(no-consent)` | Review and approve the feature for this project on this device. |
| `rerank=unused(consent-stale)` | Review and approve again after the approval inputs changed. |
| `rerank=unused(consent-revoked)` | Jev was switched off for this project on this device. |
| `rerank=unused(key-locked)` or `rerank=unused(key-denied)` | Unlock the key store or allow OAH to access it. |
| `rerank=unused(key-store-unavailable)` | The device key store is unavailable. Check its status in Settings. |
| `rerank=unused(disabled-by-brief)` | The command ran with `--no-rerank`, or the packet turned it off. |

In CLI integrations, a custom HTTPS destination requires approval for its exact address and a separate
environment credential named by `[rerank.typesafe].key_name`.

## Artificial Analysis scores

Model choice uses Epoch AI's public scores and needs no key. If you have your own Artificial Analysis key, `oah` uses
its scores instead. Store the key under the name `ARTIFICIAL_ANALYSIS_API_KEY`, in the environment as above or in the OS
keychain.

macOS:

```sh
security add-generic-password -s oah -a ARTIFICIAL_ANALYSIS_API_KEY -w
```

Windows (Command Prompt or PowerShell):

```powershell
cmdkey /generic:oah:ARTIFICIAL_ANALYSIS_API_KEY /user:oah /pass
```

Unlike the re-ranker, the key alone turns this on, because `[models] fetch_scores` is `true` by default. Set it to
`false` to stop every score request, to Epoch AI as well.

- `oah` looks the key up only right before it asks Artificial Analysis, when it rebuilds a model catalog, and sends it
  only in the request's `x-api-key` header. It never stores, prints or records the key.
- The data stays on your machine, in `oah`'s state folder as `models/benchmarks-aa.json`, never in your repository.
  `oah` keeps one index value per matched model and nothing else from the reply.
- Artificial Analysis asks for attribution, so wherever `oah` shows these scores it shows
  `Artificial Analysis, https://artificialanalysis.ai/`.
- Remove the key and `oah` stops using the data and deletes its copy at the next refresh.

## What keeps keys out of git

- `oah init` adds `.env`, `.env.*`, `*.pem`, `*.key`, `.oah/secrets*` and `.claude/settings.local.json` to
  `.gitignore`.
- The opt-in `pre-push` hook (`oah hooks install pre-push`) runs gitleaks over exactly the commits you push and
  refuses with `OAH_PUSH_SECRETS` on a finding.
- `oah land --check` scans the commits that would land and refuses without gitleaks (`OAH_LAND_SCAN_REQUIRED`).
- The CI starter (`oah ci init`) adds a gitleaks job to every push and pull request. See
  [CI starter](ci-starter.md).

## If a key leaks

1. **Rotate it first,** at the provider that issued it. A key that reached a commit, a push or a log is
   exposed, even if you delete it a minute later.
2. Then remove it from the files and commits, and push the cleaned history.
3. Put the new key in your environment or keychain as described above.
