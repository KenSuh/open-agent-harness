from importlib import import_module
import json
import os
from pathlib import Path
import shutil
import sys
import tempfile

oracle = import_module("impact_actions_oracle" if not __package__ else f"{__package__}.impact_actions_oracle")


def replay(root, source_repo, native, typescript):
    assert typescript.name == "typescript.js" and typescript.is_file()
    assert not typescript.is_relative_to(source_repo)
    git_exe, node_exe = shutil.which("git"), shutil.which("node")
    assert git_exe and node_exe, "the replay requires installed Git and Node.js"
    git = Path(git_exe).resolve(strict=True)
    node = Path(node_exe).resolve(strict=True)
    assert not git.is_relative_to(source_repo) and not node.is_relative_to(source_repo)

    home = root / "home"
    home.mkdir()
    env = {key: os.environ[key] for key in ("SYSTEMROOT", "WINDIR", "PATHEXT") if key in os.environ}
    env.update(PATH=os.pathsep.join(map(str, (git.parent, node.parent))),
               HOME=str(home), USERPROFILE=str(home), OAH_HOME=str(home / "oah"),
               GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_SYSTEM=os.devnull,
               GIT_CEILING_DIRECTORIES=str(source_repo), PYTHONUTF8="1", PYTHONIOENCODING="utf-8",
               COLUMNS="80", GIT_AUTHOR_DATE="2020-01-02T01:00:00+00:00",
               GIT_COMMITTER_DATE="2020-01-02T01:00:00+00:00")
    reference, ref_env = oracle.pinned_reference(root, source_repo, git, env)
    ref_state = root / "reference state"
    native_state = root / "native state"
    ref_env["OAH_STATE_DIR"] = str(ref_state)
    native_env = dict(env, OAH_STATE_DIR=str(native_state),
                      OPEN_AGENT_HARNESS_PYTHON=str(root / "absent-python"))

    repo = root / "call site repo"
    repo.mkdir()
    oracle.checked([git, "init", "-q", "--object-format=sha1", "--template="], repo, env)

    def commit(message):
        oracle.checked([git, "add", "."], repo, env)
        oracle.checked([git, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                        "-c", "commit.gpgsign=false", "commit", "-qm", message], repo, env)
        return oracle.checked([git, "rev-parse", "HEAD"], repo, env).decode().strip()

    oracle.write(repo, "src/format.ts", b"export function format() {}\n")
    caller = oracle.write(repo, "src/caller.ts", b"import { format } from './format';\nformat();\nformat();\n")
    pinned = commit("two calls")
    caller.write_bytes(caller.read_bytes() + b"format();\n")
    head = commit("three calls")
    caller.write_bytes(b"")
    state_paths = [ref_state, native_state, repo / ".git" / "oah", repo / ".git" / "index", repo / "src"]
    before = [oracle.inventory(path) for path in state_paths]
    cases = []

    def compare(name, args, code=0, *, cwd=repo):
        expected = oracle.run([*reference, "impact", *args], cwd, ref_env)
        actual = oracle.run([native, "impact", *args], cwd, native_env)
        assert actual[0] == expected[0] == code and actual[2] == expected[2], (name, expected, actual)
        if expected[1].startswith(b"{"):
            assert json.loads(actual[1]) == json.loads(expected[1]), (name, expected, actual)
        else:
            assert actual[1] == expected[1], (name, expected, actual)
        assert before == [oracle.inventory(path) for path in state_paths], name
        cases.append(name)
        print(f"PASS {name}", flush=True)
        return actual[1]

    target = "src/format.ts"
    base = [target, "--call-sites", "format", "--typescript", typescript]
    text = compare("default text queries the committed HEAD", base)
    assert b"3 confirmed calls in 1 files" in text
    report = json.loads(compare("explicit ref and limited JSON via abbreviations",
                                [target, "--call", "format", f"--typ={typescript}",
                                 f"--ref={pinned}", "--to", "1", "--j"]))
    assert (report["commit"], report["total_calls"], report["shown_calls"], report["truncated"]) == (pinned, 2, 1, True)
    report = json.loads(compare("top zero and separator from a subdirectory",
                                ["--call-sites=format", "--typescript", typescript, "--top=0", "--json", "--", "format.ts"],
                                cwd=repo / "src"))
    assert (report["commit"], report["total_calls"], report["shown_calls"], report["truncated"]) == (head, 3, 3, False)
    assert report["calls"][0]["path"] == "src/caller.ts"
    for name, count, shown in [("Unicode decimal count", "٠_١", 1),
                               ("count larger than the snapshot limit", "9223372036854775808", 3)]:
        report = json.loads(compare(name, [*base, f"--top={count}", "--json"]))
        assert report["shown_calls"] == shown
    report = json.loads(compare("function not found", [*base, "--call-sites", "unknown", "--json"], 1))
    assert report["state"] == "not-found" and "total_calls" not in report
    report = json.loads(compare("invalid ref", [*base, "--ref", "unassigned-revision", "--json"], 1))
    assert report["code"] == "OAH_IMPACT_BAD_REF"
    report = json.loads(compare("invalid definition path",
                                ["src/format.py", "--call-sites", "format", "--typescript", typescript, "--json"], 1))
    assert report["code"] == "OAH_IMPACT_CALL_PATH"
    report = json.loads(compare("unavailable external compiler",
                                [*base, "--typescript", root / "typescript.js", "--json"], 69))
    assert report["code"] == "OAH_IMPACT_CALL_RUNTIME"
    compare("help before analysis", [*base, "--h"])
    compare("missing function option value", [target, "--call-sites"], 2)
    compare("invalid integer usage", [*base, "--top=one"], 2)
    compare("integer exceeds the reference digit limit", [*base, f"--top={'9' * 4301}"], 2)
    compare("ambiguous option usage", [*base, "--no"], 2)
    compare("negative count", [*base, "--top", "-1", "--json"], 1)
    compare("empty function name", [*base, "--call-sites=", "--json"], 1)
    compare("missing definition", base[1:], 1)
    compare("multiple definitions", [target, *base], 1)
    compare("compiler path requires call-sites", [target, "--typescript", typescript], 1)
    for flag, *value in [
        ("--changed-since", pinned),
        ("--strong-only",),
        ("--no-refresh",),
        ("--offline",),
        ("--no-rerank",),
        ("--task", "fixture"),
        ("--kind", "source"),
    ]:
        compare(f"{flag} is incompatible with --call-sites", [*base, flag, *value, "--json"], 1)
    print(f"{len(cases)} call-site comparisons passed against v1.7.14 ({oracle.RELEASE})")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="oah-impact-calls-oracle-", dir=Path.cwd()) as tmp:
        replay(Path(tmp).resolve(), Path.cwd(), Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve())
