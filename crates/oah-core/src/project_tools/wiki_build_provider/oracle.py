import json
import pathlib
import shutil
import subprocess
import sys


checkout, native, generation, program, port = sys.argv[1:]
checkout, native, generation = map(pathlib.Path, (checkout, native, generation))
release = "a02ace8a61a86562eced2d32a093739584f47150"
source = "src/oah/project_tools_wiki_index.py"


def git(*args):
    return subprocess.check_output(["git", "--no-replace-objects", "--no-optional-locks", "-C", checkout, *args])


assert sys.implementation.name == "cpython" and sys.version_info[:3] == (3, 14, 4)
assert git("rev-parse", "HEAD").strip().decode() == release
assert not git("status", "--porcelain", "--untracked-files=all", "--ignored=matching", "--", "src")
assert (checkout / source).read_bytes() == git("show", f"{release}:{source}")
sys.path.insert(0, str(checkout / "src"))
from oah import __version__
from oah import project_tools_wiki_index as wiki

assert __version__ == "1.7.14"
assert pathlib.Path(wiki.__file__).resolve() == (checkout / source).resolve()
shutil.copytree(native / "mirror", generation / "mirror")
for name in ("gitconfig", "manifest.json", "mode"):
    shutil.copyfile(native / name, generation / name)
manifest = json.loads((generation / "manifest.json").read_text(encoding="utf-8"))
(generation / "tmp").mkdir(mode=0o700)
base = "http://127.0.0.1:" + port
local = wiki.LocalTools((program,), base, "bge-m3", 3)
mode = (generation / "mode").read_text(encoding="utf-8")
timeouts = wiki.Timeouts(tool_sync=1 if mode == "timeout" else 8, http=2, probe_embed=2)
_, model = wiki._checked_model(base, local, timeouts)
run = wiki._Run(local.gbrain, base, wiki._Generation(generation), timeouts)
result = {}


def phase(name, fn):
    try:
        fn()
    except wiki.Refusal as refusal:
        print(f"{name}: {refusal}", file=sys.stderr)
        result["refusal"] = {"phase": name, "code": refusal.code}
        return False
    return True


if phase("brain", lambda: wiki._phase_brain(run, model)) and phase("sync", lambda: wiki._phase_sync(run, manifest)):
    ticks = []
    beat = lambda: ticks.append(None)
    assert not phase("embed", lambda: wiki._phase_embed(run, beat))
    result["stopped_rounds"] = len(ticks)
    _, same = wiki._checked_model(base, local, timeouts)
    assert same == model
    ticks.clear()
    wiki._phase_embed(run, beat)
    pages, chunks, unindexed = wiki._phase_verify(run, manifest)
    result.update(verified={"pages": pages, "chunks": chunks, "embedded": chunks, "unindexed": unindexed},
                  version=wiki._version(run), resumed_rounds=len(ticks),
                  model={"name": model.name, "resolved": model.resolved, "digest": model.digest,
                         "dimensions": model.dimensions})
    result["commit"] = json.loads((run.gen.home / ".gbrain" / "state.json").read_text(encoding="utf-8"))["commit"]
print(json.dumps(result))
