import argparse
import io
import json
import pathlib
import socket
import ssl
import subprocess
import sys
import tarfile
import tempfile
import urllib.error
import urllib.request
from email.message import Message
from typing import TypedDict
from unittest.mock import patch

ROOT = pathlib.Path(__file__).resolve().parents[2]
FIXTURE = ROOT / "crates/oah-core/src/project_tools/jev_probe/v1_7_14_probe_oracle.json"
RELEASE = "a02ace8a61a86562eced2d32a093739584f47150"
ENV_KEY = "fixture-environment-key"
DEVICE_KEY = "fixture-device-key"
GOOD_BODY = '{"answers":{"check":{"type":"noul","noul":0.9}}}'


class Case(TypedDict, total=False):
    environment: str
    device: str
    desktop: bool
    ack: str
    http: int
    headers: dict[str, str]
    fault: str
    body: str
    size: int


CASES: dict[str, Case] = {
    "environment wins": {"environment": ENV_KEY, "device": "locked"},
    "empty environment falls back": {"environment": ""},
    "no environment uses saved key": {},
    "desktop checks the saved key": {"desktop": True, "environment": ENV_KEY},
    "desktop does not fall back to environment": {"desktop": True, "environment": ENV_KEY, "device": "missing"},
    "unconfirmed": {"environment": ENV_KEY, "ack": ""},
    "spoofed confirmation": {"environment": ENV_KEY, "ack": "v1:probe:" + "0" * 64},
    "case sensitive confirmation": {"ack": "upper"},
    "desktop rejects wrong confirmation": {"desktop": True, "ack": "wrong"},
    "missing": {"device": "missing"},
    "locked": {"device": "locked"},
    "denied": {"device": "denied"},
    "unsupported": {"device": "unsupported"},
    "store error": {"device": "error"},
    "invalid environment key has precedence": {"environment": "has whitespace"},
    "invalid environment key never becomes a header": {"environment": "break\nInjected: nope"},
    "HTTP unauthorized": {"http": 401, "desktop": True},
    "HTTP forbidden with rate headers": {"http": 403, "headers": {"retry-after": "60"}},
    "HTTP rate limited": {"http": 429},
    "HTTP overloaded": {"http": 529},
    "HTTP server error": {"http": 500},
    "HTTP 302": {"http": 302, "headers": {"location": "https://elsewhere.invalid/"}},
    "HTTP 307": {"http": 307, "headers": {"location": "https://elsewhere.invalid/"}},
    "HTTP no content": {"http": 204, "body": ""},
    "timeout": {"fault": "timeout"},
    "DNS or connection error": {"fault": "network"},
    "TLS certificate": {"fault": "certificate"},
    "TLS handshake": {"fault": "handshake"},
    "zero at lower bound": {"body": GOOD_BODY.replace("0.9", "0")},
    "one at upper bound": {"body": GOOD_BODY.replace("0.9", "1")},
    "exponent underflows": {"body": GOOD_BODY.replace("0.9", "-1e-999")},
    "non-finite Noul": {"body": GOOD_BODY.replace("0.9", "1e999")},
    "boolean Noul": {"body": GOOD_BODY.replace("0.9", "true")},
    "string Noul": {"body": GOOD_BODY.replace("0.9", '"0.9"')},
    "outside range": {"body": GOOD_BODY.replace("0.9", "1.00001")},
    "wrong answer kind": {"body": GOOD_BODY.replace('"noul",', '"choice",')},
    "an extra answer": {"body": '{"answers":{"other":null,"check":{"type":"noul","noul":0.9}}}'},
    "malformed JSON": {"body": GOOD_BODY[:-1]},
    "invalid UTF-8": {"fault": "invalid-utf8"},
    "provider metadata is discarded": {"body": GOOD_BODY[:-1] + ',"model":"fixture-device-key","extra":1e999}'},
    "deep JSON metadata is ignored": {"body": GOOD_BODY[:-1] + ',"extra":' + "[" * 150 + "0" + "]" * 150 + "}"},
    "duplicate answer field": {"body": GOOD_BODY.replace('"noul":', '"noul":0,"noul":')},
    "duplicate escaped key in metadata": {"body": GOOD_BODY[:-1] + ',"extra":[{"x":0,"\\u0078":1}]}'},
    "non-JSON constant in metadata": {"body": GOOD_BODY[:-1] + ',"extra":NaN}'},
    "body at cap": {"size": 4 * 1024 * 1024},
    "body above cap": {"size": 4 * 1024 * 1024 + 1},
}


