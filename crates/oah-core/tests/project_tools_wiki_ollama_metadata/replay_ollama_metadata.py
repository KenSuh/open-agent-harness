from dataclasses import asdict
import json
from pathlib import Path
import subprocess
import sys
import unicodedata


RELEASE = "a02ace8a61a86562eced2d32a093739584f47150"


def observe(sidecar, fixture):
    expected_calls = ("/api/version", "/api/tags", "/api/embed")[: fixture["requests"]]
    calls = []

    def reply(_base, path, payload, _timeout, **_options):
        calls.append(path)
        assert tuple(calls) == expected_calls[:len(calls)], calls
        if path == "/api/embed":
            assert payload == {"model": fixture["name"], "input": sidecar.PROBE_TEXT}
        else:
            assert payload is None
        field = {"/api/version": "version", "/api/tags": "tags", "/api/embed": "embedding"}[path]
        try:
            return json.loads(fixture[field])
        except ValueError:
            raise sidecar.Refusal(sidecar.CODE_OLLAMA_DOWN, "invalid fixture JSON") from None

    sidecar._ollama = reply
    tools = sidecar.LocalTools(("fixture-gbrain",), "fixture-base", fixture["name"], fixture["configured"])
    try:
        version, model = sidecar._checked_model(tools.ollama_url, tools, sidecar.Timeouts())
        result = {"version": version, **asdict(model)}
    except sidecar.Refusal as error:
        result = {"code": error.code}
    assert tuple(calls) == expected_calls, (fixture["label"], calls)
    return result


def main():
    checkout = Path(sys.argv[1]).resolve()

    def git(*args):
        return subprocess.check_output(["git", "--no-optional-locks", "-C", checkout, *args])

    assert git("rev-parse", "HEAD").decode().strip() == RELEASE, checkout
    assert not git("status", "--porcelain", "--untracked-files=all", "--ignored=matching", "--", "src")
    assert (sys.implementation.name, sys.version_info[:2], unicodedata.unidata_version,
            sys.get_int_max_str_digits()) == ("cpython", (3, 14), "16.0.0", 4300)
    source = "src/oah/project_tools_wiki_index.py"
    assert (checkout / source).read_bytes() == git("show", f"{RELEASE}:{source}")

    def deny_network(event, _args):
        if event.startswith("socket."):
            raise AssertionError(f"unexpected network operation: {event}")

    sys.addaudithook(deny_network)
    sys.path.insert(0, str(checkout / "src"))
    from oah import project_tools_wiki_index as sidecar

    assert Path(sidecar.__file__).resolve() == checkout / source
    cases = json.load(sys.stdin)
    for item in cases:
        fixture = item["fixture"]
        result = observe(sidecar, fixture)
        assert result == item["rust"], (fixture["label"], fixture["name"], result, item["rust"])
    print(f"Ollama metadata replay matched {len(cases)}/{len(cases)} with {RELEASE} ({sys.version.split()[0]})")


if __name__ == "__main__":
    main()
