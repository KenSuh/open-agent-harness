import datetime as dt
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
from types import SimpleNamespace


RELEASE = "a02ace8a61a86562eced2d32a093739584f47150"
SOURCE_TREE = "0e531d129f81cfdb063115d017f23a641cbbd966"
REPO, SKILL = "fixture/skills", "skills/sample"
STAMP = dt.datetime(2026, 1, 2, 3, 4, 5, tzinfo=dt.timezone.utc)


def pinned_source(repo, root):
    env = {key: value for key, value in os.environ.items() if not key.upper().startswith("GIT_")}
    env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_NO_LAZY_FETCH="1",
               GIT_ALLOW_PROTOCOL="")
    git = ["git", "-C", repo, "-c", "core.autocrlf=false", "-c", "core.eol=lf"]
    tree = subprocess.check_output([*git, "rev-parse", f"{RELEASE}:src/oah"], env=env, timeout=30)
    assert tree.decode("ascii").strip() == SOURCE_TREE
    archive = subprocess.check_output([*git, "archive", RELEASE, "src/oah"], env=env, timeout=30)
    with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
        tar.extractall(root, filter="data")
    sys.path.insert(0, str(root / "src"))


def offline(*args, **kwargs):
    raise AssertionError("the fixture has no network operations")


def pretty(value):
    return (json.dumps(value, ensure_ascii=False, indent=1, sort_keys=True) + "\n").encode()


def tree(root):
    return {str(path.relative_to(root)): (path.read_bytes(), path.stat().st_mtime_ns)
            if path.is_file() else None for path in root.rglob("*")}


