import argparse
from concurrent.futures import ThreadPoolExecutor
from functools import partial
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile

RELEASE = "a02ace8a61a86562eced2d32a093739584f47150"
SOURCE_TREE = "0e531d129f81cfdb063115d017f23a641cbbd966"
REQUIRED = ["--task", "target", "--agent", "codex"]
ARGS = [*REQUIRED, "--reason", "  done  "]
PRIOR = dict(event="note", task="sibling", transaction_id="prior")
PENDING = dict(event="note", task="pending", transaction_id="pending")


def json_line(value):
    return json.dumps(value, ensure_ascii=False, sort_keys=True) + "\n"


def capture(argv, **kwargs):
    result = subprocess.run(argv, capture_output=True, timeout=60, **kwargs)
    return dict(code=result.returncode, stdout=result.stdout.decode("utf-8"), stderr=result.stderr.decode("utf-8"))


def checked(argv, **kwargs):
    result = capture(argv, **kwargs)
    assert result["code"] == 0, (argv, result)
    return result["stdout"]


def record(task, root, *, stale=False, **fields):
    return dict(id=f"lease-{task}", task=task, agent="codex", scope=["src", "docs"], note="café",
                worktree=str(root), created_at="2000-01-01T00:00:00Z",
                expires_at="2001-01-01T00:00:00Z" if stale else "2099-01-01T00:00:00Z", **fields)


def document(*rows):
    body = ",\n    ".join(json.dumps(row, sort_keys=True) for row in rows)
    return '{\n  "leases": [' + (f"\n    {body}\n  " if body else "") + '],\n  "version": 1\n}\n'


def design(worktree):
    digest = "sha256:" + "a" * 64
    reference = dict(revision=1, digest=digest)
    return dict(
        version=2,
        task_identity=dict(repo_common_identity=digest, task_id="target", task_instance_id="b" * 32),
        basis=digest,
        binding=dict(project="project", design="design", uid="c" * 32, **reference),
        carried=[],
        draft_ack={
            "kind": "draft", "to": reference, "from": None, "basis": digest,
            "viewed": dict(accepted=reference, working=reference), "reason": "검토 완료", "actor": "codex",
            "at": "2026-01-01T00:00:00Z", "decision_id": "d" * 16,
            "authority": dict(lease_id="lease-target", generation=18_446_744_073_709_551_616,
                              expires_at="2099-01-01T00:00:00Z", worktree=str(worktree),
                              task_instance_id="b" * 32),
        },
    )


def snapshot(state):
    return {
        path.relative_to(state).as_posix(): path.read_bytes().decode("utf-8")
        for path in sorted(state.rglob("*")) if path.is_file()
    }


def normalize_release(history, before, expected):
    assert history.startswith(before), history
    line = history[len(before):]
    event = json.loads(line)
    assert re.fullmatch(r"[a-f0-9]{32}", event["transaction_id"]), event
    assert re.fullmatch(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d{6})?Z", event["ts"]), event
    for name in ("ts", "transaction_id"):
        value = event.pop(name)
        line = line.replace(json.dumps(name) + ": " + json.dumps(value), json.dumps(name) + ': "<volatile>"', 1)
    assert event == expected, (event, expected)
    return line


