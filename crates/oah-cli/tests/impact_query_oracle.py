import difflib
from importlib import import_module
import json
import os
from pathlib import Path
import shutil
import sys
import tempfile

oracle = import_module("impact_actions_oracle" if not __package__ else f"{__package__}.impact_actions_oracle")
RELEASE, checked, inventory, pinned_reference, run, write = (
    oracle.RELEASE, oracle.checked, oracle.inventory, oracle.pinned_reference, oracle.run, oracle.write)


def released_score_fixture(fixture_path, root):
    from unittest.mock import patch

    from oah import project_tools_jev as jev, secrets
    from oah.impact.query import Row
    from oah.rerank import typesafe

    example = json.loads(fixture_path.read_bytes())
    rows = [Row(binding, layer, kind, source, line, "fixture-target-canary", "fixture-detail-canary", 123)
            for binding, layer, kind, source, line in example["rows"]]
    files = {row.source for row in rows}
    config = write(root, ".oah/config.toml", b"[impact]\nrerank=true\n[rerank]\nenabled=true\n"
                   b"provider='typesafe'\nmax_candidates=4\ntimeout_seconds=2.5\n")
    fixed_env = dict(os.environ, TYPESAFE_API_KEY="fixture-environment-key")

    def order(**kwargs):
        return jev.order_impact(rows, root=root, files=files, env=fixed_env, **kwargs)

    expected_payload = {
        "model": "jev-latest",
        "state": {"task_kind": "impact",
                  "query": "Which of these weakly bound rows should be read first when a change is reviewed?",
                  "candidates": example["candidates"]},
        "questions": {f"c{i}": {"type": "noul",
                               "instructions": f"Is `candidates[{i}]` relevant to `query` for a `task_kind` task?",
                               "criteria": {"true": "The candidate directly helps answer or carry out the query.",
                                            "false": "The candidate is unrelated to the query, or only loosely related."}}
                      for i in range(len(example["candidates"]))},
    }
    answers = {f"c{i}": {"type": "noul", "noul": score} for i, score in enumerate(example["scores"])}
    with patch.object(typesafe, "_post_json", return_value=({"answers": answers}, None)) as post, \
            patch.object(secrets, "find", return_value=(secrets.MISSING, None)) as device_key:
        assert order() == (rows, "unused(no-consent)")
        assert order(offline=True) == (rows, "unused(offline)")
        post.assert_not_called()
        device_key.assert_not_called()
        prepared = jev.prepare(root, env=fixed_env)
        assert prepared["ok"], prepared
        enabled = jev.enable(root, token=prepared["token"], env=fixed_env)
        assert enabled["ok"], enabled

        expected = [rows[index] for index in example["order"]]
        assert order() == (expected, "used")
        post.assert_called_once()
        args, kwargs = post.call_args
        assert args == (typesafe.DEFAULT_URL, expected_payload)
        assert kwargs["timeout"] == 2.5
        assert kwargs["key"].reveal() == "fixture-environment-key"
        device_key.assert_not_called()

        for invalid in (1.01, -0.1, True, "0.8", None):
            post.return_value = ({"answers": {**answers, "c3": {"type": "noul", "noul": invalid}}}, None)
            assert order() == (rows, "unused(error:bad-response)")
        post.return_value = (None, "timeout")
        assert order() == (rows, "unused(error:timeout)")

        post.reset_mock()
        post.return_value = ({"answers": answers}, None)
        config.write_text("[rerank]\nmax_candidates=4\n", encoding="utf-8")
        assert order() == (rows, "unused(not-configured)")
        write(Path(fixed_env["OAH_HOME"]), "state/jev/auto.json", b'{"schema":1,"enabled":true}')
        assert order() == (rows, "unused(no key)")
        post.assert_not_called()
        device_key.assert_called_once()
        device_key.return_value = (secrets.PRESENT, secrets.Secret("fixture-device-key"))
        assert order() == (expected, "used")
        post.assert_called_once()
        assert post.call_args.kwargs["key"].reveal() == "fixture-device-key"
        post.reset_mock()
        config.write_text("[rerank]\nenabled=false\n", encoding="utf-8")
        assert order() == (rows, "unused(not-configured)")
        post.assert_not_called()


