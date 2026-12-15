import hashlib
import json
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
from oah.design.store import open_store
from oah.wiki.base import WikiError, WikiSettings

def error(exc):
    return {"error": [exc.code, exc.exit_code, str(exc).removeprefix(f"{exc.code}: ")]}


def project_record(project):
    return None if project is None else [project.id, project.uid, project.title, project.authority]


def design_record(record):
    if record is None:
        return None
    return [str(record.current.revision), record.current.digest, record.status,
            [str(part.revision) for part in record.chain],
            [str(part.sequence) for part in record.acceptances]]


def selection(result):
    return {
        "project": project_record(result.project),
        "local_project": project_record(result.local_project),
        "source": result.source,
        "commit": getattr(result.reader, "commit", None),
        "freshness": result.freshness,
        "diagnostics": [item.to_json() for item in result.diagnostics],
    }


root, project, design = sys.argv[2:]
store = open_store(root, settings=WikiSettings())
try:
    project_read = store._read_project(project)
except WikiError as exc:
    print(json.dumps(error(exc)))
else:
    try:
        resolved = store._resolve(project, design, project_read)
    except WikiError as exc:
        design_read = error(exc)
    else:
        design_read = selection(resolved)
        design_read.update(record=design_record(resolved.record), local=design_record(resolved.local),
                           unchanged=store._local_unchanged(resolved, design))
    print(json.dumps({"project": selection(project_read), "design": design_read}))