def run_fixtures(root, source, native):
    home = root / "home"
    home.mkdir()
    common = {key: os.environ[key] for key in ("SYSTEMROOT", "WINDIR", "PATHEXT") if key in os.environ}
    common.update(HOME=str(home), USERPROFILE=str(home), GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1",
                  NO_COLOR="1", COLUMNS="80")
    git_exe = shutil.which("git")
    assert git_exe is not None, "Git is required for the fixture"
    git = Path(git_exe).resolve()
    if os.name == "nt":
        git_only = git.parent
    else:
        git_only = root / "git-only"
        git_only.mkdir()
        (git_only / "git").symlink_to(git)
    for program in ("python", "python3", "python3.14", "py", "oah-project-tools"):
        assert shutil.which(program, path=str(git_only)) is None, (program, git_only)

    reference_env = dict(common, PATH=os.environ["PATH"], PYTHONPATH=str(source / "src"),
                         PYTHONIOENCODING="utf-8", PYTHONUTF8="1")
    native_env = dict(common, PATH=str(git_only))
    python = [sys.executable, "-S", "-B", "-m", "oah"]
    version = checked([*python, "--version"], cwd=home, env=reference_env).strip()
    assert version == "oah 1.7.14", version
    repo = root / "checkout"
    repo.mkdir()
    checked([git, "init", "-q", str(repo)], cwd=home, env=reference_env)
    target = record("target", repo)
    sibling = record("sibling", repo, stale=True, future={"bytes": 18_446_744_073_709_551_616})
    bound = design(repo)
    preserved = dict(version=1, invalid=True, code="null", document_sha256="e" * 64, span={"offset": 4, "bytes": 4})
    history = json_line(PRIOR)

    def compare(name, argv, code, *, rows=(target, sibling), worker=False, poison=False, pending=False,
                expected_reason="done", actor="codex", fields=None, boundary=None, broken_log=False,
                outside=False, no_git=False):
        seed = {"leases.json": document(*rows), "events.jsonl": history, "unrelated.txt": "kept\n"}
        if boundary == "extended envelope":
            seed["leases.json"] = document(*rows).removesuffix("\n}\n") + ',\n  "future" : {"size": 23}\n}\n'
        if pending:
            seed["leases.json"] = document(dict(rows[0], agent="old-holder"), *rows[1:])
            seed["transaction.json"] = (
                '{"event": ' + json.dumps(PENDING, sort_keys=True) + ', "state": ' + document(*rows).rstrip("\n")
                + ', "transaction_id": "pending", "version": 1}\n'
            )
        if broken_log:
            seed["events.jsonl"] = history.removesuffix("\n")
        observed = {}
        for profile, binary, env in (("release", python, reference_env), ("native", [str(native)], native_env)):
            path = root / name / profile
            path.mkdir(parents=True)
            for file, value in seed.items():
                (path / file).write_bytes(value.encode("utf-8"))
            env = dict(env, OAH_STATE_DIR=str(path))
            if worker:
                env["OAH_WORKER"] = "1"
            if poison and profile == "native":
                env["OPEN_AGENT_HARNESS_PYTHON"] = str(home / "missing" / ("python.exe" if os.name == "nt" else "python3"))
            if no_git:
                env["PATH"] = str(home)
            result = capture([*binary, "release", *argv], cwd=home if outside else repo, env=env)
            observed[profile] = dict(result=result, files=snapshot(path))
        release, rust = observed["release"], observed["native"]
        assert release["result"]["code"] == code, (name, release)
        if boundary == "unpreserved design":
            assert rust["result"] == dict(code=69, stdout="", stderr=(
                "OAH_STATE_UNSUPPORTED: the lease document contains unpreserved invalid design data" + os.linesep
            )), rust
            assert any(file.endswith(".raw") for file in release["files"]), release
        elif boundary == "old worktree":
            assert "worktree \\udc80" in release["result"]["stderr"], release
            assert rust["result"] == dict(code=69, stdout="", stderr=(
                "OAH_STATE_UNSUPPORTED: the lease field worktree cannot be represented as UTF-8 text" + os.linesep
            )), rust
        elif broken_log:
            assert rust["result"]["code"] == 69, rust
            assert "incomplete final event line" in release["result"]["stderr"], release
            assert rust["result"]["stderr"] == (
                "OAH_STATE_CORRUPT: invalid lease event or incomplete event log" + os.linesep
            ), rust
        else:
            assert release["result"] == rust["result"], (name, release, rust)
        if boundary and boundary != "extended envelope":
            assert {key: value for key, value in rust["files"].items() if key != ".lock"} == seed, rust
        elif code == 0 and name not in ("help", "abbreviated-help"):
            expected_event = dict(event="lease_released", task="target", agent=actor, lease_id="lease-target",
                                  reason=expected_reason, forced=actor != "codex", holder="codex", **(fields or {}))
            before = history + (json_line(PENDING) if pending else "")
            assert normalize_release(release["files"]["events.jsonl"], before, expected_event) == normalize_release(
                rust["files"]["events.jsonl"], before, expected_event
            ), name
            expected_files = {".lock", "unrelated.txt", "leases.json", "events.jsonl"}
            assert set(release["files"]) == set(rust["files"]) == expected_files, (name, release, rust)
            for profile in (release, rust):
                state = profile["files"]["leases.json"]
                if boundary == "extended envelope" and profile is rust:
                    assert state == document(sibling).removesuffix("\n}\n") + ',\n  "future" : {"size": 23}\n}\n', state
                else:
                    assert state == document(sibling), (name, state)
                assert profile["files"]["unrelated.txt"] == seed["unrelated.txt"]
        else:
            assert release["files"] == rust["files"], (name, release, rust)
            assert {key: value for key, value in rust["files"].items() if key != ".lock"} == seed, rust
        return dict(name=name, argv=argv, initial=seed, comparison=boundary or "exact", **observed)

    with ThreadPoolExecutor(max_workers=4) as pool:
        case = partial(pool.submit, compare)
        outcomes = [
            case("owner", ARGS, 0),
            case("expired", ARGS, 0, rows=(record("target", repo, stale=True), sibling)),
            case("force", [*ARGS, "--agent", "human", "--force"], 0, actor="human"),
            case("owner-force", [*ARGS, "--force"], 0, poison=True),
            case("abbreviations", ["--ta=target", "--a=codex", "--r", "-9abc", "--f"], 0, expected_reason="-9abc"),
            case("dash-reason", [*REQUIRED, "--reason", "-closed café"], 0, expected_reason="-closed café"),
            case("single-dash", [*REQUIRED, "--reason", "-"], 0, expected_reason="-"),
            case("missing-lease", ARGS, 1, rows=(sibling,)),
            case("wrong-holder", [*ARGS, "--agent", "human"], 1),
            case("missing-reason", REQUIRED, 2),
            case("missing-value", [*REQUIRED, "--reason", "--force"], 2),
            case("empty-value", [*REQUIRED, "--reason="], 1),
            case("blank-reason", [*REQUIRED, "--reason", "\u00a0 \t\u001f"], 1),
            case("no-arguments", [], 2),
            case("invalid-task", [*ARGS, "--task", "not a task"], 1),
            case("invalid-agent", [*ARGS, "--agent", "not an agent"], 1),
            case("invalid-force", [*ARGS, "--force=foo"], 2),
            case("unknown-and-separator", [*ARGS, "--bogus", "--", "extra"], 2),
            case("help", ["--help"], 0),
            case("abbreviated-help", ["--he"], 0),
            case("not-a-repo", ARGS, 69, outside=True),
            case("missing-git", ARGS, 69, no_git=True),
            case("worker-force", [*ARGS, "--agent", "human", "--force"], 1, worker=True, pending=True),
            case("recovery", ARGS, 0, pending=True),
            case("design", ARGS, 0, rows=(dict(target, design=bound), sibling), fields=dict(design_schema=2, design=bound)),
            case("preserved-design", ARGS, 0, rows=(dict(target, design=preserved), sibling),
                 fields=dict(design_schema=2, design_problem="null", design_problem_document=preserved["document_sha256"])),
            case("old-worktree-owner", ARGS, 0, rows=(dict(target, worktree="\udc80"), sibling)),
            case("unpreserved-design", ARGS, 0, rows=(target, dict(sibling, design=None)), boundary="unpreserved design"),
            case("old-worktree-wrong-holder", [*ARGS, "--agent", "human"], 1,
                 rows=(dict(target, worktree="\udc80"), sibling), boundary="old worktree"),
            case("torn-event-log", ARGS, 69, boundary="torn event log", broken_log=True),
            case("extended-envelope", ARGS, 0, boundary="extended envelope"),
        ]
        evidence = [outcome.result() for outcome in outcomes]
    exact = sum(case["comparison"] == "exact" for case in evidence)
    artifact = dict(release=RELEASE, source_tree=SOURCE_TREE, version=version,
                    platform=sys.platform, native_path=str(git_only), cases=evidence)
    return artifact, exact, len(evidence)


