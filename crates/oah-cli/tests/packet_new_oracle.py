import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import unicodedata

from .packet_check_oracle import DESIGNS, RELEASE, SOURCE_TREE, capture, checked


AUDITED_CLI = (
    "import runpy, sys\n"
    "def reject_network(event, args):\n"
    "    if event.startswith('socket.'):\n"
    "        raise AssertionError('the fixture attempted a network operation')\n"
    "sys.addaudithook(reject_network)\n"
    "runpy.run_module('oah', run_name='__main__')\n"
)
STATE = ".git/oah/"
EVENTS = STATE + "events.jsonl"
TELEMETRY = STATE + "skills-telemetry.jsonl"


def snapshot(repo):
    return {path.relative_to(repo).as_posix(): path.read_bytes() if path.is_file() else None
            for path in repo.rglob("*")}


def remove_fixture_tree(root):
    def retry_readonly(remove, path, error):
        if os.name != "nt" or not isinstance(error, PermissionError):
            raise error
        mode = os.lstat(path).st_mode
        if not stat.S_ISREG(mode) or mode & stat.S_IWRITE:
            raise error
        os.chmod(path, mode | stat.S_IWRITE)
        remove(path)

    shutil.rmtree(root, onexc=retry_readonly)


def stable_events(data, common, task):
    events = [json.loads(line) for line in data.splitlines()]
    assert [event["origin"]["status"] for event in events] == ["pending", "linked"], events
    first, last = events
    identity = first["task_identity"]
    assert identity == last["task_identity"] and identity["task_id"] == task, events
    common = unicodedata.normalize("NFC", common.resolve().as_posix())
    assert identity["repo_common_identity"] == "sha256:" + hashlib.sha256(common.encode()).hexdigest()
    assert re.fullmatch(r"[0-9a-f]{32}", identity["task_instance_id"]), identity
    identity["task_instance_id"] = last["task_identity"]["task_instance_id"] = "<instance>"
    operation = first["origin"]["operation_id"]
    assert operation == last["origin"]["operation_id"] and re.fullmatch(r"[0-9a-f]{16}", operation)
    assert first["transaction_id"] != last["transaction_id"], events
    for event in events:
        assert event["event"] == "design_origin" and event["design_schema"] == 2, event
        assert event["agent"] == "oah" and event["lease_id"] is None, event
        assert event["origin"]["problem_code"] is None, event
        assert event["origin"]["packet_source"] == f".oah/tasks/{task}/PACKET.md", event
        assert re.fullmatch(r"[0-9a-f]{32}", event["transaction_id"]) and event["ts"].endswith("Z"), event
        event["origin"]["operation_id"] = "<operation>"
        event.update(ts="<timestamp>", transaction_id="<transaction>")
    return events


