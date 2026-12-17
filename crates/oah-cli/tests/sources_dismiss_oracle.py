from datetime import datetime, timezone
import io
import json
import os
from pathlib import Path
import shutil
import sys
import tarfile
import tempfile

from .sources_read_oracle import RELEASE, TREE, checked, inventory, run, write
from .sources_registry_oracle import hold_lock


def replay(root, source_repo, native):
    git = shutil.which("git")
    assert git
    env = {key: os.environ[key] for key in ("PATH", "SYSTEMROOT", "WINDIR") if key in os.environ}
    env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_CEILING_DIRECTORIES=str(root),
               GIT_TERMINAL_PROMPT="0", GIT_ALLOW_PROTOCOL="", PYTHONUTF8="1", PYTHONIOENCODING="utf-8", COLUMNS="80")
    assert checked([git, "rev-parse", f"{RELEASE}:src/oah"], source_repo, env).decode().strip() == TREE
    archive = checked([git, "-c", "core.autocrlf=false", "-c", "core.eol=lf", "archive", RELEASE, "src/oah"],
                      source_repo, env)
    with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
        tar.extractall(root / "release", filter="data")
    reference = [sys.executable, "-B", "-m", "oah"]
    env["PYTHONPATH"] = str(root / "release/src")

    state = Path("synthetic repo/.git/oah/sources")
    document = state / "dismissals.json"
    lock = state / "sources.lock"

    class Fixture:
        def __init__(self, name, command):
            self.root = root / name
            self.home = self.root / "empty home"
            self.repo = self.root / "synthetic repo"
            self.home.mkdir(parents=True)
            self.repo.mkdir()
            self.command = command
            self.env = dict(env, HOME=str(self.home), USERPROFILE=str(self.home), OAH_HOME=str(self.home / "oah"),
                            XDG_CONFIG_HOME=str(self.home / "config"), XDG_STATE_HOME=str(self.home / "state"),
                            XDG_CACHE_HOME=str(self.home / "cache"))
            if name == "native":
                self.env["OPEN_AGENT_HARNESS_PYTHON"] = str(self.home / "missing/python.exe")
            checked([git, "init", "-q", "--template="], self.repo, self.env)

        def call(self, args, *, outside=False):
            code, out, err = run([*self.command, *args], self.home if outside else self.repo, self.env)
            return code, out, err.replace(str(self.root).encode(), b"<fixture>")

        def files(self):
            entries = inventory(self.root)
            for path, item in entries.items():
                if item[0] == "bytes":
                    stat = (self.root / path).stat()
                    entries[path] = (*item, stat.st_mtime_ns, stat.st_ino)
            return entries

    fixtures = Fixture("oracle", reference), Fixture("native", [native])
    legacy, rust = fixtures
    assert legacy.call(["--version"], outside=True)[1].strip() == b"oah 1.7.14"
    written = set()
    count = 0

    def seed(data):
        written.clear()
        for fixture in fixtures:
            write(fixture.root / document, data)

    def compare(name, args, code=0, *, saved=None, changed=(), outside=False, busy=False):
        nonlocal count
        results, documents = [], []
        for fixture in fixtures:
            before = fixture.files()
            start = datetime.now(timezone.utc).replace(microsecond=0)
            if busy:
                with hold_lock(fixture.root / lock):
                    result = fixture.call(args, outside=outside)
            else:
                result = fixture.call(args, outside=outside)
            end = datetime.now(timezone.utc).replace(microsecond=0)
            after = fixture.files()
            delta = {path for path in before.keys() | after.keys() if before.get(path) != after.get(path)}
            assert result[0] == code, (name, fixture.root.name, result)
            assert delta == set(changed) | ({document} if saved else set()), (name, fixture.root.name, delta)
            if saved:
                key, reason = saved
                if document in before and before[document][-1] and after[document][-1]:
                    assert before[document][-1] != after[document][-1], (name, fixture.root.name, "not replaced")
                raw = after[document][1]
                data = json.loads(raw)
                expected_bytes = (json.dumps(data, ensure_ascii=False, indent=2, sort_keys=True) + "\n").encode()
                assert raw == expected_bytes, (name, fixture.root.name)
                old = json.loads(before[document][1]) if document in before else None
                entries = data["dismissed"]
                at = entries[key]["at"]
                stamp = datetime.fromisoformat(at)
                assert stamp.isoformat(timespec="seconds") == at and start <= stamp <= end, (name, at)
                assert entries[key] == {"reason": reason, "at": at}, (name, entries[key])
                old_entries = {} if old is None else old["dismissed"]
                assert {k: v for k, v in entries.items() if k != key} == {
                    k: v for k, v in old_entries.items() if k != key
                }, name
                for generated in written | {key}:
                    entries[generated]["at"] = "<command timestamp>"
                documents.append(data)
            results.append(result)
        assert results[0] == results[1], (name, results)
        if saved:
            assert documents[0] == documents[1], name
            written.add(saved[0])
        count += 1
        return results[0]

    def dismiss(name, key, reason, code=0, **kwargs):
        return compare(name, ["sources", "dismiss", key, "--reason", reason], code, **kwargs)

    help_result = compare("dismiss help outside Git", ["sources", "dismiss", "--help"], outside=True)
    before = rust.files()
    assert rust.call(["help", "sources", "dismiss"], outside=True) == help_result
    assert rust.files() == before
    for name, args in (
        ("missing both arguments", []),
        ("missing reason", ["key"]),
        ("missing key", ["--reason=accepted"]),
        ("missing reason value", ["key", "--reason", "--help"]),
        ("unrecognized arguments", ["key", "--reason=accepted", "extra"]),
        ("explicit value for help", ["-h=yes"]),
        ("ambiguous option", ["--=q"]),
        ("reason after separator", ["key", "--", "--reason=accepted"]),
    ):
        compare(name, ["sources", "dismiss", *args], 2)
    dismiss("requires a Git repository", "key", "accepted", 69, outside=True)
    dismiss("empty reason", "key", "", 1)
    dismiss("whitespace-only reason", "key", "\t\u001c\u00a0 ", 1)
    dismiss("over 200 Unicode code points", "key", "🌿" * 201, 1)

    dismiss("first dismissal", "proposal / 🌿", " \tignore\u001c\u00a0this\nfor now\u3000",
            saved=("proposal / 🌿", "ignore this for now"), changed=(state.parent, state, lock))
    dismiss("repeat updates the reason", "proposal / 🌿", "reconsidered", saved=("proposal / 🌿", "reconsidered"))
    dismiss("200 Unicode code points", "", "🌿" * 200, saved=("", "🌿" * 200))
    compare("abbreviated, repeated and inline reason before a dash-prefixed key",
            ["sources", "dismiss", "--re=discarded", "--r=-123", "--", "--proposal"],
            saved=("--proposal", "-123"))
    compare("separator immediately after key", ["sources", "dismiss", "--re=ok", "another key", "--"],
            saved=("another key", "ok"))
    dismiss("internal ASCII controls and Unicode line separator", "controls", "one\u001f\u2028two\x01",
            saved=("controls", "one two\x01"))

    for name, data in (
        ("missing dismissed map", {"version": 1}),
        ("non-object document", []),
        ("non-object dismissed", {"version": 1, "dismissed": []}),
        ("wrong version", {"version": "1", "dismissed": {}}),
        ("invalid UTF-8", b"\xff"),
        ("malformed JSON", b'{"dismissed":'),
        ("duplicate key", b'{"version":1,"dismissed":{"duplicate":null,"duplicate":null}}'),
        ("non-finite value", b'{"version":1,"dismissed":{"fixture":NaN}}'),
        ("overlong integer", b'{"version":1,"dismissed":{"fixture":123456789012345678901}}'),
        ("overdeep JSON", b'{"version":1,"dismissed":{"fixture":' + b"[" * 32 + b"0" + b"]" * 32 + b"}}"),
        ("oversize document", b" " * ((1 << 20) + 1)),
    ):
        seed(data)
        dismiss(name, "new", "valid", 69)
    dismiss("invalid reason is refused before reading corruption", "new", "\t", 1)
    for fixture in fixtures:
        (fixture.root / lock).unlink()
    dismiss("first corrupt read creates only the normal lock file", "new", "valid", 69, changed=(lock,))

    seed(b'{"version":1,"dismissed":{}}'.ljust(1 << 20, b" "))
    dismiss("exact read size limit", "new", "valid", saved=("new", "valid"))
    seed(None)
    dismiss("JSON null initializes an empty list", "new", "valid", saved=("new", "valid"))
    seed(b'{"version":true,"dismissed":{"opaque":[null,{"wide":99999999999999999999,'
         b'"scaled":5.960464477539063e-08,"negative-int-zero":-0,"negative-float-zero":-0.0}]},"ignored":true}')
    dismiss("version equality and exact opaque entry numbers", "new", "valid", saved=("new", "valid"))

    full = {f"entry-{i:05d}": None for i in range(10_000)}
    seed({"version": 1, "dismissed": full})
    dismiss("new key at entry limit", "new", "valid", 1)
    dismiss("existing key at entry limit", "entry-00000", "valid", saved=("entry-00000", "valid"))
    dismiss("lock contention leaves files unchanged", "entry-00000", "locked", 69, busy=True)
    dismiss("can write after lock release", "entry-00000", "unlocked", saved=("entry-00000", "unlocked"))
    print(f"v1.7.14 {RELEASE}: {count} source dismissal comparisons plus the native help alias")


if __name__ == "__main__":
    source_repo, native = (Path(text).resolve() for text in sys.argv[1:])
    with tempfile.TemporaryDirectory(prefix="sources-dismiss-replay-", dir=source_repo / "target") as folder:
        replay(Path(folder), source_repo, str(native))