def main(root):
    from oah import skillpack
    from oah.design.sources.adapters import Transport
    from oah.discovery import review, store
    from oah.discovery.records import RecordRefusal

    class Collected:
        def __init__(self, raw):
            self.raw = raw.encode()
            self.hex = hashlib.sha256(self.raw).hexdigest()
            self.manifest = {
                "observed": {"commit": "a" * 40, "tree": "b" * 40},
                "files": [{"path": f"{SKILL}/SKILL.md", "sha256": self.hex, "size": len(self.raw)}],
            }
            self.id = "sha256:" + hashlib.sha256(pretty(self.manifest)).hexdigest()
            self.transport = Transport(ls_remote=offline, fetch=offline, getter=offline)
            self.observer = SimpleNamespace(transport=self.transport)

        def register(self, spec):
            return "present", spec

        def check_one(self, spec):
            return SimpleNamespace(problems=[], result="unchanged")

        def head(self, spec):
            return SimpleNamespace(verified=SimpleNamespace(snapshot=self.id))

        def snapshot(self, ident):
            assert ident == self.id
            return self.manifest

        def blob(self, digest):
            assert digest == self.hex
            return self.raw

        def verdict(self, manifest):
            return SimpleNamespace(expression=None, form="unknown")

        def eligibility(self, manifest):
            return SimpleNamespace(status="unknown")

    short, full, fields = review.identity(REPO, SKILL)
    locator = fields["locator"]
    existing = Collected("---\nname: 파리\ndescription: offline\n---\n")
    fallback = Collected("No frontmatter.\n")

    def run(state, collected, stamp, seed=None):
        return review.review(state, repo=REPO, path=SKILL, candidate={"seed": seed}, allow=["MIT"],
                             now=stamp, sources=collected, admitted=skillpack.explore(1, root=root))

    old, _ = run(root / "template", existing, STAMP)
    later = STAMP + dt.timedelta(seconds=1)
    new, _ = run(root / "later", existing, later)
    fallback_record, _ = run(root / "fallback", fallback, STAMP, "씨앗")
    dash_record, _ = run(root / "dash", fallback, STAMP)
    number_record, _ = run(root / "number", fallback, STAMP, 7)
    missing = "sha256:" + "0" * 64

    def put_fixture(folder, record):
        hexdigest = record["id"].split(":")[1]
        path = folder / hexdigest[:2] / f"{hexdigest}.json"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(json.dumps(record, ensure_ascii=False).encode())
        return path

    stale = json.dumps({"version": 1, "by_name": {}, "by_locator": {locator: [missing, "invalid"]}})
    name_only = json.dumps({"version": 1, "by_name": {"파리": [old["id"]]}, "by_locator": {}})
    ordered = json.dumps({"version": 1, "by_name": {}, "by_locator": {
        locator: [new["id"], missing, old["id"], new["id"]]}})
    unrelated = {**old, "id": "sha256:" + "f" * 64}
    cases = [
        ("new", [], None, old, existing, STAMP, None, "stored"),
        ("missing-index", [old], None, new, existing, later, None, "stored"),
        ("stale-index", [old], stale, new, existing, later, None, "stored"),
        ("present", [old], name_only, old, existing, STAMP, None, "stored"),
        ("indexed-repeat", [old, new], ordered, old, existing, STAMP, None, "unchanged"),
        ("seed-fallback", [], None, fallback_record, fallback, STAMP, "씨앗", "stored"),
        ("dash-fallback", [], None, dash_record, fallback, STAMP, None, "stored"),
        ("number-fallback", [], None, number_record, fallback, STAMP, 7, "stored"),
        ("malformed", [], "{", old, existing, STAMP, None, "refused"),
        ("bad-shape", [old], '{"version":true,"by_name":{},"by_locator":{}}',
         old, existing, STAMP, None, "refused"),
        ("duplicate-key", [], '{"version":1,"version":1,"by_name":{},"by_locator":{}}',
         old, existing, STAMP, None, "refused"),
        ("outside-locator", [old, unrelated], json.dumps({
            "version": 1, "by_name": {}, "by_locator": {locator: [old["id"]], "other": [unrelated["id"]]}}),
         None, existing, STAMP, None, "lookup"),
        ("corrupt-reference", [unrelated], json.dumps({
            "version": 1, "by_name": {}, "by_locator": {locator: [unrelated["id"]]}}),
         None, existing, STAMP, None, "lookup"),
    ]
    projection = []
    for name, records, index, incoming, collected, stamp, seed, expected in cases:
        state = root / "python" / name
        store.remember_identity(state, short, full, fields)
        folder = store.root(state) / "reviews"
        folder.mkdir()
        index_path = folder / "index.json"
        for record in records:
            put_fixture(folder, record)
        if index is not None:
            index_path.write_bytes(index.encode())
        if expected == "unchanged":
            snapshot_hex = collected.id.split(":")[1]
            sources = store.root(state) / "sources"
            snapshot_path = sources / "snapshots" / snapshot_hex[:2] / f"{snapshot_hex}.json"
            blob_path = sources / "blobs" / collected.hex[:2] / collected.hex
            for path, data in ((snapshot_path, pretty(collected.manifest)), (blob_path, collected.raw)):
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(data)
        shutil.copytree(state, root / "rust" / name)
        before = tree(state)
        result = word = None
        if incoming is not None:
            try:
                result, word = run(state, collected, stamp, seed)
            except RecordRefusal as exc:
                assert exc.path == index_path
                word = "refused"
            assert word == expected, name
        if expected in ("refused", "unchanged"):
            assert tree(state) == before, name
        if name == "present":
            index_entry = str(index_path.relative_to(state))
            after = tree(state)
            assert after.pop(index_entry) != before.pop(index_entry)
            assert after == before, name

        def lookup(key):
            try:
                return [record["id"] for record in store.reviews_of(state, key)]
            except RecordRefusal:
                return "refused"

        projection.append({"name": name, "incoming": incoming, "manifest": collected.manifest,
                           "blob": collected.raw.decode(), "word": word, "record": result,
                           "locator": locator, "lookup": lookup(locator), "offline": lookup("offline")})
    print(json.dumps(projection, ensure_ascii=True))


if __name__ == "__main__":
    root = Path.cwd()
    pinned_source(sys.argv[1], root)
    main(root)
