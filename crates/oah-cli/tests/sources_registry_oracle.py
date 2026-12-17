from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import io
import json
import os
from pathlib import Path
import re
import shutil
import sys
import tarfile
import tempfile

from .sources_read_oracle import (
    PAST, RELEASE, TOKEN, TREE, checked, digest, head, inventory, registration, run, write,
)


@contextmanager
def hold_lock(path):
    with path.open("r+b") as lock:
        if os.name == "nt":
            import msvcrt

            msvcrt.locking(lock.fileno(), msvcrt.LK_NBLCK, 1)
        else:
            import fcntl

            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        yield


def normalize_new_source(source):
    assert re.fullmatch(r"[a-f0-9]{32}", source["registration"]), source
    assert re.fullmatch(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\+00:00", source["registered_at"]), source
    return dict(source, registration=TOKEN, registered_at=PAST)


def replay(root, source_repo, native):
    git = shutil.which("git")
    assert git
    env = {key: os.environ[key] for key in ("PATH", "SYSTEMROOT", "WINDIR") if key in os.environ}
    bootstrap = root / "bootstrap"
    bootstrap.mkdir()
    env.update(HOME=str(bootstrap), USERPROFILE=str(bootstrap), OAH_HOME=str(bootstrap / "oah"),
               GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_CEILING_DIRECTORIES=str(root),
               GIT_TERMINAL_PROMPT="0", GIT_ALLOW_PROTOCOL="", PYTHONUTF8="1",
               PYTHONIOENCODING="utf-8", COLUMNS="80")
    assert checked([git, "rev-parse", f"{RELEASE}:src/oah"], source_repo, env).decode().strip() == TREE
    archive = checked([git, "-c", "core.autocrlf=false", "-c", "core.eol=lf", "archive", RELEASE],
                      source_repo, env)
    release = root / "release"
    with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
        tar.extractall(release, members=[item for item in tar if item.name.startswith("src/oah/")], filter="data")
    reference = [sys.executable, "-B", "-m", "oah"]
    env["PYTHONPATH"] = str(release / "src")
    assert checked([*reference, "--version"], root, env).strip() == b"oah 1.7.14"

    class Fixture:
        def __init__(self, name, command):
            self.root = root / name
            self.repo = self.root / "synthetic repo"
            self.home = self.root / "empty home"
            self.repo.mkdir(parents=True)
            self.home.mkdir()
            self.env = dict(env, HOME=str(self.home), USERPROFILE=str(self.home),
                            OAH_HOME=str(self.home / "oah"), XDG_CONFIG_HOME=str(self.home / "config"),
                            XDG_STATE_HOME=str(self.home / "state"), XDG_CACHE_HOME=str(self.home / "cache"))
            checked([git, "init", "-q", "--template="], self.repo, self.env)
            self.command = command
            self.state = self.repo / ".git/oah/sources"
            self.registry = self.state / "registry.json"
            if name == "native":
                missing = self.home / "absent" / ("python.exe" if os.name == "nt" else "python3")
                self.env["OPEN_AGENT_HARNESS_PYTHON"] = str(missing)
                assert not missing.exists()

        def call(self, args):
            status, out, err = run([*self.command, "sources", *args], self.repo, self.env)
            err = err.replace(str(self.root).encode("utf-8"), b"<fixture>")
            err = err.replace(repr(str(self.root))[1:-1].encode("utf-8"), b"<fixture>")
            return status, out, err

        def files(self):
            return {name.as_posix(): (item, (self.root / name).stat().st_mtime_ns)
                    for name, item in inventory(self.root).items() if item[0] == "bytes"}

        def changed(self, before):
            after = self.files()
            return {name for name in before.keys() | after.keys() if before.get(name) != after.get(name)}

    fixtures = [Fixture("oracle", reference), Fixture("native", [native])]
    legacy, rust = fixtures
    registry_file = "synthetic repo/.git/oah/sources/registry.json"
    lock_file = "synthetic repo/.git/oah/sources/sources.lock"
    assigned = set()
    comparisons = 0

    def compare(args, code=0, *, changed=(), new_id=None):
        nonlocal comparisons
        if new_id is not None:
            assigned.add(new_id)
        results, documents = [], []
        for fixture in fixtures:
            before = fixture.files()
            result = fixture.call(args)
            assert result[0] == code, (args, fixture.command, result)
            assert fixture.changed(before) == set(changed), (args, fixture.command, fixture.changed(before))
            assert not any(fixture.home.iterdir()), fixture.home
            status, out, err = result
            if out and "--json" in args:
                data = json.loads(out.decode("utf-8"))
                if "source" in data and data["source"]["id"] in assigned:
                    source = data["source"]
                    fixed = normalize_new_source(source)
                    out = out.replace(source["registration"].encode(), fixed["registration"].encode(), 1)
                    out = out.replace(source["registered_at"].encode(), fixed["registered_at"].encode(), 1)
            results.append((status, out, err))
            if fixture.registry.is_file() and registry_file in changed:
                raw = fixture.registry.read_bytes()
                assert raw.endswith(b"\n") and b"\r\n" not in raw
                data = json.loads(raw.decode("utf-8"))
                for id_ in assigned & data["sources"].keys():
                    data["sources"][id_] = normalize_new_source(data["sources"][id_])
                documents.append(data)
        assert results[0] == results[1], (args, results)
        if documents:
            assert documents[0] == documents[1], (args, documents)
        comparisons += 1
        return results[-1][1]

    for action in ("register", "remove"):
        compare([action, "--help"])
        compare([action], 2)
    compare(["register", "unused", "--r"], 2)
    compare(["register", "unused", "--track", "unknown"], 2)
    compare(["register", "unused", "--ref", "--json"], 2)
    compare(["remove", "unused", "--json"], 2)
    compare(["remove", "-1abc"], changed=(lock_file,))

    doc = "HTTPS://DOCS.EXAMPLE.INVALID/path/Getting-Started%20Guide"
    release_url = "https://GitHub.COM/Example/Package-Tool.GIT/"
    commit_url = "https://github.com/example/commit-tool"
    for location, flags in [
        ("https://docs.example.invalid/sp ace", []),
        ("http://docs.example.invalid/docs", []),
        ("https://docs.example.invalid:443/docs", []),
        ("https://127.0.0.1/docs", []),
        ("https://docs.example.invalid/élément", []),
        ("https://docs.example.invalid/docs?key=value", []),
        ("https://github.com/example/synthetic/issues", []),
        ("https://github.com/example/con", []),
        (release_url, ["--id", "Bad_ID"]),
        (doc, ["--track", "commit"]),
        (doc, ["--track", "doc", "--prerelease"]),
        (doc, ["--tag-prefix", "release-"]),
        (doc, ["--release-order", "published"]),
        (doc, ["--ref="]),
        (doc, ["--paths", "docs/one"]),
        (release_url, ["--manifest", "readme.md"]),
        (release_url, ["--tag-prefix", "a..b"]),
        (commit_url, ["--track", "commit", "--ref", "a..b"]),
        (release_url, ["--paths", "../escape"]),
        (release_url, ["--paths", "docs/*"]),
        (release_url, ["--paths", "docs/a", "docs/a"]),
        (release_url, ["--paths", "Docs/a", "docs/b"]),
        (release_url, ["--manifest", "CON/Cargo.toml"]),
        (release_url, ["--for-design", "bad/"]),
        (release_url, ["--paths", *(f"p/{i}" for i in range(17))]),
        (release_url, ["--for-design=p/d"] * 17),
    ]:
        compare(["register", location, *flags, "--json"], 1)
    assert all(not fixture.registry.exists() for fixture in fixtures)

    doc_id = "docs-example-invalid-getting-started-20g"
    actual = json.loads(compare(["register", doc, "--json"], changed=(registry_file,), new_id=doc_id))
    assert actual["source"]["id"] == doc_id, actual
    release_args = [release_url, "--prerelease", "--tag-prefix", "pkg@", "--release-order", "semver",
                    "--paths", "src/api.rs", "docs/café", "--manifest", "Cargo.toml",
                    "--for-design", "project/design", "--for-design", "a/b"]
    actual = compare(["register", *release_args, "--json"], changed=(registry_file,), new_id="package-tool")
    spec = json.loads(actual)["source"]
    assert b"caf\xc3\xa9" in actual and spec["paths"] == ["docs/café", "src/api.rs"]
    assert spec["verification_policy"] == "source-verification-v1"
    assert spec["selection_policy"] == "release-selection-v2"
    assert spec["for"] == ["a/b", "project/design"]
    assert compare(["register", *release_args]).startswith(b"OAH_SOURCES_PRESENT package-tool ")
    compare(["register", *release_args, "--id", "alias", "--for-design", "ignored/other", "--json"])
    actual = json.loads(compare(["register", *release_args, "--for-design", "p/added", "--json"],
                                changed=(registry_file,)))
    assert actual["outcome"] == "updated" and actual["source"]["for"] == ["a/b", "p/added", "project/design"]
    assert actual["source"]["registration"] == spec["registration"]
    compare(["register", release_url, "--id", "package-tool", "--json"], 1)
    actual = json.loads(compare(["register", commit_url, "--track", "commit", "--ref", "feature/synthetic", "--json"],
                                changed=(registry_file,), new_id="commit-tool"))
    assert actual["source"]["ref"] == "refs/heads/feature/synthetic"
    assert actual["source"]["selection_policy"] is None

    retired = b'{"synthetic":"retained verbatim"}\n'
    retired_name = f"heads/removed/package-tool.{digest(retired)[7:23]}.json"
    broken = {"bad": [20_000_000_000_000_000_001, "malformé"], "for": "not a design"}
    for fixture in fixtures:
        value = json.loads(fixture.registry.read_bytes())
        value["sources"]["damaged"] = broken
        write(fixture.registry, value)
        write(fixture.state / "heads/package-tool.json", retired)
        write(fixture.state / "heads/commit-tool.json", head(value["sources"]["commit-tool"]))
        write(fixture.state / "blobs/ab/synthetic", b"untouched evidence")
    compare(["register", release_url, "--id", "damaged", "--json"], 69)
    compare(["remove", "damaged"], 69)
    prefix = "synthetic repo/.git/oah/sources/"
    compare(["remove", "package-tool"],
            changed=(registry_file, prefix + "heads/package-tool.json", prefix + retired_name))
    compare(["remove", "package-tool"])
    compare(["remove", "no/such id"])
    for fixture in fixtures:
        assert (fixture.state / retired_name).read_bytes() == retired
        data = json.loads(fixture.registry.read_bytes())["sources"]
        assert "package-tool" not in data and "commit-tool" in data
        assert data["damaged"] == broken

    with hold_lock(legacy.state / "sources.lock"), hold_lock(rust.state / "sources.lock"):
        before = [fixture.files() for fixture in fixtures]
        with ThreadPoolExecutor(max_workers=2) as pool:
            expected, actual = pool.map(lambda fixture: fixture.call(["remove", "commit-tool"]), fixtures)
        assert expected == actual and actual[0] == 69 and b"OAH_STATE_LOCK_TIMEOUT:" in actual[2], (expected, actual)
        assert [fixture.files() for fixture in fixtures] == before
        comparisons += 1

    for bad in (b"{", b"\xff", b'{"version":2,"kind":"oah-sources-registry","sources":{}}',
                b'{"version":1,"kind":"oah-sources-registry","sources":{"x":1,"x":2}}'):
        for fixture in fixtures:
            write(fixture.registry, bad)
        compare(["register", doc, "--json"], 69)
        compare(["remove", "commit-tool"], 69)
    for fixture in fixtures:
        value = {"version": 1, "kind": "oah-sources-registry", "sources": {f"bad-{i}": None for i in range(200)}}
        write(fixture.registry, value)
    compare(["register", doc, "--json"], 1)

    first = registration("b-alias")
    second = dict(first, id="a-alias")
    for fixture in fixtures:
        write(fixture.registry, {"version": 1, "kind": "oah-sources-registry",
                                 "sources": {"b-alias": first, "a-alias": second}})
    result = compare(["register", first["locator"], "--json"])
    assert json.loads(result)["source"]["id"] == "b-alias", result

    for fixture in fixtures:
        lock_path = fixture.state / "sources.lock"
        lock_path.unlink()
        lock_path.mkdir()
        before = fixture.files()
        status, out, err = fixture.call(["remove", "b-alias"])
        assert status == 69 and not out and err.startswith(b"OAH_SOURCES_IO:"), (status, out, err)
        assert fixture.files() == before and not any(lock_path.iterdir())
        lock_path.rmdir()
        lock_path.touch()
        print(f"{fixture.root.name} lock open refusal: {err.decode('utf-8').strip()}")
    comparisons += 1

    rust.env.pop("OPEN_AGENT_HARNESS_PYTHON")
    before = rust.files()
    native_result = rust.call(["remove", "absent"])
    assert native_result[0] == 0 and native_result[1].startswith(b"OAH_SOURCES_ABSENT ")
    assert rust.files() == before
    print(f"v1.7.14 {RELEASE}: {comparisons} registry comparisons plus unset Python override")


if __name__ == "__main__":
    source_repo, native = (Path(text).resolve() for text in sys.argv[1:])
    with tempfile.TemporaryDirectory(prefix="sources-registry-replay-", dir=source_repo / "target") as folder:
        replay(Path(folder), source_repo, str(native))