def released_fixture(jev, desktop, secrets, typesafe):
    key_name = jev.KEY_NAME
    raw_preview = jev.prepare_test()
    token = raw_preview["token"]
    wire = None
    read_sizes = []

    class Environment:
        reads = 0

        def __init__(self, values: dict[str, str]):
            self.values = values

        def get(self, key: str, default: str | None = None) -> str | None:
            self.reads += 1
            assert key == key_name
            return self.values.get(key, default)

    class Store:
        reads = 0

        def probe(self, key):
            self.reads += 1
            assert key == key_name
            state = case.get("device", "present")
            return state, DEVICE_KEY if state == "present" else None

    class Reply(io.BytesIO):
        def read(self, size: int | None = -1) -> bytes:
            read_sizes.append(size)
            return super().read(size)

    def open_recorded(opener, request, data=None, timeout=None):
        nonlocal wire
        assert any(type(handler).__name__ == "_NoRedirect" for handler in opener.handlers)
        assert not any(isinstance(handler, urllib.request.ProxyHandler) and getattr(handler, "proxies", {})
                       for handler in opener.handlers)
        headers = {name.lower(): value for name, value in request.header_items()}
        authorizations.append(headers.pop("authorization"))
        recorded = {"url": request.full_url, "method": request.get_method(), "headers": headers,
                    "body": request.data.decode(), "timeout": timeout}
        assert wire is None or recorded == wire
        wire = recorded

        status = case.get("http", 200)
        if not 200 <= status < 300:
            response_headers = Message()
            for name, value in case.get("headers", {}).items():
                response_headers[name] = value
            raise urllib.error.HTTPError(request.full_url, status, DEVICE_KEY, response_headers,
                                         io.BytesIO(DEVICE_KEY.encode()))
        faults = {
            "timeout": urllib.error.URLError(TimeoutError(DEVICE_KEY)),
            "network": urllib.error.URLError(OSError(DEVICE_KEY)),
            "certificate": urllib.error.URLError(ssl.SSLCertVerificationError(DEVICE_KEY)),
            "handshake": ssl.SSLError(DEVICE_KEY),
        }
        fault = case.get("fault")
        if fault in faults:
            raise faults[fault]
        body = b"\xff" if fault == "invalid-utf8" else case.get("body", GOOD_BODY).encode()
        return Reply(body.ljust(case.get("size", 0), b" "))

    def unexpected(*args, **kwargs):
        raise AssertionError("a real key lookup or network connection was attempted")

    absent_root = pathlib.Path("absent-project")
    cases = []
    with (patch.object(socket, "create_connection", unexpected),
          patch.object(secrets, "system_keychain", unexpected),
          patch.object(urllib.request.OpenerDirector, "open", unexpected)):
        desktop_preview = desktop.run_jev("prepare-test", absent_root, io.BytesIO())
        for name, case in CASES.items():
            ack = case.get("ack", token)
            if ack == "upper":
                ack = token.upper()
            authorizations = []
            env = Environment({key_name: case["environment"]} if "environment" in case else {})
            store = Store()
            with patch.object(urllib.request.OpenerDirector, "open", open_recorded):
                if case.get("desktop"):
                    with (patch.object(secrets, "system_keychain", return_value=store),
                          patch("os.environ", env.values)):
                        result = desktop.run_jev("test", absent_root, io.BytesIO(ack.encode()))
                else:
                    result = jev.run_test(ack=ack, env=env, store=store)
            if authorizations:
                key = case.get("environment", "") if result["source"] == "environment" else DEVICE_KEY
                assert authorizations == ["Bearer " + key], name
            assert ENV_KEY not in str(result) and DEVICE_KEY not in str(result), name
            cases.append({"name": name, **case, "result": result, "requests": len(authorizations),
                          "key_reads": store.reads, "env_reads": env.reads})

    assert wire is not None and set(read_sizes) == {typesafe.RESPONSE_LIMIT + 1}
    wire["limit"] = typesafe.RESPONSE_LIMIT
    # urllib's HTTP handler adds Connection: close and http.client adds Accept-Encoding: identity.
    wire["headers"].update({"connection": "close", "accept-encoding": "identity"})
    return {"release": RELEASE, "preview": desktop_preview, "raw_preview": raw_preview, "wire": wire, "cases": cases}


def main():
    parser = argparse.ArgumentParser(description="Generate or check the native probe fixture against v1.7.14.")
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as folder:
        archive = subprocess.run(["git", "archive", RELEASE, "src/oah"], cwd=ROOT,
                                 stdout=subprocess.PIPE, check=True).stdout
        with tarfile.open(fileobj=io.BytesIO(archive)) as tree:
            tree.extractall(folder, filter="data")
        sys.path.insert(0, str(pathlib.Path(folder) / "src"))
        import oah
        from oah import project_tools_extensions, project_tools_jev, secrets
        from oah.rerank import typesafe

        assert oah.__version__ == "1.7.14"
        fixture = released_fixture(project_tools_jev, project_tools_extensions, secrets, typesafe)
    if args.check:
        if json.loads(FIXTURE.read_text(encoding="utf-8")) != fixture:
            raise SystemExit("The Rust fixture differs from the pinned v1.7.14 probe")
        print(f"v1.7.14 {RELEASE}: preview, POST, and {len(fixture['cases'])} offline cases matched the fixture")
    else:
        cases = fixture.pop("cases")
        print(json.dumps(fixture, indent=2)[:-2] + ',\n  "cases": [')
        print(",\n".join("    " + json.dumps(case) for case in cases))
        print("  ]\n}")


if __name__ == "__main__":
    main()
