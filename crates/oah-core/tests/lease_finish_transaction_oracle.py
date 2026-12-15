import json
from pathlib import Path
import sys
import tarfile


mode = sys.argv[1]
if mode == "extract":
    with tarfile.open(fileobj=sys.stdin.buffer, mode="r|") as archive:
        archive.extractall("release", filter="data")
    print("null")
    raise SystemExit

assert (sys.implementation.name, sys.version_info[:2]) == ("cpython", (3, 14))
sys.path.insert(0, str(Path("release/src").resolve()))
import oah
from oah.intent import Binding
from oah.lease import LeaseError, Store
from oah.lockfile import LockTimeout, StateLock

assert oah.__version__ == "1.7.14"
state = Path("state").resolve()
if mode == "probe-lock":
    try:
        with StateLock(state / ".lock", timeout=0):
            print("false")
    except LockTimeout:
        print("true")
    raise SystemExit

assert mode == "finish"
request = json.load(sys.stdin)
if (binding := request["checked_binding"]) is not None:
    request["checked_binding"] = Binding.from_json(binding)
design = request.pop("design_report")
refusal = request.pop("design_refusal")
checks = 0


def recheck(live):
    global checks
    assert live.task == "finish"
    checks += 1
    if refusal:
        raise LeaseError("OAH_DESIGN_CHANGED", refusal)
    return {"design_report": design} if design is not None else None


try:
    lease, beyond = Store(state).finish(**request, design_check=recheck)
    result = dict(task=lease.task, agent=lease.agent, lease_id=lease.id, out_of_scope=beyond)
except LeaseError as error:
    result = dict(code=error.code, message=str(error).removeprefix(error.code + ": "))
print(json.dumps(dict(result=result, checks=checks)))
