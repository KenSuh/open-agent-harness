import io
import json
import pathlib
import socket
import sys

source, folder, raw, availability = sys.argv[1:]
sys.path.insert(0, source)
from oah import project_tools_extensions as extensions
from oah import project_tools_jev as jev

key_reads = 0


def forbidden(*args, **kwargs):
    raise AssertionError("unexpected key store or network access")


def device_state(*, env):
    global key_reads
    assert env == {}
    key_reads += 1
    return {"device": availability}


jev.key_state = device_state
jev.secrets.find = forbidden
jev.typesafe.post_official = forbidden
socket.create_connection = forbidden
socket.socket = forbidden
req = json.loads(raw)
action = req["kind"]
body = b""
if action == "prepare" and "scopes" in req:
    body = json.dumps({"scopes": req["scopes"]}).encode()
elif action == "enable":
    body = (req["token"] + "\n").encode()
reply = extensions.run_jev(action, pathlib.Path(folder), io.BytesIO(body))
print(json.dumps({"reply": reply, "key_reads": key_reads}))