def replay(fixture, source, native, git):
    repo = fixture / "ordinary repo"
    home = fixture / "fixture home"
    backup = fixture / "repo backup"
    (repo / "src").mkdir(parents=True)
    home.mkdir()
    env = {name: os.environ[name] for name in ("PATH", "SYSTEMROOT", "WINDIR", "TMP", "TEMP") if name in os.environ}
    env.update(HOME=str(home), USERPROFILE=str(home), APPDATA=str(home), LOCALAPPDATA=str(home),
               XDG_CONFIG_HOME=str(home), XDG_DATA_HOME=str(home), OAH_HOME=str(home / "oah"),
               OAH_KIT_DIR=str(home / "empty kit"), GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1",
               GIT_CONFIG_SYSTEM=os.devnull, GIT_ALLOW_PROTOCOL="", GIT_TERMINAL_PROMPT="0",
               GIT_AUTHOR_DATE="2020-01-02T01:00:00+00:00", GIT_COMMITTER_DATE="2020-01-02T01:00:00+00:00",
               PYTHONIOENCODING="utf-8", PYTHONUTF8="1", COLUMNS="80", OAH_STATE_DIR=str(repo / ".git/oah"))
    python = [sys.executable, "-S", "-B"]
    ref_env = dict(env, PYTHONPATH=str(source / "src"))
    reference = [*python, "-c", AUDITED_CLI]
    assert checked([*reference, "--version"], cwd=home, env=ref_env).strip() == "oah 1.7.14"
    native_env = dict(env, OPEN_AGENT_HARNESS_PYTHON=str(home / "missing-python"))
    cases = []

    def run_git(*args):
        return checked([git, "-c", "core.autocrlf=false", "-c", "core.eol=lf",
                        "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                        "-c", "commit.gpgsign=false", *args], cwd=repo, env=env)

    def write(name, data):
        path = repo / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
        return path

    def compare(name, args, code, marker, *, cwd=repo, task=None, linked=False, worker=False):
        before = snapshot(repo)
        shutil.copytree(repo, backup)
        actuals = []
        for launcher, child_env in ((reference, ref_env), ([str(native)], native_env)):
            child_env = dict(child_env, OAH_WORKER="1") if worker else child_env
            result = capture([*launcher, "packet", *args], cwd=cwd, env=child_env)
            after = snapshot(repo)
            assert result["code"] == code and marker in result["stdout"] + result["stderr"], (name, result)
            delta = {path: data for path, data in after.items() if path not in before or before[path] != data}
            assert before.keys() <= after.keys(), (name, "files removed")
            if task is None and not worker:
                assert not delta, (name, "unexpected writes", delta.keys())
            else:
                packet = f".oah/tasks/{task}/PACKET.md"
                text = delta.get(packet)
                if worker:
                    assert TELEMETRY in delta and all(path == TELEMETRY or path.startswith(STATE + "impact/")
                                                      for path in delta), (name, delta.keys())
                else:
                    assert isinstance(text, bytes) and packet not in before and b"Status: draft " in text, name
                    assert all(path == packet or data is None or path.startswith(STATE)
                               for path, data in delta.items()), (name, delta.keys())
                if linked:
                    assert isinstance(text, bytes), name
                    old_events = before.get(EVENTS) or b""
                    raw_events = delta[EVENTS]
                    assert isinstance(raw_events, bytes) and raw_events.startswith(old_events), name
                    events = stable_events(raw_events[len(old_events):], repo / ".git", task)
                    assert events[1]["origin"]["packet_design"]["digest"].encode() in text, name
                    delta[EVENTS] = events
                if TELEMETRY in delta:
                    old_rows = before.get(TELEMETRY) or b""
                    raw_rows = delta[TELEMETRY]
                    assert isinstance(raw_rows, bytes) and raw_rows.startswith(old_rows), name
                    rows = [json.loads(line) for line in raw_rows[len(old_rows):].splitlines()]
                    for row in rows:
                        assert row.pop("at").endswith("Z"), row
                    delta[TELEMETRY] = rows
                for path in delta:
                    if path.startswith(STATE + "impact/maps/") and path.endswith(".json"):
                        raw_map = delta[path]
                        assert isinstance(raw_map, bytes), path
                        data = json.loads(raw_map)
                        assert "updated_at" in data and data["manifest"]["head"] == run_git("rev-parse", "HEAD").strip()
                        del data["updated_at"]
                        delta[path] = data
            actuals.append((result, delta))
            if launcher == reference:
                remove_fixture_tree(repo)
                backup.rename(repo)
        (expected, expect_delta), (actual, actual_delta) = actuals
        assert expected == actual, (name, expected, actual)
        assert expect_delta.keys() == actual_delta.keys(), (name, expect_delta.keys(), actual_delta.keys())
        for path, data in expect_delta.items():
            assert data == actual_delta[path], (name, path, data, actual_delta[path])
        file_hashes = {path: hashlib.sha256(data).hexdigest()
                       for path, data in actual_delta.items() if isinstance(data, bytes)}
        cases.append(dict(name=name, **actual, changed=sorted(actual_delta), sha256=file_hashes))
        print(f"PASS {name}", flush=True)
        return actual

    run_git("init", "-qb", "main", "--template=", "--object-format=sha1")
    compare("group help", ["--help"], 0, "scaffold a draft packet", cwd=home)
    compare("new help", ["new", "--help"], 0, "--design-revision N", cwd=home)
    compare("new short help", ["new", "-h"], 0, "--design-revision N", cwd=home)
    compare("outside a repository", ["new", "outside"], 69, "OAH_NOT_A_REPO", cwd=home)
    compare("blank scope in an unborn repository", ["new", "blank"], 0,
            "impact=unavailable(no commits yet)", task="blank")

    config = write(".oah/config.toml", b'[stages]\nbuild = "codex"\ninitial = "claude"\n')
    write(".agents/skills/tdd/SKILL.md", b"---\nname: tdd\ndescription: Fixture.\n---\nTests.\n")
    write("src/example.rs", b"pub fn example() {}\n")
    run_git("add", ".")
    run_git("commit", "-qm", "initial")
    result = compare("warning order and fresh map build", ["new", "warn", "--no-rerank"], 0, "impact=map built", task="warn")
    warnings = [line.split(":")[0] for line in result["stderr"].splitlines()]
    assert warnings == ["warning OAH_STAGES_LEGACY_IGNORED", "warning OAH_SCOPE_EMPTY", "OAH_DESIGN_UNJUDGED"], result
    write(STATE + "difficulty/overrides/design.json", b"{}\n")
    result = compare("scope and axes from a nested directory",
                     ["new", "overrides", "--scope", "./src", "--scope", "SRC", "--scope", "src/example.rs",
                      "--kind", "security", "--intensity", "high", "--reasoning", "xhigh", "--risk", "critical", "--no-rerank"],
                     0, "OAH_PACKET_CREATED .oah/tasks/overrides/PACKET.md", cwd=repo / "src", task="overrides")
    assert "OAH_DESIGN_UNJUDGED" not in result["stderr"], result
    packet = (repo / ".oah/tasks/overrides/PACKET.md").read_bytes()
    assert b"- src\n- src/example.rs\n" in packet and b"- review: kind=review intensity=high" in packet
    compare("existing packet takes precedence over invalid link",
            ["new", "overrides", "--design-revision", "100"], 1, "OAH_PACKET_EXISTS")
    (repo / ".oah/tasks/collision/PACKET.md").mkdir(parents=True)
    compare("directory at packet path", ["new", "collision"], 1, "OAH_PACKET_EXISTS")
    compare("revision requires a design", ["new", "refused", "--design-revision", "2"], 1, "OAH_USAGE")
    compare("bad task", ["new", "bad task"], 1, "OAH_TASK_INVALID")
    write("src/example.rs", b"pub fn example() {}\npub fn next() {}\n")
    run_git("commit", "-qam", "change a mapped input")
    compare("refresh map after a tracked input changes", ["new", "refresh", "--no-rerank"], 0,
            "impact=map refreshed", task="refresh")

    for name in ("accepted", "draft", "invalid", "behind", "latest", "unaccepted"):
        write(f".oah/tasks/design-{name}/PACKET.md", b"# Design fixture\n")
    checked([*python, "-c", DESIGNS], cwd=repo, env=ref_env)
    run_git("add", ".")
    run_git("commit", "-qm", "design records")
    design = ["--design", "sample/search", "--no-rerank", "--scope", "src"]
    compare("accepted link", ["new", "linked", *design], 0, "(accepted)", task="linked", linked=True)
    compare("explicit draft link", ["new", "draft", *design, "--design-revision", "2"], 0,
            "(draft: oah start waits until revision 2 is accepted)", task="draft", linked=True)
    compare("default link with no accepted revision",
            ["new", "unaccepted", "--design", "sample/archive", "--no-rerank"], 0,
            "(draft: oah start waits until revision 1 is accepted)", task="unaccepted", linked=True)
    compare("missing design revision", ["new", "absent", *design, "--design-revision", "999"], 1, "OAH_DESIGN_NOT_FOUND")
    compare("invalid design revision", ["new", "absent", *design, "--design-revision", "-1"], 1, "OAH_DESIGN_ID_INVALID")
    compare("worker cannot publish a link", ["new", "worker", *design], 1, "OAH_WORKER_LEASE_REFUSED", worker=True)
    page = repo / "docs/wiki/designs/sample/sample--search.md"
    original_page = page.read_bytes()
    page.write_bytes(original_page + b"An unregistered edit.\n")
    compare("unregistered design edit", ["new", "edited", *design], 1, "OAH_DESIGN_UNREGISTERED_EDIT")
    page.write_bytes(original_page)

    def compete(kind):
        return capture([str(native), "packet", "new", "race", *design, "--kind", kind], cwd=repo, env=native_env)

    kinds = ["docs", "security"]
    with ThreadPoolExecutor(max_workers=2) as pool:
        contenders = list(pool.map(compete, kinds))
    assert sorted(item["code"] for item in contenders) == [0, 1], contenders
    winner = next(kind for kind, item in zip(kinds, contenders) if item["code"] == 0)
    loser = next(item for item in contenders if item["code"] == 1)
    assert loser["stdout"] == "" and loser["stderr"].startswith("OAH_PACKET_EXISTS:"), loser
    race_bytes = (repo / ".oah/tasks/race/PACKET.md").read_bytes()
    assert f"- initial: kind={winner} ".encode() in race_bytes, contenders
    events = [json.loads(line) for line in (repo / EVENTS).read_bytes().splitlines()]
    statuses = [event["origin"]["status"] for event in events if event["task"] == "race"]
    assert statuses in (["pending", "linked"], ["pending", "linked", "pending", "error"]), statuses
    print("PASS native concurrent linked creation", flush=True)

    config.write_bytes(b"[impact]\nnot_an_impact_setting = true\n")
    compare("map refresh refuses invalid current input", ["new", "stale", "--no-rerank"], 69, "OAH_IMPACT_STALE")
    return cases, dict(winner=winner, results=contenders, origin_statuses=statuses,
                       sha256=hashlib.sha256(race_bytes).hexdigest())


def main():
    parser = argparse.ArgumentParser(description="Compare packet new with pinned public v1.7.14")
    parser.add_argument("--native", required=True, type=Path)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    git = shutil.which("git")
    assert git is not None, "Git is required for the offline replay"
    checkout = Path(__file__).resolve().parents[3]
    assert checked([git, "-C", checkout, "rev-parse", f"{RELEASE}:src/oah"]).strip() == SOURCE_TREE
    archive = subprocess.check_output([git, "-C", checkout, "archive", "--format=tar", RELEASE, "src/oah"])
    fixture = Path(tempfile.mkdtemp(prefix="oah-packet-new-")).resolve()
    try:
        source = fixture / "source"
        with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
            tar.extractall(source, filter="data")
        cases, race = replay(fixture, source, args.native.resolve(), git)
    finally:
        remove_fixture_tree(fixture)
    if args.output:
        args.output.write_text(json.dumps(dict(release=RELEASE, source_tree=SOURCE_TREE, cases=cases, race=race),
                                          ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(f"{len(cases)} packet calls matched pinned v1.7.14")


if __name__ == "__main__":
    main()
