import hashlib
import json
import subprocess
import sys
from pathlib import Path

source = Path(sys.argv[1]).resolve() / "src" / "oah"
pins = {
    "design/fs.py": "7c6f89c1272d14281c0a6c2a7e3bc56bef70bfa07abd05b4a077ce8c6bcd5481",
    "design/model.py": "1010a5c16e2e767ba6a233e420f65b480dca9de656e4e53121a89db110bfd99a",
    "design/store.py": "c09ec27c9bc45fce795d5662c5be6fcf52bba41b03711db7bf8980d5fa04d127",
    "engines/proc.py": "79d3a649c818f6375469dedd6a37dd93375af8414b281109f7e67f99b43b18f8",
    "paths.py": "834a472109b36b50ecf2fc6a91b415f2e6dbcaf68480e38282560fc4c421aabf",
}
for name, expected in pins.items():
    if hashlib.sha256((source / name).read_bytes()).hexdigest() != expected:
        raise RuntimeError(f"unexpected public 1.7.14 input {name}")

sys.path.insert(0, str(source.parent))
from oah.design import fs, store
from oah.design.model import DesignError

repo = Path(sys.argv[2])
moved = sys.argv[3]
authority = "refs/heads/authority"
prefix = fs.REGISTRY_DIR
revisions = fs.GitRefReader(repo, "refs/heads/revisions")
acceptances = fs.GitRefReader(repo, "refs/heads/acceptances")
limits = fs.GitRefReader(repo, "refs/heads/limits")


def diagnostic(run):
    try:
        run()
    except fs.RefUnavailable:
        return ["ref-unavailable"]
    except DesignError as error:
        return [error.code, error.exit_code, str(error).removeprefix(f"{error.code}: ")]
    raise AssertionError("expected authority refusal")


def read(reader, name):
    data = reader.read(f"{prefix}/{name}")
    return None if data is None else list(data)


def load_design(reader):
    return store.load_design(reader, store.load_project(reader, "acme"), "booking")


pinned = fs.GitRefReader(repo, authority)
subprocess.run(["git", "-C", str(repo), "update-ref", authority, moved], check=True)
fresh = fs.GitRefReader(repo, authority)
at_limit = limits.read(f"{prefix}/exact-limit")
assert at_limit is not None
print(json.dumps({
    "pinned_commit": pinned.commit, "moved_commit": fresh.commit,
    "pinned_bytes": read(pinned, "z-binary"), "moved_bytes": read(fresh, "z-binary"),
    "pinned_names": pinned.list_dir(prefix + "/"), "moved_names": fresh.list_dir(prefix + "/"),
    "absent_file": read(pinned, "missing"), "absent_dir": pinned.list_dir(f"{prefix}/missing") or [],
    "directory_as_file": read(limits, "acme"),
    "empty": read(pinned, "a-empty"), "executable": read(pinned, "한-script"),
    "with_lf": read(pinned, "line\nbreak"), "outside_prefix": pinned.read(".oah/designs-other/outside"),
    "symlink": diagnostic(lambda: read(pinned, "link")),
    "invalid_ref": diagnostic(lambda: fs.GitRefReader(repo, "authority")),
    "unavailable_ref": diagnostic(lambda: fs.GitRefReader(repo, "refs/heads/unknown")),
    "max_blob": [str(len(at_limit)), hashlib.sha256(at_limit).hexdigest()],
    "over_limit": diagnostic(lambda: revisions.read(fs.manifest_rel("acme", "booking", 1))),
    "revision_modes_first": diagnostic(lambda: load_design(revisions)),
    "acceptance_modes_first": diagnostic(lambda: load_design(acceptances)),
}))
