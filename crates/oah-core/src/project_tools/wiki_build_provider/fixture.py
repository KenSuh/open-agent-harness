import hashlib
import json
import os
import pathlib
import socketserver
import subprocess
import sys
import time
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, HTTPServer


def append(path, data):
    with path.open("a", encoding="utf-8") as stream:
        stream.write(json.dumps(data) + "\n")


def serve(log):
    host = "127.0.0.1"

    class LoopbackHTTPServer(HTTPServer):
        def server_bind(self):
            # HTTPServer does a reverse lookup before listen(), even for a numeric address.
            socketserver.TCPServer.server_bind(self)
            self.server_name = host
            self.server_port = self.server_address[1]

    class Ollama(BaseHTTPRequestHandler):
        embedding_calls = 0

        def answer(self):
            length = int(self.headers.get("Content-Length", "0"))
            payload = json.loads(self.rfile.read(length)) if length else None
            status = 200
            if self.path == "/api/version":
                result = {"version": "0.0.7"}
            elif self.path == "/api/tags":
                result = {"models": [{"name": "bge-m3:latest", "digest": "79" * 32,
                                      "size": 4096, "capabilities": ["embedding"]}]}
            elif self.path == "/api/embed":
                result = {"embeddings": [[0.1, 0.2, 0.3]]}
            elif self.path == "/v1/embeddings":
                type(self).embedding_calls += 1
                if self.embedding_calls == 2:
                    status, result = 503, {"error": "fixture model busy"}
                else:
                    result = {"data": [{"embedding": [0.1, 0.2, 0.3]}]}
            else:
                status, result = 404, {"error": "unknown endpoint"}
            append(log, {"method": self.command, "path": self.path, "body": payload,
                         "status": status, "reply": result})
            body = json.dumps(result).encode("utf-8")
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        do_GET = do_POST = answer

        def log_message(self, format, *args):
            pass

    with LoopbackHTTPServer((host, 0), Ollama) as listener:
        print(listener.server_port, flush=True)
        listener.serve_forever()


def tool(args):
    home = pathlib.Path(os.environ["GBRAIN_HOME"])
    gen = home.parent
    assert pathlib.Path.cwd() == gen / "work"
    assert home == pathlib.Path(os.environ["HOME"])
    assert pathlib.Path(os.environ["TMPDIR"]).parent == gen / "tmp"
    assert pathlib.Path(os.environ["GIT_CONFIG_GLOBAL"]) == gen / "gitconfig"
    assert not any(key in os.environ for key in ("OPENAI_API_KEY", "HTTP_PROXY", "GIT_DIR"))
    env = {key: os.environ[key] for key in ("GBRAIN_SELF_UPGRADE_MODE", "GBRAIN_SKIP_STARTUP_HOOKS",
           "GBRAIN_NO_AUTOPILOT_INSTALL", "GBRAIN_TELEMETRY", "GIT_CEILING_DIRECTORIES", "OLLAMA_BASE_URL")}
    append(pathlib.Path("calls.jsonl"), {"args": args, "env": env, "cwd": str(pathlib.Path.cwd())})
    brain = home / ".gbrain"
    store = brain / "state.json"

    def option(name):
        return args[args.index(name) + 1]

    def write(path, data):
        path.write_text(json.dumps(data), encoding="utf-8")

    action = args[0]
    mode_file = gen / "mode"
    mode = mode_file.read_text(encoding="utf-8") if mode_file.exists() else "retry"
    if action == "init":
        brain.mkdir()
        db = brain / "brain.pglite"
        db.mkdir()
        write(brain / "config.json", {"engine": "pglite", "database_path": str(db if mode != "unsafe" else gen.parent),
              "embedding_model": option("--embedding-model"), "embedding_dimensions": option("--embedding-dimensions")})
        write(store, {})
        return 0
    state = json.loads(store.read_text(encoding="utf-8"))
    if action == "sources":
        assert args[2] == "oah-wiki"
        if args[1] == "add":
            state["mirror"] = option("--path")
        else:
            state[args[1]] = True
    elif action == "sync":
        if mode == "timeout":
            time.sleep(30)
            pathlib.Path("late-write").touch()
        mirror = pathlib.Path(state["mirror"])
        assert mirror == gen / "mirror" and state["mirror-readonly"] and state["default"]
        sha = subprocess.check_output(["git", "-C", str(mirror), "rev-parse", "HEAD"], text=True).strip()
        state["commit"] = sha
        state["notes"] = {}
        state["pages"] = []
        state["stale"] = []
        state["embedded"] = []
        for path in sorted(mirror.glob("*.md")):
            body = path.read_bytes()
            state["notes"][path.name] = hashlib.sha256(body).hexdigest()
            if b"\nslug:" in body:
                continue
            state["pages"].append({"slug": "wiki/" + path.stem})
            state["stale"].extend(body.decode("utf-8").strip().split("\n\n"))
        print("gbrain fixture: sync complete")
        print(json.dumps({"sources": [{"watermark": {"indexed_through": {"commit": sha}}}]}))
    elif action == "embed":
        batch = state["stale"][:1]
        if batch:
            request = urllib.request.Request(os.environ["OLLAMA_BASE_URL"] + "/embeddings", method="POST",
                       data=json.dumps({"model": "bge-m3", "input": batch}).encode("utf-8"),
                       headers={"Content-Type": "application/json"})
            try:
                with urllib.request.build_opener(urllib.request.ProxyHandler({})).open(request, timeout=2) as response:
                    assert len(json.load(response)["data"][0]["embedding"]) == 3
            except urllib.error.HTTPError as error:
                print(f"Ollama HTTP {error.code}", file=sys.stderr)
                return 1
            state["embedded"].append(state["stale"].pop(0))
        print(json.dumps({"embedded": len(batch), "failures": 0}))
    elif action == "stats":
        print(json.dumps({"page_count": len(state["pages"]), "chunk_count": len(state["embedded"] + state["stale"]),
                          "embedded_count": len(state["embedded"])}))
    elif action == "list":
        print(json.dumps(state["pages"][:int(option("--limit"))]))
    elif action == "--version":
        print("  gbrain   0.0.0-fixture  \nsecond line of output")
    else:
        return 2
    write(store, state)
    return 0


if sys.argv[1] == "serve":
    serve(pathlib.Path(sys.argv[2]))
else:
    raise SystemExit(tool(sys.argv[1:]))
