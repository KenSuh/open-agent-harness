import datetime as dt
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile


RELEASE = "a02ace8a61a86562eced2d32a093739584f47150"
TREE = "0e531d129f81cfdb063115d017f23a641cbbd966"
UTF8 = ["-X", "utf8", "-B", "-S"]
CAPABILITY = "mcp:fixture/lookup"


def write(path, value):
    path.write_bytes(json.dumps(value, ensure_ascii=False, allow_nan=False).encode("utf-8"))


def replay(source, native, fixture):
    executable = shutil.which("git")
    assert executable, "Git is required for the isolated fixture"
    git = Path(executable).absolute()
    home, work, temp = (fixture / name for name in ("home é", "work ツ", "tmp"))
    for folder in (home, work, temp, home / "template"):
        folder.mkdir()
    env = {key: os.environ[key] for key in ("SYSTEMROOT", "WINDIR", "COMSPEC", "PATHEXT") if key in os.environ}
    env.update(
        PATH=str(git.parent), HOME=str(home), USERPROFILE=str(home), XDG_CONFIG_HOME=str(home / "xdg"),
        APPDATA=str(home / "appdata"), LOCALAPPDATA=str(home / "local"), OAH_HOME=str(home / "oah"),
        TMPDIR=str(temp), TEMP=str(temp), TMP=str(temp), GIT_CONFIG_NOSYSTEM="1",
        GIT_CONFIG_GLOBAL=os.devnull, GIT_TEMPLATE_DIR=str(home / "template"),
        GIT_CEILING_DIRECTORIES=str(fixture), COLUMNS="80", NO_COLOR="1",
    )

    def git_run(cwd, *args):
        return subprocess.run([git, *args], cwd=cwd, env=env, capture_output=True, check=True, timeout=20).stdout

    assert git_run(source, "rev-parse", f"{RELEASE}:src/oah").decode().strip() == TREE
    archive = git_run(source, "archive", RELEASE, "src/oah")
    release_src = fixture / "release/src"
    with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
        tar.extractall(release_src.parent, filter="data")
    git_run(work, "init", "-q")

    sys.path.insert(0, str(release_src))
    from oah.capabilities import plan
    from oah.discovery import store
    from oah.discovery.records import RecordRefusal

    reference = [sys.executable, *UTF8, "-m", "oah"]
    reference_env = dict(env, PYTHONPATH=str(release_src))
    python_state, rust_state = fixture / "state-python", fixture / "state-rust"
    inputs = fixture / "inputs"
    inputs.mkdir()
    request_file, invocation_file, payload_file = (inputs / n for n in ("request.json", "call.json", "payload.txt"))
    args = ["--request", request_file, "--capability", CAPABILITY,
            "--result-file", payload_file, "--invocation", invocation_file]
    now = dt.datetime.now(dt.timezone.utc).replace(microsecond=0)
    expiry = now + dt.timedelta(minutes=5)
    task = {"task": "fixture", "intent": {"id": "fixture", "revision": 1, "digest": store.digest("intent")},
            "lease": {"id": "fixture", "generation": 1}}
    need = {"capability_id": CAPABILITY, "required": True, "origin": "skill", "class": None, "by": ["skill:fixture"]}
    need["id"] = store.digest({key: need[key] for key in ("capability_id", "required", "origin")})
    request = plan.relay_request(
        prep=store.digest("fixture-preparation"), task=task, design=None,
        target={"engine": "claude", "stage": "initial", "route": "process"}, need=need,
        entry={"entry_digest": store.digest("entry"), "schema": {"sha256": store.digest("schema")},
               "permission": {"effects": ["read-local"]}, "source": {"expires_at": expiry.isoformat()}},
        parent={"digest": store.digest("fixture-parent"), "expires_at": expiry.isoformat()}, now=now,
    )
    invocation = {"outcome": "ok", "at": now.isoformat(), "arguments_digest": store.digest("fixture arguments")}
    payload = "Lookup result é 🐈\r\n\tSecond line\n".encode("utf-8")
    comparisons = []

    def snapshot(state):
        return {path.relative_to(state).as_posix(): path.read_bytes()
                for path in state.rglob("*.json") if path.is_file()}

    def compare(label, expected, argv=None, *, worker=False, cwd=work, changes=False):
        before = snapshot(rust_state)
        results = []
        for cli, cli_env, state in (
            (reference, reference_env, python_state), ([native], env, rust_state),
        ):
            cmd = [*cli, "capabilities", "relay", *(args + ["--json"] if argv is None else argv)]
            run_env = dict(cli_env, OAH_STATE_DIR=str(state))
            if worker:
                run_env["OAH_WORKER"] = "1"
            proc = subprocess.run(cmd, cwd=cwd, env=run_env, capture_output=True, timeout=20)
            stdout, stderr = proc.stdout, proc.stderr
            if os.name == "nt":
                assert all(b"\n" not in data.replace(b"\r\n", b"") for data in (stdout, stderr)), label
            result = (proc.returncode, stdout.replace(b"\r\n", b"\n"), stderr.replace(b"\r\n", b"\n"))
            assert result[0] == expected, (label, cli, result)
            results.append(result)
        assert results[0] == results[1], (label, results)
        assert snapshot(python_state) == snapshot(rust_state), label
        assert changes == (before != snapshot(rust_state)), label
        comparisons.append(label)
        return results[1][1]

    compare("help", 0, ["--help"])
    compare("missing flags", 2, [])
    compare("missing option value", 2, ["--request", "--json"])
    compare("worker refuses before finding the repository or any file", 1, cwd=home, worker=True)
    compare("outside a repository", 69, cwd=home)
    compare("missing request file", 1)
    compare("directory input", 1, args + ["--request", inputs, "--json"])
    write(request_file, request)
    write(invocation_file, invocation)
    payload_file.write_bytes(payload)
    stored = json.loads(compare("store unicode text and exact record bytes", 0, changes=True))
    id = stored["id"]
    record_path = Path("skills", "relays", f"{id[7:]}.json")
    before = (rust_state / record_path).stat().st_mtime_ns
    assert json.loads(compare("repeat returns present", 0)) == dict(stored, word="present")
    assert (rust_state / record_path).stat().st_mtime_ns == before
    compare("human readout", 0, args)
    compare("mismatched capability", 1, args + ["--capability", "mcp:fixture/other"])
    compare("unrecognized argument", 2, args + ["--unknown"])

    for label, updates in (
        ("stale policy", {"policy_digest": store.digest("different policy")}),
        ("expired request", {"expires_at": now.isoformat()}),
        ("naive request expiry", {"expires_at": expiry.replace(tzinfo=None).isoformat()}),
        ("rejected bound", {"max_bytes": 65_537}),
        ("boolean bound", {"max_bytes": True}),
        ("request-specific result bound", {"max_bytes": 2}),
    ):
        write(request_file, store.with_id(dict(request, **updates)))
        compare(label, 1)
    write(request_file, dict(request, task="changed after sealing"))
    compare("request digest mismatch", 1)
    write(request_file, dict(request, unexpected=True))
    compare("unknown request field", 1)
    write(request_file, request)

    for label, value in (
        ("naive invocation", dict(invocation, at=now.replace(tzinfo=None).isoformat())),
        ("invalid timestamp", dict(invocation, at="sometime")),
        ("invalid attestation shape", dict(invocation, source="host-observed")),
        ("invalid outcome", dict(invocation, outcome="unknown")),
        ("malformed argument digest", dict(invocation, arguments_digest="sha256:fixture")),
    ):
        write(invocation_file, value)
        compare(label, 1)
    for label, data in (
        ("duplicate key", b'{"x":1,"x":2}'),
        ("non-finite number", b'{"x":1e1000}'),
        ("wide integer limit", b'{"x":123456789012345678901}'),
        ("depth limit", b"[" * 33 + b"]" * 33),
        ("oversized input JSON", b" " * ((2 << 20) + 1)),
        ("invalid JSON UTF-8", b"\xff"),
    ):
        invocation_file.write_bytes(data)
        compare(label, 1)
    write(invocation_file, invocation)

    for label, data in (
        ("oversized payload", b"A" * 70_000),
        ("invalid payload UTF-8", b"\xff"),
        ("block marker", "first\n\u2003\t<!-- OaH:fixture -->".encode("utf-8")),
        ("privacy home path", b"/home/synthetic-fixture/document"),
        ("privacy key marker", b"-----BEGIN PRIVATE KEY-----"),
        ("privacy environment assignment", b"FAKE_TOKEN=synthetic-value"),
        ("privacy keychain command", b"security find-generic-password"),
    ):
        payload_file.write_bytes(data)
        compare(label, 1)
    payload_file.write_bytes(payload)

    denied_ids = []
    for outcome in ("error", "denied"):
        write(invocation_file, dict(invocation, outcome=outcome))
        denied_ids.append(json.loads(compare(f"store {outcome} as evidence", 0, changes=True))["id"])
    write(invocation_file, invocation)

    write(request_file, store.with_id(dict(request, task=dict(task, extras=[10**20 - 1, -10**20 + 1, 1e-7]))))
    compare("wide integers and floats in the task fingerprint", 0, changes=True)
    write(request_file, request)
    payload_file.write_bytes(b"x" * 65_536)
    compare("exact maximum payload", 0, changes=True)
    payload_file.write_bytes(payload)
    empty = inputs / "empty.txt"
    empty.touch()
    compare("empty payload", 0, args + ["--result-file", empty, "--json"], changes=True)

    record = json.loads((python_state / record_path).read_bytes())
    blob_path = Path("skills", "relay-payloads", f"{record['payload']['blob_ref'][7:]}.json")
    cases = []

    def load_case(name, state, ref=id, at=now):
        before = snapshot(state)
        try:
            record, text = plan.load(state, ref, now=at)
            result = {"record": record, "text": text}
        except plan.CapabilityRefused as exc:
            result = {"refused": str(exc)}
        except RecordRefusal as exc:
            result = {"recorded": str(exc)}
        assert snapshot(state) == before
        cases.append({"name": name, "state": state.relative_to(fixture).as_posix(), "id": ref,
                      "at": at.isoformat(), **result})

    load_case("load clean Python store", python_state)
    load_case("load clean native store", rust_state)
    load_case("exact expiry", rust_state, at=expiry)
    for outcome, refused_id in zip(("error", "denied"), denied_ids):
        load_case(f"stored {outcome}", rust_state, refused_id, expiry)
    load_case("invalid reference", rust_state, "invalid")
    load_case("missing result", fixture / "missing")

    for name, path, change in (
        ("missing blob", blob_path, lambda path: path.unlink()),
        ("changed record", record_path, lambda path: write(path, dict(record, expiry="changed"))),
        ("changed blob", blob_path, lambda path: write(path, dict(json.loads(path.read_bytes()), text="edited"))),
        ("record is a directory", record_path, lambda path: (path.unlink(), path.mkdir())),
    ):
        state = fixture / name
        shutil.copytree(rust_state, state)
        change(state / path)
        load_case(name, state)

    for name, changes in (
        ("bad attestation", {"attestation": "unverified"}),
        ("bad invocation time", {"invocation": dict(record["invocation"], at="bad")}),
        ("bad payload binding", {"payload": dict(record["payload"], bytes=len(payload) + 1)}),
    ):
        edited = store.with_id(dict(record, **changes))
        ref = edited["id"]
        for state in (python_state, rust_state):
            write(state / record_path.with_name(f"{ref[7:]}.json"), edited)
        load_case(name, rust_state, ref)

    for state in (python_state, rust_state):
        write(state / record_path, dict(record, attestation="edited"))
    compare("ingest refuses to replace an edited record", 1)
    for state in (python_state, rust_state):
        (state / record_path).write_bytes(store.canonical(record))
    compare("existing record with equivalent JSON stays untouched", 0)

    concurrent_state = fixture / "concurrent"
    command = [native, "capabilities", "relay", *args, "--json"]
    workers = [subprocess.Popen(command, cwd=work, env=dict(env, OAH_STATE_DIR=str(concurrent_state)),
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE) for _ in range(4)]
    words = []
    for worker in workers:
        out, err = worker.communicate(timeout=20)
        assert worker.returncode == 0 and not err, (out, err)
        receipt = json.loads(out)
        assert receipt["id"] == id
        words.append(receipt["word"])
    assert sorted(words) == ["present", "present", "present", "stored"], words
    assert (concurrent_state / record_path).read_bytes() == (
        json.dumps(record, ensure_ascii=False, sort_keys=True, indent=1) + "\n"
    ).encode("utf-8")
    assert (concurrent_state / blob_path).read_bytes() == (python_state / blob_path).read_bytes()

    write(fixture / "expected.json", {"comparisons": comparisons, "loads": cases, "task": task, "need": need})


if __name__ == "__main__":
    replay(*(Path(value) for value in sys.argv[1:]))
