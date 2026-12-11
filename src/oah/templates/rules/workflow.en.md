### OAH task workflow

When the user asks you to work through OAH in a Git project, use the full OAH source CLI. Check `oah start --help` before editing. If it is unavailable, tell the user that the source CLI is required and link to the [installation guide](https://github.com/KenSuh/open-agent-harness#install).

1. Reuse the task's active lease or take one with `oah start --task <task> --agent <you> --scope <path> --gates .oah/tasks/<task>/GATES.md`. Include the task directory and any wiki paths you will write. Stop on a lease conflict.
2. Create a missing ledger with `oah gates new <task>` and replace its examples with checks for this task. Refresh the local map with `oah impact refresh`. Read the project's wiki index when it exists.
3. Verify the checks with `oah gates check <task>`. If it requests approval, show the checks and wait for the user's approval before adding `--approve`. Report failures and record verified evidence.
4. Record decisions and their sources in the wiki and run `oah wiki maintain --task <task>` when wiki notes changed. Refresh the map if inputs changed and run `oah finish --task <task> --agent <you> --summary <result>`. Report any work or verification still open.
