import json
from importlib import import_module
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

settings_oracle = import_module("hooks_management_oracle" if not __package__ else f"{__package__}.hooks_management_oracle")
oracle = import_module("impact_actions_oracle" if not __package__ else f"{__package__}.impact_actions_oracle")


LOG = (b"# Log\n\n<!-- OAH:LOG_INSERT_BELOW -->\n\n"
       b"## 2026-10-25 Latest task\n\nLatest.\n\n## 2026-10-24 Earlier task\n\nEarlier.\n\n"
       b"## 2026-10-23 Oldest task\n\nOldest.\n")
AGENTS = Path(".claude/agents")


def replay(root, source_repo, native):
    git = shutil.which("git")
    assert git, "Git is required"
    git = Path(git).resolve()
    sandbox = root / "sandbox"
    home, repo = sandbox / "home", sandbox / "project"
    home.mkdir(parents=True)
    env = {key: os.environ[key] for key in ("SYSTEMROOT", "WINDIR", "PATHEXT") if key in os.environ}
    env.update(PATH=str(git.parent), HOME=str(home), USERPROFILE=str(home), XDG_CONFIG_HOME=str(home),
               OAH_HOME=str(home / "oah"), TEMP=str(home), TMP=str(home), TMPDIR=str(home),
               GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_SYSTEM=os.devnull,
               GIT_ALLOW_PROTOCOL="", GIT_CEILING_DIRECTORIES=str(source_repo),
               PYTHONUTF8="1", PYTHONIOENCODING="utf-8", PYTHONNOUSERSITE="1", LC_ALL="C")
    reference, ref_env = oracle.pinned_reference(root, source_repo, git, env)
    git_only = root / "git-only"
    git_only.mkdir()
    if os.name != "nt":
        (git_only / "git").symlink_to(git)
    native_env = {key: value for key, value in env.items() if not key.startswith("PYTHON")}
    native_env.update(PATH=str(git.parent if os.name == "nt" else git_only),
                      OPEN_AGENT_HARNESS_PYTHON=str(home / "missing-python"))
    assert all(shutil.which(name, path=native_env["PATH"]) is None for name in ("python", "python3", "uv"))
    cases = 0

    def seed(files, links):
        shutil.rmtree(sandbox)
        home.mkdir(parents=True)
        (repo / "nested").mkdir(parents=True)
        oracle.checked([git, "init", "-q", "--template=", "--object-format=sha1"], repo, env)
        for path, data in files.items():
            oracle.write(sandbox, path, data)
        for path, destination in links.items():
            (sandbox / path).parent.mkdir(parents=True, exist_ok=True)
            (sandbox / path).symlink_to(sandbox / destination)

    def compare(label, *, payload=b"", cwd=repo, files=None, links=None, extra=None, changed=(),
                includes=(), excludes=(), repeat=False):
        nonlocal cases
        results = []
        for command, command_env in [(reference, ref_env), ([native], native_env)]:
            seed(files or {}, links or {})
            before = settings_oracle.snapshot(sandbox)
            invocation = [*command, "hook", "session-start", "--ignored"]
            effective_env = {**command_env, **(extra or {})}
            result = subprocess.run(invocation, cwd=cwd, env=effective_env, input=payload,
                                    capture_output=True, timeout=30)
            assert (result.returncode, result.stderr) == (0, b""), (label, result)
            for message in includes:
                assert message in result.stdout, (label, result.stdout, message)
            for message in excludes:
                assert message not in result.stdout, (label, result.stdout, message)
            after = settings_oracle.snapshot(sandbox)
            assert before.keys() == after.keys(), (label, before.keys() ^ after.keys())
            touched = {name for name in before if before[name] != after[name]}
            allowed = set(changed) | {Path(name).parent.as_posix() for name in changed}
            assert touched & set(settings_oracle.contents(before)) == set(changed) and touched <= allowed, (label, touched)
            results.append((result.returncode, result.stdout, result.stderr, settings_oracle.contents(after)))
            if repeat:
                again = subprocess.run(invocation, cwd=cwd, env=effective_env, input=payload,
                                       capture_output=True, timeout=30)
                assert (again.returncode, again.stderr) == (0, b""), (label, again)
                assert b"oah: updated " not in again.stdout, (label, again.stdout)
                assert after == settings_oracle.snapshot(sandbox), (label, "changed again")
                results[-1] += (again.stdout,)
        assert results[0] == results[1], (label, results[0][:3], results[1][:3])
        cases += 1
        print(f"PASS {label}", flush=True)

    project_files = {"project/docs/wiki/log.md": LOG}
    compare("default cwd, empty leases and two newest wiki entries", files=project_files,
            includes=(b"Active leases: none.", b"Latest task", b"Earlier task"), excludes=(b"Oldest task",))
    for payload in (b"{ broken", b"[]", b'null', b'{}', b'{"cwd":5}', b'{"cwd":""}', b"\xff",
                    b'\xef\xbb\xbf{"cwd":"missing"}'):
        compare(f"fallback for stdin {payload!r}", payload=payload, includes=(b"Active leases: none.",))
    compare("JSON cwd overrides the invoking directory", cwd=home,
            payload=json.dumps({"cwd": str(repo / "nested")}).encode(), includes=(b"AGENTS.md",))
    compare("relative JSON cwd with ignored payload fields", payload=b'{"cwd":"nested","unused":NaN}',
            includes=(b"AGENTS.md",))
    for payload, cwd in [(b"", home), (b'{"cwd":"missing"}', repo), (b'{"cwd":"nested\\u0000"}', repo),
                         (b'{"cwd":"nested\\ud800"}', repo), (b'{"cwd":"nested\\udcfe"}', repo)]:
        compare(f"quiet outside a usable repository {payload!r}", cwd=cwd, payload=payload, excludes=(b"oah:",))
    compare("quiet when Git is unavailable", extra={"PATH": str(home)}, excludes=(b"oah:",))

    records: list[dict[str, object]] = [dict(id=f"{i:032x}", task=f"task-{i}", agent="claude",
                    scope=[f"src/part-{i}/{j}" for j in range(4)], note="", worktree=str(repo),
                    branch=None, head_at_start=None, created_at="2019-01-01T00:00:00+00:00",
                    expires_at="2020-01-01T00:00:00+00:00" if i == 0 else "2099-01-01T00:00:00+00:00")
               for i in range(7)]
    records[1]["design"] = {"bad": True}
    digest = "sha256:" + "a" * 64
    records[2]["design"] = {
        "version": 2, "basis": digest, "carried": [], "draft_ack": None,
        "task_identity": {"repo_common_identity": digest, "task_id": "task-2", "task_instance_id": "b" * 32},
        "binding": {"project": "demo", "design": "plan", "uid": "c" * 32, "revision": 2, "digest": digest},
    }
    leases = json.dumps({"version": 1, "leases": records}).encode()
    compare("leases keep order and truncate scopes and rows", files={"project/.git/oah/leases.json": leases},
            includes=(b"Active leases (7):", b"scope=src/part-0/0,src/part-0/1,src/part-0/2,+1 more",
                      b"STALE, expired", b"design: invalid record", b"design=demo/plan@r2",
                      b"oah design task <task>", b"- and 2 more;"),
            excludes=(b"task-5", b"task-6"))
    compare("relative state and custom wiki with a withheld control character", extra={"OAH_STATE_DIR": "state"},
            files={"project/state/leases.json": leases, "project/.oah/config.toml": b'[wiki]\ndir = "notes"\n',
                   "project/notes/log.md": LOG.replace(b"Latest task", b"Latest\x07 task")},
            includes=(b"Active leases (7):", b"Newest wiki log entries (notes/log.md)",
                      b"OAH_SESSION_START_UNSAFE", b"Earlier task"), excludes=(b"\x07",))
    compare("bad state and an unreadable wiki still leave guidance", files={
        "project/.git/oah/leases.json": b"{broken", "project/docs/wiki/log.md": b"broken\xff"},
        includes=(b"Active leases: unreadable (OAH_STATE_CORRUPT)",), excludes=(b"Newest wiki",))

    setup = (
        "import json, pathlib, sys; from oah import init; from oah.models import Catalog, Entry, ModelInfo; "
        "Catalog(pathlib.Path(sys.argv[1]))._save(Entry('claude', '2.1.316', '2026-11-02T00:00:00Z', "
        "(ModelInfo('sonnet', ('low','medium','high','max')),), 'claude --help')); "
        "print(json.dumps([init.agent_text(tier, 'opus', tier).decode() for tier in ('low','high','max')]))"
    )
    state = root / "stored catalog"
    low, high, maximum = [data.encode() for data in json.loads(
        oracle.checked([sys.executable, "-B", "-c", setup, state], home, ref_env))]
    files = {f"project/state/{path.relative_to(state).as_posix()}": path.read_bytes()
             for path in state.rglob("*") if path.is_file()}
    low_file = f"project/{AGENTS.as_posix()}/oah-low.md"
    high_file = f"project/{AGENTS.as_posix()}/oah-high.md"
    max_file = f"project/{AGENTS.as_posix()}/oah-max.md"
    files.update({low_file: low + b"Customized.\n", high_file: high.replace(b"\n", b"\r\n"), max_file: maximum})
    compare("offline refresh of exact LF and CRLF files keeps edited and missing files", files=files,
            extra={"OAH_STATE_DIR": str(repo / "state")}, changed=(high_file, max_file), repeat=True,
            includes=(b"oah-high.md: model opus -> sonnet", b"oah-max.md: model opus -> sonnet"),
            excludes=(b"oah-low.md", b"oah-medium.md"))
    compare("malformed config suppresses wiki and skips agent refresh",
            files={**files, "project/.oah/config.toml": b"[wiki\n"},
            includes=(b"could not update the oah subagent files in .claude/agents (ConfigError)",),
            excludes=(b"Newest wiki", b"oah: updated"))
    compare("workers emit nothing and preserve state and agents", extra={"OAH_WORKER": "1"},
            files={**files, "project/.git/oah/leases.json": b"{broken"}, excludes=(b"oah:", b"Active leases"))
    if os.name != "nt":
        compare("linked agent file is left alone", files={"outside.md": maximum},
                links={max_file: "outside.md"}, excludes=(b"oah: updated", b"could not update"))
        compare("linked agent directory is left alone", files={"outside/oah-max.md": maximum},
                links={f"project/{AGENTS.as_posix()}": "outside"}, excludes=(b"oah: updated", b"could not update"))
    print(f"{cases} byte-exact session-start comparisons passed against v1.7.14 ({oracle.RELEASE})")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="oah-session-start-oracle-", dir=Path.cwd()) as temp:
        replay(Path(temp).resolve(), Path.cwd(), Path(sys.argv[1]).resolve(strict=True))