def replay(root, source, native):
    git_exe = shutil.which("git")
    assert git_exe, "the replay requires Git on PATH"
    git = Path(git_exe).resolve(strict=True)
    home = root / "home"
    home.mkdir()
    env = {key: os.environ[key] for key in ("PATH", "SYSTEMROOT", "WINDIR", "PATHEXT") if key in os.environ}
    env.update(HOME=str(home), USERPROFILE=str(home), OAH_HOME=str(home / "oah"),
               GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_SYSTEM=os.devnull,
               GIT_CEILING_DIRECTORIES=str(source), PYTHONUTF8="1", PYTHONIOENCODING="utf-8",
               COLUMNS="80", GIT_AUTHOR_DATE="2020-01-02T01:00:00+00:00",
               GIT_COMMITTER_DATE="2020-01-02T01:00:00+00:00")
    release, ref_env = pinned_reference(root, source, git, env)
    fixture = source / "crates/oah-core/src/project_tools/jev_project/impact/fixture.json"
    score_root = root / "score fixture"
    checked([sys.executable, "-B", __file__, "--released-score-fixture", fixture, score_root],
            root, dict(ref_env, OAH_HOME=str(root / "score device")))
    print("PASS archived Impact payload, order, statuses and blocked calls with a scripted provider", flush=True)
    git_only = root / "git-only"
    git_only.mkdir()
    if os.name == "nt":
        git_only = git.parent
    else:
        (git_only / "git").symlink_to(git)
    ref_state, native_state = root / "ref state", root / "native state"
    ref_env["OAH_STATE_DIR"] = str(ref_state)
    native_env = dict(env, PATH=str(git_only), OAH_STATE_DIR=str(native_state),
                      OPEN_AGENT_HARNESS_PYTHON=str(root / "absent-python"))
    assert all(shutil.which(name, path=native_env["PATH"]) is None for name in ("python", "python3", "uv"))

    repo = root / "work tree"
    repo.mkdir()

    def local_git(*args, cwd=repo):
        return checked([git, "-c", "core.autocrlf=false", "-c", "core.eol=lf", *args], cwd, env)

    local_git("init", "-q", "--object-format=sha1", "--initial-branch=topic", "--template=")
    local_git("config", "core.precomposeunicode", "true")

    def commit(message):
        local_git("add", ".")
        local_git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                  "-c", "commit.gpgsign=false", "commit", "-qm", message)
        return local_git("rev-parse", "HEAD").decode().strip()

    cases = []

    def compare(name, *args, code=0, cwd=repo, read_only=False):
        paths = [ref_state, native_state, repo / ".git" / "index", repo / ".git" / "refs"]
        before = [inventory(path) for path in paths] if read_only else None
        expected = run([*release, "impact", *args], cwd, ref_env)
        actual = run([native, "impact", *args], cwd, native_env)
        assert actual[0] == expected[0] == code and actual[2] == expected[2], (name, expected, actual)
        if expected[1].startswith(b"{"):
            expected_json, actual_json = json.loads(expected[1]), json.loads(actual[1])
            if actual_json != expected_json:
                def lines(value):
                    return json.dumps(value, indent=2, sort_keys=True, ensure_ascii=False).splitlines()

                diff = difflib.unified_diff(lines(expected_json), lines(actual_json), "released", "native")
                raise AssertionError(f"{name}\n" + "\n".join(diff))
        else:
            assert actual[1] == expected[1], (name, expected, actual)
        if read_only:
            assert before == [inventory(path) for path in paths], name
        cases.append(name)
        print(f"PASS {name}", flush=True)
        return actual[1]

    def compare_json(name, *args, **kwargs):
        return json.loads(compare(name, *args, "--json", **kwargs))

    target = "src/한글.py"
    missing = "src/없는파일.py"
    app = write(repo, target, b"item = 'local'\n")
    write(repo, ".gitignore", b"graphify-out/\n")
    config = write(repo, ".oah/config.toml", b"[impact]\nlimit=2\nmax_ambiguity=1\n"
                   b"sql_dialect='mysql'\nfallback_checks=['check fixture']\n"
                   b"ledger_globs=['.oah/tasks/**/GATE[S].md']\n")
    write(repo, "tests/test_query.py", f"python {target}\nmention {missing}\n".encode())
    write(repo, "docs/wiki/guide.md", f"[[{target}]]\n".encode())
    write(repo, "src/peer.py", b"pass\n")
    write(repo, "other/한글.py", b"pass\n")
    good_ledger = f"# Gates\n\n- [ ] G1: Verify\n  CHECK: python {target}\n  EXPECT: success\n".encode()
    ledger = write(repo, ".oah/tasks/one/deep/GATES.md", good_ledger)
    initial = commit("initial")

    compare("missing targets", code=1, read_only=True)
    compare("kind requires a task", target, "--kind=code", code=1, read_only=True)
    compare("invalid changed-since before map creation", "--changed-since=absent", code=1, read_only=True)
    compare("invalid ref before store creation", target, "--ref=absent", code=1, read_only=True)
    compare("missing map with no-refresh", target, "--no-refresh", code=69, read_only=True)
    compare("ref selects an ephemeral map and committed gates", target, "--ref=HEAD", "--json",
            read_only=True)
    compare("fresh query builds and emits full JSON", target, missing, "--json")
    assert "re-run (fallback)" in compare("full text from a subdirectory", app.name, cwd=app.parent).decode()
    compare("missing database refusal", "db_table:absent", "--json", code=1)
    compare("missing task refusal", "--task=absent", "--json", code=1)
    compare("escaping the repository", "../outside", "--json", code=1)
    missing_report = compare_json("missing path searches keep lexical hits", missing)
    assert any(row["source"] == "tests/test_query.py" for row in missing_report["rows"])
    report = compare_json("strong rows and brief disable flag", target, "--strong-only", "--no-rerank")
    assert report["rows"] and all(row["binding"] in ("pin", "exec") for row in report["rows"])
    assert report["rerank"] == "unused(disabled-by-brief)"

    nodes = [{"id": "app", "source_file": target.replace("/", "\\")},
             {"id": "peer", "path": "src/peer.py"}]
    edges = [{"source": "app", "target": "peer", "relation": "관계"}]
    for name, commit_value, graph_status in [
        ("current", initial, "analysed"), ("stale", "a" * 40, "stale"),
        ("unknown", "main", "stale-unknown"), ("no commit", None, "stale-unknown"),
    ]:
        graph = {"nodes": nodes, "edges": edges, "built_at_commit": commit_value}
        graph_path = write(repo, "graphify-out/graph.json", json.dumps(graph, ensure_ascii=False).encode())
        value = compare_json(f"{name} graph coverage in a ref query", target, "--ref=HEAD", read_only=True)
        assert value["scope"]["layers"]["graph"]["status"] == graph_status
    value = compare_json("graph relation is a reported row even at unknown freshness",
                         "src/peer.py", "--ref=HEAD", read_only=True)
    assert any(row["layer"] == "graph" and row["detail"] == "graph neighbour (관계)" for row in value["rows"])
    graph_path.write_bytes(json.dumps({"nodes": nodes + nodes[:1], "edges": edges}).encode())
    value = compare_json("duplicate graph node diagnostic", target)
    assert "duplicate node IDs" in value["scope"]["layers"]["graph"]["reason"]

    app.write_bytes(b"item = 'dirty'\n")
    write(repo, "untracked.txt", f"{target}\n".encode())
    compare("dirty no-refresh refusal", target, "--no-refresh", code=69, read_only=True)
    value = compare_json("changed-since includes worktree and untracked targets", f"--c={initial}")
    assert value["changed_since"]["files"] == [target, "untracked.txt"]
    assert value["changed_since"]["rerun"]
    compare("changed-since text", f"--changed-since={initial}")
    ledger.write_bytes(b"# Gates\n\n- [ ] G1: First\n- [ ] G1: Duplicate\n")
    compare("working invalid ledger refuses", target, "--json", code=69)
    compare("committed gates ignore invalid worktree edits", target, "--ref=HEAD", "--json", read_only=True)
    ledger.write_bytes(good_ledger)
    (repo / "untracked.txt").unlink()
    app.write_bytes(b"item = 'local'\n")

    for command, isolated_env in ((release, ref_env), ([native], native_env)):
        checked([*command, "start", "--task", "fixture", "--agent", "codex", "--scope", "src"],
                repo, isolated_env)
    value = compare_json("lease scope and kind selects known files", "--t=fixture", "--kind=code")
    assert value["targets"] == ["src/peer.py", target]
    value = compare_json("lease kind with no matches explains the empty selection",
                         "--task=fixture", "--kind=workflow")
    assert not value["targets"] and any("OAH_SCOPE_NO_MATCH" in warning for warning in value["warnings"])

    local_git("checkout", "-qb", "lineage")
    write(repo, "src/branch_only.py", f"see {target}\nsee {missing}\n".encode())
    write(repo, "schema/branch.sql", b"CREATE TABLE branch_accounts (id int);\n")
    branch_head = commit("upstream")
    remote = root / "local origin"
    local_git("clone", "--bare", "--quiet", "--single-branch", "--branch", "lineage",
              str(repo), str(remote), cwd=root)
    local_git("checkout", "-q", "topic")
    local_git("remote", "add", "origin", str(remote))
    compare("offline without a fetched branch", target, "--offline", "--json")
    write(repo, "schema/local.sql", b"CREATE TABLE local_accounts (id int);\n")
    topic = commit("local DB")
    value = compare_json("fetched branch and worktree yield both DB identities", target, "db_table:branch_accounts")
    assert value["maps"]["default_branch"]["commit"] == branch_head
    assert value["db_impact"]["maps"]["worktree"]["commit"] == topic
    assert any(row["found_in"] == "default-branch" for row in value["rows"])
    compare("unchanged remote map and full dual-map text", target)
    value = compare_json("offline dual query uses saved mirror for missing-target searches", missing, "--offline")
    assert any(row["found_in"] == "default-branch" and row["source"] == "src/branch_only.py"
               for row in value["rows"])
    compare("fresh local map and stale branch with no-refresh", target, "--no-refresh", "--json")
    compare("unknown entity with both maps present", "db_table:absent", "--offline", "--json", code=1)
    value = compare_json("changed-since ref excludes the worktree and uses pinned commit", f"--ref={topic}",
                         f"--changed-since={initial}", "--offline")
    assert value["changed_since"]["files"] == ["schema/local.sql"]

    local_git("checkout", "-q", "lineage")
    write(repo, "docs/upstream.txt", f"new branch reference to {target}\n".encode())
    newer = commit("advance origin")
    local_git("fetch", "-q", str(repo), "lineage:refs/heads/lineage", cwd=remote)
    local_git("checkout", "-q", "topic")
    value = compare_json("branch advancement reports the refreshed map", target)
    branch = value["maps"]["default_branch"]
    assert branch["commit"] == newer and branch["map"]["action"] == "refreshed"

    config.write_bytes(config.read_bytes() + b"refresh_default_branch=false\n")
    compare("configured default-branch refresh disablement", target, "--json")
    write(repo, "schema/warning1.sql", b"/*!50001 CREATE VIEW one AS SELECT * FROM local_accounts */;\n")
    write(repo, "schema/warning2.sql", b"/*!50001 CREATE VIEW two AS SELECT * FROM local_accounts */;\n")
    commit("SQL coverage fixture")
    if os.name != "nt":
        (repo / "한글-link").symlink_to(target)
    value = compare_json("query coverage warnings and gaps", target)
    regions = [gap for gap in value["scope"]["unanalysed"]
               if gap["kind"] == "sql-unparsed" and "executable comment" in gap["reason"]]
    assert len(regions) == 2, value["scope"]["unanalysed"]
    if os.name != "nt":
        assert any(gap.get("file") == "한글-link" for gap in value["scope"]["unanalysed"])
    compare("query summarizes repeated SQL coverage warnings in text", target)

    deterministic_config = config.read_bytes()
    config.write_bytes(deterministic_config + b"rerank=true\n\n[rerank]\nenabled=true\nprovider='typesafe'\n")
    value = compare_json("configured scoring stays offline", target, "--offline")
    assert value["rerank"] == "unused(offline)"
    for isolated_env in (ref_env, native_env):
        isolated_env["TYPESAFE_API_KEY"] = "fixture-environment-key"
    value = compare_json("configured scoring requires consent even with an environment key",
                         target, "--no-refresh", read_only=True)
    assert value["rerank"] == "unused(no-consent)"
    deterministic = compare_json("disabled scoring keeps every row, origin and DB digest",
                                 target, "--no-refresh", "--no-rerank", read_only=True)
    assert deterministic == {**value, "rerank": "unused(disabled-by-brief)"}
    write(Path(native_env["OAH_HOME"]), "state/jev/auto.json", b'{"schema":1,"enabled":true}')
    config.write_bytes(deterministic_config)
    value = compare_json("auto scoring still requires consent", target)
    assert value["rerank"] == "unused(no-consent)"
    value = compare_json("offline suppresses automatic scoring", target, "--offline", "--no-refresh", read_only=True)
    assert value["rerank"] == "unused(not-enabled)"
    config.write_bytes(deterministic_config + b"rerank=false\n")
    value = compare_json("project opt-out suppresses automatic scoring", target)
    assert value["rerank"] == "unused(not-enabled)"
    print(f"{len(cases)} native query comparisons passed against v1.7.14 ({RELEASE})")


if __name__ == "__main__":
    if sys.argv[1] == "--released-score-fixture":
        released_score_fixture(*(Path(arg) for arg in sys.argv[2:]))
    else:
        with tempfile.TemporaryDirectory(prefix="oah-impact-query-oracle-", dir=Path.cwd()) as temp:
            replay(Path(temp).resolve(), Path.cwd(), Path(sys.argv[1]).resolve())
