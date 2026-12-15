import io
import json
import os
from pathlib import Path
import random
import shutil
import sys
import tarfile
import tempfile

from .sources_read_oracle import (
    ABSENT, PAST, POLICY, RELEASE, TREE, addressed, checked, digest, head, inventory,
    registration, run, save_record, write,
)


LATER = "2020-01-03T03:04:05+00:00"


def replay(root, source_repo, native):
    home, repo, state_dir = (root / name for name in ("home", "fixture repo", "source state"))
    home.mkdir()
    repo.mkdir()
    state = state_dir / "sources"
    git = shutil.which("git")
    assert git
    env = {key: os.environ[key] for key in ("PATH", "SYSTEMROOT", "WINDIR") if key in os.environ}
    env.update(HOME=str(home), USERPROFILE=str(home), OAH_HOME=str(home / "oah"),
               XDG_CONFIG_HOME=str(home / "config"), XDG_STATE_HOME=str(home / "state"),
               XDG_CACHE_HOME=str(home / "cache"), GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull,
               GIT_CEILING_DIRECTORIES=str(root), GIT_TERMINAL_PROMPT="0", GIT_ALLOW_PROTOCOL="",
               OAH_STATE_DIR=str(state_dir), PYTHONUTF8="1", PYTHONIOENCODING="utf-8", COLUMNS="80")
    assert checked([git, "rev-parse", f"{RELEASE}:src/oah"], source_repo, env).decode().strip() == TREE
    tar_data = checked([git, "-c", "core.autocrlf=false", "-c", "core.eol=lf", "archive", RELEASE], source_repo, env)
    release = root / "release"
    with tarfile.open(fileobj=io.BytesIO(tar_data)) as archive:
        archive.extractall(release, members=[item for item in archive if item.name.startswith("src/oah/")],
                           filter="data")
    reference_env = dict(env, PYTHONPATH=str(release / "src"))
    reference = [sys.executable, "-B", "-m", "oah"]
    assert checked([*reference, "--version"], root, reference_env).strip() == b"oah 1.7.14"
    unavailable = home / "missing" / ("python.exe" if os.name == "nt" else "python3")
    native_env = dict(env, OPEN_AGENT_HARNESS_PYTHON=str(unavailable))
    checked([git, "init", "-q", "--template="], repo, env)
    count = 0

    def snapshot_tree():
        return tuple({rel: (item, (root / rel).lstat().st_mtime_ns) for rel, item in inventory(root).items()}
                     for root in (repo, state_dir, home))

    def compare(name, args, code=0, *, cwd=repo):
        nonlocal count
        before = snapshot_tree()
        expected = run([*reference, *args], cwd, reference_env)
        assert snapshot_tree() == before, (name, "reference wrote files")
        actual = run([native, *args], cwd, native_env)
        assert snapshot_tree() == before, (name, "native wrote files")
        assert expected[0] == actual[0] == code, (name, expected, actual)
        assert expected[2] == actual[2], (name, expected[2], actual[2])
        if "--json" in args and expected[1]:
            result = json.loads(actual[1])
            assert json.loads(expected[1]) == result, (name, json.loads(expected[1]), result)
        else:
            assert expected[1] == actual[1], (name, expected[1], actual[1])
            result = actual[1]
        print(f"PASS {name}")
        count += 1
        return result

    def pair(name, old, new, code=0, id_="alpha"):
        args = ["sources", "diff", id_, "--from", old, "--to", new]
        human = compare(name + " human", args, code)
        report = compare(name + " JSON", [*args, "--json"], code)
        assert isinstance(human, bytes)
        assert isinstance(report, dict) or report == b""
        return report if isinstance(report, dict) else {}, human

    def blob_path(sha):
        return state / "blobs" / sha[:2] / sha

    def blob(data, *, saved=True):
        if isinstance(data, str):
            data = data.encode("utf-8")
        sha = digest(data)[7:]
        if saved:
            write(blob_path(sha), data)
        return {"blob": sha[:40], "sha256": sha, "size": len(data)}

    def file(path, data, *, mode="100644", saved=True):
        return dict(blob(data, saved=saved), path=path, mode=mode)

    def evidence(license_text, notice):
        lic = dict(blob(license_text), path="LICENSE")
        return {"files": [lic], "notices": [dict(blob(notice), path="NOTICE")], "problems": [],
                "declared": None, "scopes": [{"files": ["LICENSE"], "nested": [], "path": "src", "level": ""}]}

    def release_meta(index, notes):
        original = blob(notes)
        return {"id": index, "tag": f"package@v{index}", "tag_object": "0" * 40, "commit": "1" * 40,
                "tree": "2" * 40, "prerelease": index == 2, "published_at": PAST,
                "metadata_digest": digest(str(index).encode()), "release_observation": ABSENT,
                "selection": ABSENT, "notes": {"bytes": original["size"], "sha256": original["sha256"]}}

    def snapshot(spec, files=(), **extra):
        excluded = {"id", "registration", "registered_at", "for", "spec_digest"}
        body = dict({"kind": "oah-source-snapshot", "version": 1, "content_key": ABSENT,
                     "spec": {key: value for key, value in spec.items() if key not in excluded},
                     "spec_digest": spec["spec_digest"], "notices": [], "problems": [], "verified": True,
                     "files": list(files), "observed": {"commit": None, "tree": None, "ref": None}}, **extra)
        return save_record(state, "snapshots", body)

    compare("diff help outside Git", ["sources", "diff", "--help"], cwd=home)
    direct_help = checked([native, "help", "sources", "diff"], home, native_env)
    assert direct_help == checked([*reference, "sources", "diff", "--help"], home, reference_env)
    compare("all required arguments", ["sources", "diff"], 2)
    compare("missing source id", ["sources", "diff", "--from", ABSENT, "--to", ABSENT], 2)
    compare("missing --to", ["sources", "diff", "alpha", "--from", ABSENT], 2)
    compare("missing option value", ["sources", "diff", "alpha", "--from", "--to", ABSENT], 2)
    compare("unexpected argument", ["sources", "diff", "alpha", "--from", ABSENT, "--to", ABSENT, "extra"], 2)
    compare("explicit value for --json", ["sources", "diff", "--json=yes"], 2)
    compare("ambiguous option", ["sources", "diff", "--=q"], 2)
    compare("negative option value reaches digest validation", ["sources", "diff", "alpha", "--from", "-1e2", "--to", ABSENT], 1)
    compare("space in unregistered source id", ["sources", "diff", "--old source", "--from", ABSENT, "--to", ABSENT], 1)
    pair("bad digest refusal", "not-a-digest", ABSENT, 1)
    report, _ = pair("absent snapshots do not initialize state", ABSENT, ABSENT, 1)
    assert report["completeness"] == "unavailable" and not state_dir.exists()
    compare("abbreviated and inline arguments", ["sources", "diff", f"--fr={ABSENT}", "--t", ABSENT, "--", "-id"], 1)
    compare("root and command separators", ["--", "sources", "--", "diff", "alpha", "--from", ABSENT, "--to", ABSENT], 1)
    compare("configured read requires Git repository", ["sources", "diff", "alpha", "--from", ABSENT, "--to", ABSENT], 69,
            cwd=home)

    spec = registration("alpha", "release")
    registry = state / "registry.json"
    write(registry, {"version": 1, "kind": "oah-sources-registry", "sources": {"alpha": spec, "malformed": 42}})
    old_release, new_release = release_meta(1, "first notes"), release_meta(2, "second notes")
    mit = (source_repo / "LICENSE").read_text(encoding="utf-8").replace("open-agent-harness contributors", "Acme")
    gpl = "GNU GENERAL PUBLIC LICENSE\nVersion 3, 29 June 2007\n"
    path = "café/guide\u202e\x1b\u2028.txt"
    old_files = [file("removed", "old", saved=False), file(path, "head\r\nold\u2028tail\n"),
                 file("binary", b"\0before"), file("non-utf8", b"\xff"), file("same", "same"),
                 file("mode", "same"), file("newlines", b"same\r\nlines\r\n")]
    new_files = [file("added", "new", saved=False), file(path, "head\n\x1bnew\u202e\u0080\t\U000e0001\U00013439\ntail\n"),
                 file("binary", b"\0after"), file("non-utf8", b"\xfe"), file("same", "same"),
                 file("mode", "same", mode="100755"), file("newlines", b"same\nlines")]
    old = snapshot(spec, old_files, observed={"release": old_release}, license=evidence(mit, "old notice"))
    new = snapshot(dict(spec, paths=["new-scope"], spec_digest=ABSENT), new_files,
                   observed={"release": new_release}, license=evidence(gpl, "new notice"), notices=["saved notice"])
    previous = None
    for index, (snap, stamp) in enumerate([(old, PAST), (new, LATER), (old, LATER)]):
        previous = save_record(state, "observations", {
            "version": 1, "kind": "oah-source-observation", "source": {key: spec[key] for key in ("id", "registration", "spec_digest")},
            "attempted_at": stamp, "observed_at": stamp, "confirmed_at": stamp, "verified_at": stamp,
            "outcome": "confirmed", "snapshot": snap, "head_generation": index + 1,
            "selection_observation": None, "verification_policy": POLICY, "previous": previous,
        })
    head_path = state / "heads/alpha.json"
    write(head_path, head(spec, observation=previous))
    report, human = pair("paths, release, licenses, observations and escapes", old, new)
    assert report["scope"]["compared"] == "spec" and report["paths"]["counts"] == {
        "added": 1, "removed": 1, "changed": 5, "unchanged": 1,
    }
    assert report["license"]["eligibility"]["from"] == "eligible"
    assert report["license"]["eligibility"]["to"] == "excluded"
    assert report["observation_times"]["from"]["observations"] == 2
    assert report["observation_times"]["from"]["confirmed_at"] == LATER
    assert b"\\u202e" in human and b"\\u001b" in human and b"\\u0080" in human and b"\\ue0001" in human
    assert b"\\u13439" in human
    assert b"\x1b" not in human
    pair("same snapshot", old, old)
    report, _ = pair("unregistered ID compares saved snapshots", old, new, id_="removed registration")
    assert report["observation_times"] == {"from": None, "to": None}
    pair("malformed registry entry", old, new, 69, id_="malformed")
    pair("unknown older snapshot", ABSENT, new, 1)
    pair("unknown newer snapshot", old, ABSENT, 1)

    config = repo / ".oah/config.toml"
    write(config, b"[sources]\nlicense_allow = ['ISC', 'Apache-2.0', 'ISC']\n")
    report, _ = pair("policy rederived with sorted unique allow-list", old, new)
    assert report["license"]["eligibility"]["from"] == "excluded"
    write(config, b"[sources]\nlicense_allow = ['invalid']\n")
    pair("invalid policy config", old, new, 69)
    config.unlink()

    doc_spec = registration("document")
    def document(text):
        original = blob(text)
        return {"url": doc_spec["locator"], "final_url": doc_spec["locator"], "status": 200,
                "content_type": "text/plain", "charset": "utf-8", "bytes": original["size"],
                "text_bytes": original["size"], "sha256": original["sha256"], "text_sha256": original["sha256"]}

    first_doc = snapshot(doc_spec, document=document("café before"))
    second_doc = snapshot(doc_spec, document=document("café after"))
    report, _ = pair("saved document text", first_doc, second_doc, id_="document")
    assert report["text_diffs"][0]["item"] == "document-text"
    pair("one document projection missing", first_doc, snapshot(doc_spec), 1, id_="document")
    pair("different provider or locator", old, first_doc, 1)
    pair("reused registered ID", first_doc, second_doc, 1)

    new_blob = blob_path(new_files[1]["sha256"])
    new_blob.unlink()
    report, _ = pair("missing changed blob", old, new, 1)
    assert report["problems"] == ["bytes-unavailable"]
    write(new_blob, b"different bytes at digest")
    pair("wrong hash is unavailable", old, new, 1)
    write(new_blob, b"x" * ((8 << 20) + 1))
    pair("oversized blob is unavailable", old, new, 1)
    new_blob.unlink()

    write(addressed(state, "snapshots", ABSENT), b"wrong snapshot bytes")
    pair("snapshot address mismatch takes precedence over absence", "sha256:" + "0" * 64, ABSENT, 69)
    addressed(state, "snapshots", ABSENT).unlink()
    bad = snapshot(spec, [{"path": "malformed"}])
    pair("malformed snapshot file descriptor", old, bad, 69)
    write(head_path, head(spec, observation=ABSENT))
    pair("missing observation chain record", old, new, 69)
    write(head_path, head(spec, version=2))
    pair("malformed head", old, new, 69)
    head_path.unlink()

    short = [file(f"diff/{i:03}", f"before {i}") for i in range(52)]
    long = [file(f"diff/{i:03}", f"after {i}") for i in range(52)]
    short[0] = file("diff/000", "".join(f"old {i}\n" for i in range(250)), mode="100755")
    long[0] = file("diff/000", "".join(f"new {i}\n" for i in range(250)))
    extra = [file(f"extra/{i:03}", "never read", saved=False) for i in range(205)]
    report, human = pair("line, item and displayed-path limits", snapshot(spec, short), snapshot(spec, long + extra), 1)
    assert len(report["paths"]["entries"]) == 257 and len(report["paths"]["beyond_display_limit"]) == 57
    assert b"57 more (display limit 200; --json lists all)" in human
    assert len(report["text_diffs"][0]["lines"]) == 200 and report["text_diffs"][0]["total_lines"] == 503
    assert len(report["omitted_diffs"]) == 2
    first = snapshot(spec, [file("a", "x" * 65510), file("b", "before"), file("c", "before", saved=False)])
    second = snapshot(spec, [file("a", "new"), file("b", "after"), file("c", "missing", saved=False)])
    report, _ = pair("byte budget and ordered partial problems", first, second, 1)
    assert report["problems"] == ["bytes-unavailable", "text-diff-limited"]

    rng = random.Random(914)
    before = [file(f"hunks/{i:02}", "\n".join(rng.choices("ABCDE", k=30))) for i in range(24)]
    after = [file(f"hunks/{i:02}", "\n".join(rng.choices("ABCDE", k=30))) for i in range(24)]
    before.append(file("popular-lines", "old\n" + "same\n" * 220 + "anchor\n"))
    after.append(file("popular-lines", "new\n" + "same\n" * 220 + "anchor\n"))
    pair("difflib tie breaks, hunk grouping and popular lines", snapshot(spec, before), snapshot(spec, after))
    print(f"v1.7.14 {RELEASE}: {count} sources diff comparisons, exact human bytes and parsed JSON")


if __name__ == "__main__":
    source_repo, native = (Path(text).resolve() for text in sys.argv[1:])
    with tempfile.TemporaryDirectory(prefix="sources-diff-replay-", dir=source_repo / "target") as folder:
        replay(Path(folder), source_repo, str(native))