def main():
    assert sys.implementation.name == "cpython" and sys.version_info[:2] == (3, 14), sys.version
    parser = argparse.ArgumentParser(description="Compare native release with the pinned public v1.7.14 CLI")
    parser.add_argument("--native", required=True, type=Path)
    parser.add_argument("--output", type=Path, help="write complete command streams and state evidence")
    args = parser.parse_args()
    git = ["git", "-c", "core.autocrlf=false", "-c", "core.eol=lf", "-C", str(Path(__file__).resolve().parents[3])]
    assert checked([*git, "rev-parse", f"{RELEASE}:src/oah"]).strip() == SOURCE_TREE
    archive = subprocess.check_output([*git, "archive", "--format=tar", RELEASE, "src/oah"])
    with tempfile.TemporaryDirectory(prefix="oah-release-") as temp:
        root = Path(temp).resolve()
        source = root / "source"
        with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
            tar.extractall(source, filter="data")
        assert (source / "src/oah/lease.py").read_bytes() == subprocess.check_output(
            [*git, "show", f"{RELEASE}:src/oah/lease.py"]
        )
        evidence, exact, total = run_fixtures(root, source, args.native.resolve(strict=True))
        if args.output:
            args.output.parent.mkdir(parents=True, exist_ok=True)
            args.output.write_bytes(json_line(evidence).encode("utf-8"))
        print(f"{exact} exact public release outcomes and {total - exact} documented boundaries")


if __name__ == "__main__":
    main()
