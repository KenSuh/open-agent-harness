from argparse import Namespace
import json
from pathlib import Path
import sys
import tarfile
from types import SimpleNamespace
import unicodedata


release = Path("../release").resolve()
if sys.argv[1] == "extract":
    with tarfile.open(fileobj=sys.stdin.buffer, mode="r|") as archive:
        archive.extractall(release, filter="data")
    print("null")
    raise SystemExit

assert (
    sys.implementation.name,
    sys.version_info[:2],
    unicodedata.unidata_version,
    sys.get_int_max_str_digits(),
) == ("cpython", (3, 14), "16.0.0", 4300)
sys.path.insert(0, str(release / "src"))
import oah
from oah.lease import Lease, LeaseError
from oah.lease_cli import _check_intent

assert oah.__version__ == "1.7.14"
buffer = sys.stdin.buffer
request = json.loads(buffer.readline())
change = request["change"]
reads = 0


def read():
    global reads
    reads += 1
    data = buffer.read()
    packet = Path(change["packet"])
    match change["action"]:
        case "rewrite":
            packet.write_bytes(change["content"].encode())
        case "replace":
            replacement = packet.with_suffix(".replacement")
            replacement.write_bytes(change["content"].encode())
            replacement.replace(packet)
        case "remove":
            packet.unlink()
    return data


sys.stdin = SimpleNamespace(buffer=SimpleNamespace(read=read))
lease = Lease.from_json(request["lease"], Path("unused-state.json"))
try:
    report = _check_intent(Namespace(return_file=request["return_file"]), lease)
    result = {"report": json.dumps(report, ensure_ascii=False, separators=(",", ":"))}
except LeaseError as error:
    result = {"code": error.code, "message": str(error).removeprefix(f"{error.code}: ")}
print(json.dumps({**result, "reads": reads}, ensure_ascii=True))
