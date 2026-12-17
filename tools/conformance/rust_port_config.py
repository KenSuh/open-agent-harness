# 설정 읽기 이관 검증: 격리된 릴리스 원본과 실제 코어·읽기 전용 단위를 대조한다.
"""Check read-only oah-core observations against the isolated 1.7.13 Python oracle."""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import stat
import sys
import tempfile
import tomllib
from typing import TypeAlias, TypedDict

if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from tools.conformance import rust_port_phase0 as phase
from tools.conformance.rust_port_phase0 import require

FIXTURES = phase.FIXTURES / "config"
CASES_SHA256 = "168f07e36b370172af033b6124e7eb230e5cda379514d724b2effa51e8f8bdad"
CONFIG = ".oah/config.toml"
ORIGINAL = ["python3", "-S", "-m", "config_probe"]

RELEASE_CONFIG = "cfe40ce49262f62c16f45f051d5c6e44266f5f5d8490b2aa68d8ffdcf5b4b219"
TOOL_LOCK = "89fa821a5e2dffee5278937e8eda28a03132722775734b89326958def57c1991"
CORE = Path("crates/oah-core")
OBSERVER = Path("crates/oah-conformance/tests/support/config_observer.rs")
ADAPTER_IMPORT = "from oah.config import ConfigError, impact_section, load_config, parse_config, project_tools\n"
SHARED = r'''
from collections.abc import Mapping
import datetime as dt
import json
from pathlib import Path
import struct
import tomllib

def _typed(value):
    if isinstance(value, Mapping):
        return {"table": [[k, _typed(v)] for k, v in value.items()]}
    if isinstance(value, (list, tuple)):
        return {"array": [_typed(v) for v in value]}
    if isinstance(value, float):
        return {"float": struct.pack(">d", value).hex()}
    if isinstance(value, int) and not -(2**63) <= value < 2**63:
        return {"integer_hex": format(value, "x")}
    if isinstance(value, (dt.date, dt.time)):
        return {type(value).__name__: value.isoformat().replace("+00:00", "Z")}
    return value

def _request(req):
    try:
        if not isinstance(req, dict):
            raise ValueError
        for k, v in req.items():
            if k in ("tools", "impact", "invalid", "anonymous"):
                if v is not True:
                    raise ValueError
            elif k not in ("section", "defaults", "none", "tuple", "label") or not isinstance(v, str):
                raise ValueError
        if "section" not in req:
            if req.keys() & {"defaults", "none", "tuple", "impact"}:
                raise ValueError
            return req, None
        if "tools" in req or ("impact" in req and req["section"] != "impact"):
            raise ValueError
        defaults = tomllib.loads(req["defaults"])
        if "none" in req:
            defaults[req["none"]] = None
        if "tuple" in req:
            key = req["tuple"]
            if not isinstance(defaults[key], list):
                raise ValueError
            defaults[key] = tuple(defaults[key])
        return req, defaults
    except (KeyError, TypeError, ValueError):
        raise ValueError("invalid config request") from None

def _parse(text, req):
    data = text.encode() + (b"\xff" if req.get("invalid") else b"")
    path = None if req.get("anonymous") else Path(".oah/config.toml")
    return parse_config(data, path=path, label=req.get("label"))

def _read(config, req, defaults):
    if defaults is None:
        return {"exists": config.path is not None, "sections": config.sections(), "raw": _typed(config.raw)}
    merged = impact_section(config, defaults) if req.get("impact") else config.section(req["section"], defaults)
    result = _typed(merged)
    if "tuple" in req:
        result["tuple"] = isinstance(merged[req["tuple"]], tuple)
    return result
'''

ORACLE = SHARED + '''
def _observe(text, request):
    req, defaults = _request(request)
    try:
        config = load_config(Path(".")) if text is None else _parse(text, req)
        result = {"ok": project_tools(config).view() if req.get("tools") else _read(config, req, defaults)}
    except ConfigError as exc:
        code, separator, message = str(exc).partition(": ")
        assert separator and code == exc.code
        result = {"code": code, "message": message}
    except (OverflowError, ValueError) as exc:
        result = {"exception": type(exc).__name__}
    return result

'''

UNIT = SHARED + '''
def observe(text: str, request: dict) -> dict:
    req, defaults = _request(request)
    if "impact" in req or "tools" in req:
        raise ValueError("invalid config request")
    try:
        result = _read(_parse(text, req), req, defaults)
    except ConfigError as exc:
        kind = {"OAH_CONFIG_INVALID": ValueError, "OAH_CONFIG_UNKNOWN_KEY": LookupError}[exc.code]
        raise kind("[" + exc.code + "]") from None
    except (OverflowError, ValueError) as exc:
        raise type(exc)("integer conversion") from None
    return json.loads(json.dumps(result, sort_keys=True))
'''

ENTRY = '''
import json
import sys
from config_unit import _observe
assert sys.argv[1] == "read" and len(sys.argv) == 3
print(json.dumps(_observe(*json.loads(sys.argv[2])), sort_keys=True, ensure_ascii=False, separators=(",", ":")))
'''

PORT = '''
pub fn observe(text: String, request: serde_json::Value) -> Result<serde_json::Value, String> {
    let mut answer = observer::parse(&text, &request)?;
    answer.sort_all_objects();
    if let Some(ok) = answer.get_mut("ok") {
        return Ok(ok.take());
    }
    if let Some(kind) = answer["exception"].as_str() {
        return Err(format!("{kind}: integer conversion"));
    }
    let code = answer["code"].as_str().ok_or("missing config code")?;
    let kind = match code {
        "OAH_CONFIG_INVALID" => "ValueError",
        "OAH_CONFIG_UNKNOWN_KEY" => "LookupError",
        _ => return Err(format!("RuntimeError: unexpected config code [{code}]")),
    };
    Err(format!("{kind}: [{code}]"))
}
'''

ADAPTER = '''
pub fn encode(text: Option<&str>, request: &Json) -> Result<Json, String> {
    let mut response = app::observe(Path::new("."), text, request)?;
    response.sort_all_objects();
    Ok(response)
}

pub fn request(spec: &str) -> Result<String, String> {
    let (text, request): (Option<String>, Json) = serde_json::from_str(spec).map_err(|_| INVALID)?;
    encode(text.as_deref(), &request).map(|value| value.to_string())
}
'''

GLUE = '''
use clap::ArgMatches;
use std::ffi::OsString;
use std::process::ExitCode;

pub fn run(_: &str, matches: &ArgMatches) -> ExitCode {
    let Some(input) = matches.get_one::<OsString>("args").and_then(|s| s.to_str()) else {
        return ExitCode::FAILURE;
    };
    match observer::request(input) {
        Ok(output) => {
            println!("{output}");
            ExitCode::SUCCESS
        }
        Err(_) => ExitCode::FAILURE,
    }
}
'''


def compact(value):
    return json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":"))


def cases(raw):
    result = {}
    for name, case in phase.document(raw).items():
        text = case.pop("text")
        if text is not None:
            text = text.replace("\\\\", "\\")
        parse = case.pop("parse", False) or "label" in case or case.get("invalid")
        files = {} if parse or text is None else {CONFIG: text}
        args = [text if parse else None, case]
        result[name] = {"args": ["read", compact(args)], "files": files}
    return result


def unit_args(case) -> tuple[str, dict[str, str | bool]]:
    """Keep TOML as the mutable argument. The recorded request selects a section and
    TOML defaults, optional none/tuple keys, label, invalid UTF-8 or anonymous input.
    Only the app handles tools, impact and filesystem access.
    """
    text, spec = phase.document(case["args"][1])
    if text is not None:
        return text, spec
    if CONFIG in case["files"]:
        return case["files"][CONFIG], spec
    return "", {**spec, "anonymous": True}


def setup(work, inputs):
    lab = work / "lab"
    env = phase.environment(lab)
    oracle = lab / "oracle"
    phase.baseline(oracle)
    for name in ("tests/test_config.py", "crates/oah-core/tests/config_samples/project_tools.json"):
        result = phase.capture(["/usr/bin/git", "cat-file", "blob", f"{phase.BASE}:{name}"],
                               cwd=phase.ROOT, env=phase.NO_CONFIG, timeout=30)
        require(result.returncode == 0, "release test input missing")
        target = oracle / name
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(result.stdout)
    tests = phase.execute(lab, env, oracle, ["python3", "-S", "-m", "unittest", "tests.test_config"])
    require(tests.returncode == 0 and tests.stderr.rstrip().endswith(b"OK"), "release config tests failed")
    require(b"Ran 34 tests" in tests.stderr, "incomplete Python release suite")
    phase.pinned(oracle / "src/oah/config.py", RELEASE_CONFIG)
    (oracle / "src/config_unit.py").write_text(ADAPTER_IMPORT + ORACLE, encoding="utf-8")
    (oracle / "src/config_probe.py").write_text(ENTRY, encoding="utf-8")
    files = [("tests", tests.stderr), ("cases.json", inputs)]
    for name, case in cases(inputs).items():
        files.append((f"{name}.json", case["args"][1].encode()))
        text, request = unit_args(case)
        files.append((f"{name}-request.json", compact(request).encode()))
        files.append((f"{name}-text.json", compact(text).encode()))
        defaults = request.get("defaults")
        if isinstance(defaults, str):
            files.append((f"{name}-defaults.toml", defaults.encode()))
        if case["files"] and text:
            files.append((f"{name}.toml", text.encode()))
    return lab, env, files


def observe(lab, env, command, name, case):
    root = lab / "scratch/checks" / name
    root.mkdir()
    for path, text in case["files"].items():
        target = root / path
        target.parent.mkdir()
        target.write_bytes(text.encode())
        target.chmod(0o644)

    def snapshot():
        regular = phase.recording_files(lab / "scratch", root)
        return ([(p, p.read_bytes(), st.st_mode, st.st_mtime_ns) for p, st in regular],
                [(p, p.stat().st_mtime_ns) for p in [root, *sorted(root.rglob("*"))] if p.is_dir()])

    before = snapshot()
    reply = phase.execute(lab, env, root, [*command, *case["args"]])
    require(snapshot() == before, "config read wrote to the case directory")
    require(reply.returncode == 0 and not reply.stderr, "config observer failed")
    return reply.stdout


def source(work, raw):
    lab, env, files = setup(work, raw)
    answers = {}
    for name, case in cases(raw).items():
        data = observe(lab, env, ORIGINAL, name, case)
        files.append((f"{name}.stdout", data))
        answers[name] = phase.document(data)
    return lab, env, files, answers


def contract(answers):
    # FORMAT.md permits literal backslashes in pairs. Scan the original streams independently.
    records = {name: {**answer, "message": answer["message"].replace("\\", "\\\\")}
               if "message" in answer else answer for name, answer in answers.items()}
    return phase.canonical({"answers": records, "base": phase.BASE})


def rules(run):
    text = (phase.ROOT / "PORTING.md").read_text(encoding="utf-8")
    section = text.split("## Rules for each slice")[1].split("## Reviewed inputs")[0]
    expected = [" ".join(row.split()) for row in re.split(r"(?m)^\d+\. ", section)[1:]]
    require(len(expected) == 6, "unexpected port rules")
    run("rules", ".", *[arg for rule in expected for arg in ("--add", rule)])
    actual = run("rules", ".").stdout.decode()
    require(all(rule in actual for rule in expected), "incomplete port rules")


def recorded_answer(row):
    def wire(fields):
        if set(fields) == {"$int"}:
            number = int(fields["$int"])
            require(str(number) == fields["$int"] and abs(number) >= 2**53, "invalid wire integer")
            return number
        return fields

    if "error" in row:
        if row["error"] in {"OverflowError: integer conversion", "ValueError: integer conversion"}:
            return {"exception": row["error"].split(":")[0]}
        kinds = {"ValueError: [OAH_CONFIG_INVALID]": "OAH_CONFIG_INVALID",
                 "LookupError: [OAH_CONFIG_UNKNOWN_KEY]": "OAH_CONFIG_UNKNOWN_KEY"}
        require(row["error"] in kinds, "unexpected config exception kind or code")
        return {"code": kinds[row["error"]]}
    return {"ok": json.loads(compact(row["ok"]), object_hook=wire)}


def record_unit(run, root, inputs, answers):
    module = phase.pinned(root.parents[1] / "oracle/src/oah/config.py", RELEASE_CONFIG)
    (root / "config_unit.py").write_bytes(module + UNIT.encode())
    included = {name: (text, spec) for name, case in inputs.items() for text, spec in [unit_args(case)]
                if "tools" not in spec and "impact" not in spec}
    require(len(included) == 48 and len(inputs) == 59, "unexpected config unit scope")
    specs = list(included.values())
    calls = [(text, spec, "code" in answers[name]) for name, (text, spec) in included.items()]
    (root / "test_probe.py").write_text(
        "import unittest, config_unit\nclass Read(unittest.TestCase):\n    def test_all(self):\n"
        f"        for text, request, fails in {calls!r}:\n"
        "            if fails:\n                with self.assertRaises((ValueError, LookupError)):\n"
        "                    config_unit.observe(text, request)\n"
        "            else:\n                config_unit.observe(text, request)\n", encoding="utf-8")
    # Only observe crosses PyO3. The unchanged release module runs under coverage in the same unit.
    names = re.findall(rb"^(?:class|def) ([A-Za-z]\w*)", module, re.MULTILINE)
    keep = [arg for name in names for arg in ("--keep", name.decode() + ": Python oracle behind observe")]
    run("bridge", ".", "config_unit.py", "--name", "config-rs", "--end-state", "scaffold", *keep)
    unit = root / "rust/config-rs"
    phase.recording_files(root, unit)
    manifest = unit / "rust-anything.json"
    bridge = phase.document(phase.read_recording(root, manifest))
    require([f["name"] for f in bridge["exports"]] == ["observe"] and not bridge.get("classes"),
            "unexpected unit API")
    requests = [phase.document(s) for s in sorted({compact(spec) for _, spec in specs})]
    bridge["domain"] = {"params": {"observe": {"request": requests}}}
    manifest.write_bytes(phase.canonical(bridge))
    captured = run("record", "rust/config-rs", "--from-tests", "--count", "0", "--pin-clock",
                   "--messages", "--explore-states", "0", "--", "python3", "-m", "unittest", "test_probe")
    require(b"Ran 1 test" in captured.stderr and captured.stderr.rstrip().endswith(b"OK"), "capture failed")
    phase.recording_files(root, unit)
    meta = phase.document(phase.read_recording(root, unit / "recorded-from.json"))
    rows = phase.read_recording(root, unit / "cases.jsonl").splitlines()
    require(len(rows) == len(specs) == meta["cases"] and not meta["dropped"] and meta["time_zone"]["pinned"]
            and meta["loosened"]["messages"] and not meta["loosened"]["ignore_key_order"]
            and meta["loosened"]["float_tolerance"] is None, "unit recording was incomplete or weakened")
    for raw, (name, spec) in zip(rows, included.items(), strict=True):
        answer = {k: v for k, v in answers[name].items() if k != "message"}
        row = phase.document(raw)
        require(row["fn"] == "observe" and row["args"] == list(spec) and row["post"] is True
                and row["from"]["file"] == "test_probe.py" and compact(recorded_answer(row)) == compact(answer),
                "recorded unit response differs from source")
    (unit / "src/port.rs").write_text(PORT, encoding="utf-8")
    manifest = unit / "Cargo.toml"
    manifest.write_text(manifest.read_text().replace("[dependencies]", '[dependencies]\nobserver = { path = "../read-observer" }'),
                        encoding="utf-8")
    return {"recorded": len(rows), "dropped": meta["dropped"], "coverage": meta["coverage"],
            "case_ids": list(included), "request_domain": requests, "requests": len(requests),
            "release_bytes": len(module), "release_sha256": RELEASE_CONFIG}, [answers[n] for n in included]


def sha(data):
    return hashlib.sha256(data).hexdigest()


def product_inputs():
    names = [Path(p) for p in (
        "Cargo.toml", "Cargo.lock", "crates/oah-core/Cargo.toml", "crates/oah-core/build.rs",
        "crates/oah-cli/Cargo.toml", "crates/oah-conformance/Cargo.toml", "tools/conformance/rust_port_config.py",
        "tools/conformance/rust_port_phase0.py", "tools/privacy_scan.py", "PORTING.md",
        "crates/oah-conformance/src/runner.rs", "crates/oah-conformance/tests/config.rs",
        "crates/oah-conformance/tests/config_source.rs", "crates/oah-core/tests/config_read.rs",
        "crates/oah-core/tests/config_save.rs",
        "src/oah/impact/ts_project_host.cjs", "src/oah/impact/ts_call_sites.cjs",
    )] + [OBSERVER]
    for folder in ("crates/oah-core/src", "src/oah/templates", "skills/mattpocock-skills"):
        names.extend(p.relative_to(phase.ROOT) for p in (phase.ROOT / folder).rglob("*") if p.is_file())
    return {str(name): sha(phase.read_recording(phase.ROOT, phase.ROOT / name)) for name in sorted(names)}


def read_closure(work, inputs):
    folder = work / "slice"
    src = folder / "src"
    config = ("datetime", "error", "file", "integer", "merge", "source", "table", "value")
    copies = [f"config/{name}.rs" for name in config]
    for name in copies:
        path = src / name
        path.parent.mkdir(parents=True, exist_ok=True)
        product = CORE / "src" / name
        path.write_bytes(phase.pinned(work / "candidate" / product, inputs[str(product)]))

    error = CORE / "src/error.rs"
    code = phase.pinned(work / "candidate" / error, "6f8ef3cba40d723366e2fdc3e1beb2e22e9ffa819ef35e471e842f315206e414")
    lines = code.splitlines(keepends=True)
    spans = {}
    declarations = []
    for number, symbol in ((33, "PLAN_STALE"), (51, "PROJECT_CHANGED")):
        declaration = lines[number - 1]
        require(declaration == f'    pub const {symbol}: &str = "OAH_{symbol}";\n'.encode(),
                "unexpected shared error declaration")
        declarations.append(declaration)
        spans[symbol] = {"source": str(error), "line": number, "sha256": sha(declaration)}
    (src / "error.rs").write_bytes(b"pub mod codes {\n" + b"".join(declarations) + b"}\n")
    aliases = (work / "candidate" / CORE / "src/config/mod.rs").read_text().splitlines()
    alias = next(line for line in aliases if line.startswith("pub type SourceTable "))
    require(alias == "pub type SourceTable = value::Table<SourceValue>;", "unexpected table alias")
    modules = {
        "lib.rs": ["pub mod config;", "mod error;"],
        "config/mod.rs": [*(f"mod {name};" for name in config), "pub use error::ConfigError;",
                          "pub use file::ConfigFile;", "pub use source::{SourceConfig, SourceValue};",
                          "pub use value::{DatetimeKind, Value};", alias],
    }
    for name, rows in modules.items():
        require(all(re.fullmatch(r"(?:pub )?mod \w+;|pub use [\w:{}, ]+;", line) or line == alias for line in rows),
                "unexpected slice module body")
        (src / name).write_text("\n".join(rows) + "\n", encoding="utf-8")
    core = (work / "candidate" / CORE / "Cargo.toml").read_text()
    dependencies = ("num-bigint", "num-traits", "toml_edit", "toml_parser")
    rows = [line for line in core.splitlines() if line.partition(" = ")[0] in dependencies]
    require(len(rows) == len(dependencies), "missing slice dependency")
    (folder / "Cargo.toml").write_text(
        '[package]\nname = "oah-core"\nversion = "1.7.13"\nedition = "2024"\npublish = false\n'
        '[dependencies]\n' + "\n".join(rows) + "\n", encoding="utf-8")
    return {"copies": copies, "constants": spans, "dependencies": dependencies, "declarations": rows}


def native_crates(root, work, inputs):
    candidate = work / "candidate"
    for name, digest in inputs.items():
        path = candidate / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(phase.pinned(phase.ROOT / name, digest))
    closure = read_closure(work, inputs)
    observer = (candidate / OBSERVER).read_bytes()
    boundary = b"pub mod app {"
    require(observer.count(boundary) == 1, "missing full-app observer boundary")
    memory = observer.partition(boundary)[0]
    closure["observer"] = {"source": str(OBSERVER), "prefix_bytes": len(memory), "sha256": sha(memory)}
    for name, core, source_bytes in (("observer", candidate / CORE, observer + ADAPTER.encode()),
                                     ("read-observer", work / "slice", memory)):
        crate = root / "rust" / name
        (crate / "src").mkdir(parents=True)
        (crate / "Cargo.toml").write_text(
            '[package]\nname = "observer"\nversion = "0.1.0"\nedition = "2024"\npublish = false\n'
            f'[dependencies]\noah-core = {{ path = {json.dumps(os.path.relpath(core, crate))} }}\nserde_json = "1"\n',
            encoding="utf-8")
        (crate / "src/lib.rs").write_bytes(source_bytes)
    return closure


def compiler_inputs(root, work):
    files = {}
    for folder in ("config-rs", "observer", "read-observer", "app", "slice"):
        crate = work / "slice" if folder == "slice" else root / "rust" / folder
        names = [crate / "Cargo.toml", *sorted((crate / "src").rglob("*"))]
        names.extend(crate / name for name in ("build.rs", "Cargo.lock") if (crate / name).exists())
        if folder == "config-rs":
            names.extend(crate / name for name in ("rust-anything.json", "recorded-from.json", "cases.jsonl",
                                                   "python/config_rs/__init__.py", "pinned.json", "test-inputs.jsonl"))
        for path in names:
            if not path.is_dir():
                files[f"{folder}/{path.relative_to(crate)}"] = phase.read_recording(work, path)
    for name in ("config_unit.py", "test_probe.py"):
        files[name] = phase.read_recording(root, root / name)
    return files


def verify_copies(work, inputs, closure):
    require(product_inputs() == inputs, "product changed during verification")
    for name, digest in inputs.items():
        phase.pinned(work / "candidate" / name, digest)
    for name in closure["copies"]:
        phase.pinned(work / "slice/src" / name, inputs[str(CORE / "src" / name)])


def packages(lock):
    return {(p["name"], p["version"], p["source"], p["checksum"])
            for p in tomllib.loads(lock.read_text())["package"] if "source" in p}


def seed_registry(registry, work, recorder, tooling):
    index = "index.crates.io-1949cf8c6b5b557f"
    private = work / "cargo/registry"
    cache = private / "cache" / index
    cache.mkdir(parents=True)
    phase.pinned(tooling / "Cargo.lock", TOOL_LOCK)
    for source, locks in ((registry, (phase.ROOT / "Cargo.lock", recorder / "Cargo.lock")),
                          (tooling / "cargo/registry", (tooling / "Cargo.lock",))):
        shutil.copytree(source / "index" / index / ".cache", private / "index" / index / ".cache", dirs_exist_ok=True)
        for name, version, _, digest in set().union(*(packages(lock) for lock in locks)):
            archive = source / "cache" / index / f"{name}-{version}.crate"
            if archive.is_file():
                (cache / archive.name).write_bytes(phase.pinned(archive, digest))
    shutil.copyfile(registry / "index" / index / "config.json", private / "index" / index / "config.json")


def resolve_lock(crate, build_env, supplement=None):
    locked = phase.ROOT / "Cargo.lock"
    allowed = packages(locked)
    if supplement:
        phase.pinned(supplement, TOOL_LOCK)
        allowed |= packages(supplement)
    lock = crate / "Cargo.lock"
    shutil.copyfile(locked, lock)
    result = phase.capture(["cargo", "tree", "--offline"], cwd=crate, env=build_env, timeout=120)
    require(result.returncode == 0, "cannot resolve observer from locked registry")
    require(packages(lock) <= allowed, "unapproved dependency in scratch build")
    return sha(lock.read_bytes())


def build_native(root, build_env, binary):
    app = root / "rust/app"
    phase.recording_files(root, app)
    manifest = app / "Cargo.toml"
    original = phase.read_recording(root, manifest).decode()
    require(original.count('clap = "4"') == 1, "unexpected generated dependencies")
    clap = next(line for line in (phase.ROOT / "crates/oah-cli/Cargo.toml").read_text().splitlines()
                if line.startswith("clap = "))
    manifest.write_text(original.replace('clap = "4"', clap), encoding="utf-8")
    digest = resolve_lock(app, build_env)
    phase.build(app, {**build_env, "CARGO_NET_OFFLINE": "true"})
    target = Path(build_env["CARGO_TARGET_DIR"])
    built = target / "debug/config-probe"
    status = phase.recording_stat(target, built)
    require(status is not None and stat.S_ISREG(status.st_mode), "unexpected observer binary")
    shutil.copy2(built, binary)
    phase.pinned(app / "Cargo.lock", digest)
    return digest


def require_native(stats):
    fallback = stats.get("fallback")
    require(stats["build"] == ["config-candidate"] and fallback is not None and fallback["cases"] == 0
            and fallback["total"] == stats["total"] and not fallback["names"], "native proof requires zero fallback")


def replay_unit(root, lab, env, files, expected):
    log = root / "unit-fallback.log"
    env = {**env, "RUST_ANYTHING_FALLBACK_LOG": str(log)}
    recorded = phase.read_recording(root, root / "rust/config-rs/cases.jsonl").splitlines()
    require(len(recorded) == len(expected), "unit recording changed during wiring")
    for index, line in enumerate(recorded):
        case = phase.document(line)
        data = observe(lab, env, ["config-candidate"], f"unit-{index}", {"files": {}, "args": ["read", compact(case["args"])]})
        require(data == compact(expected[index]).encode() + b"\n", "native unit mismatch")
        files.append((f"unit-{index}.stdout", data))
    require(phase.read_recording(root, log) == b"", "unit replay fell back to the original")
    return {"matched": len(recorded), "skipped": 0, "fallback": 0}


def replay(run, root, lab, env, build_env, inputs, answers, files):
    (root / "inputs.jsonl").write_bytes(b"".join(
        json.dumps({"name": name, **case}).encode() + b"\n" for name, case in inputs.items()))
    recorded = phase.document(run("app", "record", ".", "--json", "--no-traps", "--stderr", "exact",
                                  "--inputs", "inputs.jsonl", "--name", "config-probe", "--timeout", "10",
                                  "--", *ORIGINAL).stdout)
    require(recorded["cases"] == recorded["inputs"] == len(inputs)
            and sorted(recorded["recorded"]) == sorted(inputs) and recorded["run"] == ORIGINAL
            and not any(recorded[k] for k in ("noisy", "noise", "unstable", "timed_out", "examples", "traps")),
            "app recording incomplete or normalized")

    def check(*args, override=None):
        phase.recording_files(root, root / "rust/app-cases")
        stats = phase.document(run("app", "replay", ".", "--json", "--redact", "--timeout", "10",
                                   *args, override=override).stdout)
        require(stats["total"] == stats["passed"] == len(inputs) and not stats["skipped"]
                and not stats["failures"], "incomplete replay")
        return stats

    original = check()
    door = phase.document(run("app", "front-door", ".", "--json", "--no-check").stdout)
    require(door["binary"] == "config-probe" and door["commands"] == ["read"], "unexpected command")
    # The existing Rust library has no PyO3 manifest. Keep wire and the locked build separate from the unit gate.
    wire = ("app", "wire", ".", "observer", "--command", "read", "--no-check", "--json")
    refused = phase.document(run(*wire, expected=2).stdout)
    require(refused["error"]["code"] == "not_bridged", "unexpected native gate error")
    run(*wire, "--skip-gate")
    glue = root / "rust/app/src/units/observer.rs"
    phase.read_recording(root, glue)
    glue.write_text(GLUE, encoding="utf-8")
    wired = phase.document(run(*wire, "--skip-gate").stdout)
    require(not wired["glue_pending"] and wired["commands"] == ["read"] and wired["unit"] == "observer",
            "incomplete native wiring")
    binary = Path(env["PATH"]) / "config-candidate"
    lock = build_native(root, build_env, binary)
    args = ("--build", binary.name)
    forced = check(*args, override={wired["switch"]: "original"})
    require(sorted(forced["fallback"]["names"]) == sorted(inputs), "forced fallback did not run Python")
    for negative in (original, forced):
        try:
            require_native(negative)
        except phase.Refused:
            continue
        raise phase.Refused("negative control accepted an original-only route")
    candidate = check(*args)
    require_native(candidate)
    for name, case in inputs.items():
        native = observe(lab, env, [str(binary)], f"{name}-rust", case)
        files.append((f"{name}-rust.stdout", native))
        source = (json.dumps(answers[name], ensure_ascii=False, separators=(",", ":")) + "\n").encode()
        require(native == source, "independent byte comparison failed")
        phase.check_record(lab / "scratch", name, case, {"status": 0, "stdout": source.decode(), "stderr": "",
                                                         "created": {}, "modified": {}, "deleted": []})
    return {"recorded": recorded["cases"], "matched": candidate["passed"], "skipped": candidate["skipped"],
            "fallback": candidate["fallback"]["cases"], "original": original["passed"],
            "forced_fallback": forced["fallback"]["cases"], "original_only": "refused", "independent": len(inputs),
            "native_lock_sha256": lock, "wire_gate": refused["error"]["code"]}


# Cargo runs outside Seatbelt. All Python children of the pinned gate re-enter Phase 0 with only
# its synthetic environment, clock and watchdog. Preserve driver results before held_out restores cases.
GATE_PYTHON = r'''
import json
import os
from pathlib import Path
import sys

work = Path(__file__).resolve().parents[1]
settings = json.loads((work / "launch.json").read_bytes())
sys.path.insert(0, settings["root"])
from tools.conformance import rust_port_phase0 as phase
lab = work / "lab"
env = settings["env"]
for key in ("NOW_MS", "SEED", "CASE", "COVERAGE", "COVERAGE_FILES", "PROGRESS", "UNIT_CONFIG_RS"):
    name = "RUST_ANYTHING_" + key
    if name in os.environ:
        env[name] = os.environ[name]
args = sys.argv[1:]
if not args or args == ["-"]:
    args = ["-c", sys.stdin.read()]
cwd = Path.cwd()
if not cwd.is_relative_to(lab / "scratch"):
    cwd = lab / "scratch/tmp"
result = phase.execute(lab, env, cwd, [str(Path(env["PATH"]) / "python3"), *args])
if result.returncode == 0 and len(args) >= 4 and Path(args[0]).name == "driver.py":
    if args[1] in ("diff", "record"):
        audit = work / "observed"
        with (audit / "calls").open("ab") as log:
            log.write(args[1].encode() + b"\n")
        if args[1] == "diff":
            for key, path in (("cases.jsonl", args[2]), ("diff.json", args[3])):
                data = phase.read_recording(lab / "scratch", Path(path))
                (audit / (str(os.getpid()) + "-" + key)).write_bytes(data)
sys.stdout.buffer.write(result.stdout)
sys.stderr.buffer.write(result.stderr)
sys.exit(result.returncode)
'''


def gate_environment(work, env, build):
    launch = work / "launch"
    launch.mkdir()
    (work / "observed").mkdir()
    (work / "launch.json").write_bytes(phase.canonical({"root": str(phase.ROOT), "env": env}))
    for name in ("python", "python3"):
        program = launch / name
        program.write_text(f"#!{sys.executable} -ISB\n" + GATE_PYTHON, encoding="utf-8")
        program.chmod(0o700)
    gate = {**build, "TMPDIR": env["TMPDIR"], "PATH": f'{launch}:{build["PATH"]}',
            "RUST_ANYTHING_PYTHON": str(launch / "python3"), "CARGO_TARGET_DIR": str(work / "gate-target"),
            "RUST_ANYTHING_COMMAND_TIMEOUT": "120", "RUST_ANYTHING_CASE_TIMEOUT": str(phase.CASE_TIMEOUT)}
    control = work / "outside-lab"
    control.write_bytes(b"synthetic")
    probe = """import os, pathlib, sys
assert os.environ["RUST_ANYTHING_COMMAND_TIMEOUT"] == "15"
assert os.environ["HOME"] == sys.argv[2] and "CARGO_HOME" not in os.environ
try:
    pathlib.Path(sys.argv[1]).read_bytes()
except PermissionError:
    print("denied")
"""
    result = phase.capture([gate["RUST_ANYTHING_PYTHON"], "-c", probe, control, env["HOME"]],
                           cwd=work, env=gate, timeout=phase.COMMAND_TIMEOUT)
    require(result.returncode == 0 and result.stdout == b"denied\n" and not result.stderr,
            "gate Python escaped the fixture boundary")
    return gate


def held_out(work, checked):
    audit = work / "observed"
    try:
        calls = phase.read_recording(work, audit / "calls").decode().splitlines()
        cases_paths = sorted(audit.glob("*-cases.jsonl"))
        diff_paths = sorted(audit.glob("*-diff.json"))
        require("record" in calls and calls.count("diff") >= 2, "gate did not isolate record and both diffs")
        require(len(cases_paths) == calls.count("diff")
                and [p.name.removesuffix("-cases.jsonl") for p in cases_paths]
                == [p.name.removesuffix("-diff.json") for p in diff_paths], "incomplete config driver recordings")
        samples = []
        files = []
        for index, (cases_path, diff_path) in enumerate(zip(cases_paths, diff_paths, strict=True)):
            data = phase.read_recording(work, cases_path)
            recording, streams = scan_unit_recordings(data, phase.read_recording(work, diff_path))
            files.extend((f"driver-{index}-{name}", raw) for name, raw in streams)
            if data != checked["config-rs/cases.jsonl"]:
                samples.append(recording)
    except (OSError, UnicodeError):
        raise phase.Refused("unreadable config driver recording") from None
    require(len(samples) == 1, "held-out evidence missing or ambiguous")
    domain = phase.document(checked["config-rs/rust-anything.json"])["domain"]["params"]["observe"]["request"]
    require(all(row["args"][1] in domain for row in samples[0]["cases"]), "held-out request left its domain")
    return samples[0], calls, files


def toml_strings(value):
    if isinstance(value, str):
        yield value
    elif isinstance(value, dict):
        for key, child in value.items():
            yield key
            yield from toml_strings(child)
    elif isinstance(value, list):
        for child in value:
            yield from toml_strings(child)


RecordingJson: TypeAlias = str | int | float | bool | None | list["RecordingJson"] | dict[str, "RecordingJson"]


class UnitMismatch(TypedDict):
    fn: str
    args: list[RecordingJson]
    actual: dict[str, RecordingJson]
    expected: dict[str, RecordingJson]


class UnitDiff(TypedDict):
    total: int
    passed: int
    failed: int
    legacy_cases: int
    empty_writes: int
    missing: list[str]
    mismatches: list[UnitMismatch]


class UnitRecording(TypedDict):
    cases: list[dict[str, RecordingJson]]
    diff: UnitDiff
    cases_sha256: str
    diff_sha256: str
    raw_cases: str
    raw_diff: str


def toml_literal(text: str) -> str:
    # The recursive decoder guesses JSON from the prefix of each string.
    return "TOML\n" + text


def scan_table_pairs(value: RecordingJson) -> list[RecordingJson]:
    if not isinstance(value, list):
        raise phase.Refused("invalid config table recording")
    pairs: list[RecordingJson] = []
    for pair in value:
        match pair:
            case [str() as key, leaf]:
                pairs.append([toml_literal(key), scan_toml_value(leaf)])
            case _:
                raise phase.Refused("invalid config table entry recording")
    return pairs


def scan_toml_value(value: RecordingJson) -> RecordingJson:
    match value:
        case str():
            return toml_literal(value)
        case bool() | int() | None:
            return value
        case {"table": pairs} if len(value) == 1:
            return {"table": scan_table_pairs(pairs)}
        case {"array": list() as items} if len(value) == 1:
            return {"array": [scan_toml_value(item) for item in items]}
        case {"float": str() as bits} if len(value) == 1 and re.fullmatch(r"[0-9a-f]{16}", bits):
            return value
        case {"integer_hex": str() as digits} if len(value) == 1 and re.fullmatch(r"-?[1-9a-f][0-9a-f]*", digits):
            require(not -(2**63) <= int(digits, 16) < 2**63, "noncanonical wide integer recording")
            return value
        case {"$int": str() as digits} if len(value) == 1 and re.fullmatch(r"-?[1-9][0-9]*", digits):
            return value
        case {"date": str()} | {"time": str()} | {"datetime": str()} if len(value) == 1:
            return value
        case _:
            raise phase.Refused("invalid config value recording")


def scan_arguments(
    args: RecordingJson, values: list[RecordingJson],
) -> tuple[list[RecordingJson], dict[str, RecordingJson]]:
    match args:
        case [str() as text, dict() as request]:
            pass
        case _:
            raise phase.Refused("invalid config argument recording")
    require(("section" in request) == ("defaults" in request)
            and ("section" in request or not request.keys() & {"none", "tuple"}), "invalid config request recording")
    projected: dict[str, RecordingJson] = {}
    for key, value in request.items():
        match key, value:
            case ("section" | "defaults" | "none" | "tuple"), str():
                projected[key] = toml_literal(value)
            case "label", str():
                projected[key] = value
            case ("anonymous" | "invalid"), True:
                projected[key] = value
            case _:
                raise phase.Refused("invalid config request recording")
    for document in (text, request.get("defaults")):
        if isinstance(document, str):
            try:
                parsed = tomllib.loads(document)
            except tomllib.TOMLDecodeError:
                continue
            values.extend(toml_literal(leaf) for leaf in toml_strings(parsed))
    return [toml_literal(text), projected], request


def scan_outcome(
    result: dict[str, RecordingJson], request: dict[str, RecordingJson], *, typed_error: bool = False,
) -> dict[str, RecordingJson]:
    error_fields = {"error", "error_type"} if typed_error else {"error"}
    if result.keys() == error_fields:
        require(all(isinstance(value, str) for value in result.values()), "invalid config error recording")
        return result
    require(result.keys() == {"ok"} and not typed_error, "invalid config outcome recording")
    value = result["ok"]
    if "section" in request:
        fields = {"table", "tuple"} if "tuple" in request else {"table"}
        if (not isinstance(value, dict) or value.keys() != fields
                or ("tuple" in value and not isinstance(value["tuple"], bool))):
            raise phase.Refused("invalid config section recording")
        return {"ok": {**value, "table": scan_table_pairs(value["table"])}}
    match value:
        case {"exists": bool() as exists, "sections": list() as sections, "raw": {"table": pairs} as raw} \
                if len(value) == 3 and len(raw) == 1:
            names: list[RecordingJson] = []
            for name in sections:
                if not isinstance(name, str):
                    raise phase.Refused("invalid config section name recording")
                names.append(toml_literal(name))
            return {"ok": {"exists": exists, "raw": {"table": scan_table_pairs(pairs)}, "sections": names}}
        case _:
            raise phase.Refused("invalid raw config recording")


def scan_case(row: RecordingJson, values: list[RecordingJson]) -> RecordingJson:
    match row:
        case {"fn": "observe", "args": args, "post": True, **outcome}:
            projected_args, request = scan_arguments(args, values)
            metadata: dict[str, RecordingJson] = {}
            if "from" in outcome:
                origin = outcome.pop("from")
                match origin:
                    case {"file": str(), "line": int() as line, "source": str(), "test": str()} \
                            if len(origin) == 4 and type(line) is int and line > 0:
                        metadata["from"] = origin
                    case _:
                        raise phase.Refused("invalid config case provenance")
            return {"fn": "observe", "args": projected_args, "post": True, **metadata, **scan_outcome(outcome, request)}
        case _:
            raise phase.Refused("invalid config case recording")


def scan_mismatch(row: RecordingJson | UnitMismatch, values: list[RecordingJson]) -> RecordingJson:
    match row:
        case {"fn": "observe", "args": args, "actual": dict() as actual, "expected": dict() as expected} if len(row) == 4:
            projected_args, request = scan_arguments(args, values)
            typed_error = "error" in actual and "error" in expected
            return {"fn": "observe", "args": projected_args, "actual": scan_outcome(actual, request, typed_error=typed_error),
                    "expected": scan_outcome(expected, request, typed_error=typed_error)}
        case _:
            raise phase.Refused("invalid config mismatch recording")


def scan_unit_recordings(
    cases_data: bytes, diff_data: bytes,
) -> tuple[UnitRecording, list[tuple[str, bytes]]]:
    try:
        raw_cases, raw_diff = cases_data.decode(), diff_data.decode()
        require(raw_cases.endswith("\n"), "incomplete config case recording")
        rows = [phase.document(line) for line in raw_cases[:-1].split("\n")]
        stats: UnitDiff = phase.document(raw_diff)
        counters = {"passed", "failed", "total", "legacy_cases", "empty_writes"}
        require(isinstance(stats, dict) and stats.keys() == counters | {"missing", "mismatches"}
                and all(type(count) is int and count >= 0 for key, count in stats.items() if key in counters)
                and isinstance(stats["missing"], list) and isinstance(stats["mismatches"], list),
                "invalid config diff recording")
        require(stats["total"] == stats["passed"] + stats["failed"] == len(rows)
                and len(stats["mismatches"]) == stats["failed"] and not stats["missing"],
                "incomplete config driver results")
        values: list[RecordingJson] = []
        cases_scan = [scan_case(row, values) for row in rows]
        diff_scan = {**stats, "mismatches": [scan_mismatch(row, values) for row in stats["mismatches"]]}
        files = [("raw-cases", b"driver output\n" + cases_data), ("raw-diff", b"driver output\n" + diff_data),
                 ("cases.json", phase.canonical(cases_scan)), ("diff.json", phase.canonical(diff_scan)),
                 ("toml-values.json", phase.canonical(values))]
    except UnicodeError:
        raise phase.Refused("unreadable config driver recording") from None
    except (ValueError, RecursionError):
        raise phase.Refused("malformed config driver recording") from None
    return {"cases": rows, "diff": stats, "cases_sha256": sha(cases_data), "diff_sha256": sha(diff_data),
            "raw_cases": raw_cases, "raw_diff": raw_diff}, files


def check_requests(lab, env, root):
    program = r"""
import sys
sys.path.insert(0, 'rust/config-rs/python')
import config_unit
import config_rs
requests = [None, 0, [], {"tools": 1}, {"section": "s"}, {"unsupported": True},
            {"section": "s", "defaults": "z=1", "tuple": "z"},
            {"section": "s", "defaults": "", "tuple": "absent"},
            {"section": "s", "defaults": "broken"}, {"tools": True},
            {"section": "impact", "defaults": "", "impact": True}]
for observe in (config_unit.observe, config_rs.observe):
    for spec in requests:
        try:
            observe("x = 1", spec)
        except ValueError as error:
            assert str(error) == "invalid config request"
        else:
            raise AssertionError("invalid request accepted")
print(len(requests))
"""
    result = phase.execute(lab, env, root, ["python3", "-S", "-c", program])
    require(result.returncode == 0 and result.stdout == b"11\n" and not result.stderr,
            "invalid request control failed")
    return int(result.stdout)


def check_integers(lab, env, root):
    program = r"""
import json, sys
sys.path.insert(0, "rust/config-rs/python")
import config_unit
import config_rs
assert sys.get_int_max_str_digits() == 4300
huge = "f" * 3600
request = {"section": "s", "defaults": "n=0.0"}
inputs = [
    ("n=[0x" + huge + ", {integer_hex='" + huge + "'}]", {}),
    ("[s]\nn=-9223372036854775809", {"section": "s", "defaults": "n=1"}),
    ("[s]\nn=9223372036854776833", request),
    ("[s]\nn=" + "9" * 4300, request),
    ("n=" + "9" * 4301, {}),
]
def observe(fn, text, spec):
    try:
        return {"ok": fn(text, spec)}
    except (ValueError, OverflowError) as error:
        return {"error": type(error).__name__ + ": " + str(error)}
results = [observe(config_unit.observe, *args) for args in inputs]
assert results == [observe(config_rs.observe, *args) for args in inputs]
print(json.dumps(results, sort_keys=True))
"""
    result = phase.execute(lab, env, root, ["python3", "-S", "-c", program])
    require(result.returncode == 0 and not result.stderr, "integer extension comparison failed")
    answers = phase.document(result.stdout)
    digits = "f" * 3600
    require(answers == [
        {"ok": {"exists": True, "sections": [], "raw": {"table": [
            ["n", {"array": [{"integer_hex": digits}, {"table": [["integer_hex", digits]]}]}],
        ]}}},
        {"ok": {"table": [["n", {"integer_hex": "-8000000000000001"}]]}},
        {"ok": {"table": [["n", {"float": "43e0000000000001"}]]}},
        {"error": "OverflowError: integer conversion"},
        {"error": "ValueError: integer conversion"},
    ], "unexpected integer extension results")
    return answers


def comparison_controls(lab, env, root, recorded):
    rows = [phase.document(line) for line in recorded.splitlines()]
    invalid = next(r for r in rows if r.get("error") == "ValueError: [OAH_CONFIG_INVALID]")
    unknown = next(r for r in rows if r.get("error") == "LookupError: [OAH_CONFIG_UNKNOWN_KEY]")
    success = next(r for r in rows if ["ttl_hours", {"float": "4000000000000000"}] in r.get("ok", {}).get("table", []))
    wrong_code = {**invalid, "error": "ValueError: [OAH_CONFIG_UNKNOWN_KEY]"}
    wrong_kind = {**unknown, "error": "ValueError: [OAH_CONFIG_UNKNOWN_KEY]"}
    wrong_value = phase.document(compact(success))
    dict(wrong_value["ok"]["table"])["ttl_hours"]["float"] = "4000000000000001"
    fixtures = [invalid, unknown, success, wrong_code, wrong_kind, wrong_value]
    control = root / "controls"
    control.mkdir()
    cases_path = control / "cases.jsonl"
    cases_data = b"".join((compact(r) + "\n").encode() for r in fixtures)
    cases_path.write_bytes(cases_data)
    result = control / "result.json"
    sources = control / "modules.json"
    sources.write_bytes(b"[]")
    crate = root / "rust/config-rs"
    driver = crate / ".rust-anything/driver.py"
    driver_bytes = phase.read_recording(root, driver)
    command = ["python3", "-S", str(driver), "diff", str(cases_path), str(result),
               str(crate / "python"), "config_rs", "keep", str(sources), "messages"]
    run = phase.execute(lab, env, root, command)
    require(run.returncode == 0 and not run.stderr, "negative driver control failed")
    try:
        recording, files = scan_unit_recordings(cases_data, phase.read_recording(root, result))
    except OSError:
        raise phase.Refused("unreadable config driver recording") from None
    stats = recording["diff"]
    require(stats["total"] == 6 and stats["passed"] == stats["failed"] == 3 and not stats["missing"],
            "typed comparison failed to discriminate")
    for mismatch, original, changed in zip(stats["mismatches"], fixtures[:3], fixtures[3:], strict=True):
        field = "error" if "error" in original else "ok"
        require(mismatch["expected"][field] == changed[field] and mismatch["actual"][field] == original[field]
                and mismatch["args"] == original["args"], "unexpected driver mismatch")
    return {"driver_sha256": sha(driver_bytes), "rows": fixtures, "diff": stats}, files


def offline_gate(work, root, exe, env, gate_env, scanner, checked):
    require(compiler_inputs(root, work) == checked, "compiler or recording inputs changed before the gate")
    # The tool deduplicates fresh calls after substituting the finite request domain.
    result = phase.capture([exe, "gate", "rust/config-rs", "--json", "--held-out-cases", "80"],
                           cwd=root, env=gate_env, timeout=600)
    gate = phase.document(result.stdout)
    require(gate["schema"] == "rust-anything/gate@1" and result.returncode == (0 if gate["passed"] else 1),
            "unit gate did not return a verdict")
    require(gate["passed"] == (not gate["failed"]), "inconsistent gate verdict")
    diff = phase.execute(work / "lab", env, root, [str(exe), "diff", "rust/config-rs", "--json", "--redact"])
    require(compiler_inputs(root, work) == checked, "compiler or recording inputs changed during the gate")
    details = {ck["name"]: ck["detail"].replace(str(work), "<scratch>") for ck in gate["checks"]}
    require(details.get("fmt") == "formatted" and not any("not found on PATH" in v for v in details.values()),
            "offline gate requires Cargo, rustfmt and clippy")
    samples, calls, driver_files = held_out(work, checked)
    refused = check_requests(work / "lab", env, root)
    integers = check_integers(work / "lab", env, root)
    controls, control_files = comparison_controls(work / "lab", env, root, checked["config-rs/cases.jsonl"])
    counts = re.search(r"(\d+) fresh and (?:\d+ of )?(\d+) perturbed.*?seed (\d+)", details["held-out"])
    if counts is None:
        raise phase.Refused("held-out checks did not exercise both families")
    fresh, perturbed, seed = map(int, counts.groups())
    require(fresh + perturbed == len(samples["cases"]) and fresh > 0 and perturbed > 0, "held-out counts differ")
    recorded = {compact(phase.document(line)["args"]) for line in checked["config-rs/cases.jsonl"].splitlines()}
    draws = {compact(row["args"]) for row in samples["cases"]}
    require(len(draws) == fresh + perturbed and draws.isdisjoint(recorded), "non-novel held-out draw")
    for row in samples["cases"]:
        recorded_answer(row)
    directory = work / "gate-scan"
    directory.mkdir()
    streams = [("controls.json", phase.canonical({"driver_sha256": controls["driver_sha256"]})),
               ("integers.json", phase.canonical(integers)),
               ("gate.json", result.stdout), ("gate.stderr", result.stderr),
               ("diff.json", diff.stdout), ("diff.stderr", diff.stderr)]
    streams.extend((f"controls-{name}", raw) for name, raw in control_files)
    try:
        scan = phase.scan(directory, streams + driver_files, scanner)
    except RecursionError:
        raise phase.Refused("malformed config driver recording") from None
    stats = phase.document(diff.stdout)
    require(diff.returncode == 0 and stats["total"] == stats["passed"] == len(checked["config-rs/cases.jsonl"].splitlines())
            and not stats["missing"] and not stats["mismatches"] and not stats["failed"]
            and stats["comparison"]["messages"] and not stats["comparison"]["ignore_key_order"]
            and stats["comparison"]["float_tolerance"] is None and not stats["comparison"]["known_diffs"]
            and not stats["comparison"]["unchecked_messages"] and not stats["comparison"]["dropped"],
            "extension diff incomplete")
    failures = list(gate["failed"])
    if fresh + perturbed < 150:
        failures.append("insufficient held-out inputs")
    measured = {name: checked[name].decode() for name in (
        "slice/Cargo.toml", "slice/src/lib.rs", "slice/src/config/mod.rs", "slice/src/error.rs",
        "config-rs/src/port.rs", "config-rs/Cargo.toml", "config-rs/Cargo.lock", "config-rs/rust-anything.json",
        "config-rs/cases.jsonl", "read-observer/Cargo.toml", "read-observer/src/lib.rs",
    )}
    return {"exit": result.returncode, "passed": gate["passed"], "failed": gate["failed"],
            "measured": measured, "raw_gate": result.stdout.decode().replace(str(work), "<scratch>"),
            "passed_checks": [ck["name"] for ck in gate["checks"] if ck["passed"]],
            "details": details, "diff_exit": diff.returncode, "diff": stats, "scan": scan, "invalid_requests": refused,
            "held_out": {**samples, "fresh": fresh, "perturbed": perturbed, "seed": seed},
            "controls": controls, "integer_controls": integers, "sandboxed_drivers": calls, "outside_read": "denied",
            "lock_sha256": sha(checked["config-rs/Cargo.lock"]),
            "checked_sha256": {name: sha(data) for name, data in checked.items()}}, failures


def verify(work, tool, build_env, args):
    product = product_inputs()
    scanner = args.gitleaks
    raw = phase.pinned(FIXTURES / "cases.json", CASES_SHA256)
    inputs = cases(raw)
    lab, env, files, answers = source(work, raw)
    root = lab / "scratch/app"
    env["CARGO_TARGET_DIR"] = str(lab / "scratch/target")
    exe = shutil.copy2(tool, Path(env["PATH"]) / "rust-anything")

    def run(*args, expected=0, override=None):
        result = phase.execute(lab, env | (override or {}), root, [str(exe), *args])
        require(result.returncode == expected, f"unexpected rust-anything {args[0]} status (details redacted)")
        files.extend([("stdout", result.stdout), ("stderr", result.stderr)])
        return result

    require(run("--version").stdout.strip() == b"rust-anything 5.3.1", "wrong tool version")
    rules(run)
    closure = native_crates(root, work, product)
    unit, expected = record_unit(run, root, inputs, answers)
    native_env = build_env | {"CARGO_TARGET_DIR": str(work / "native-target")}
    app = replay(run, root, lab, env, native_env, inputs, answers, files)
    unit["native_replay"] = replay_unit(root, lab, env, files, expected)
    gate_env = gate_environment(work, env, build_env)
    lock = resolve_lock(root / "rust/config-rs", gate_env, args.tooling / "Cargo.lock")
    formatted = phase.capture(["cargo", "fmt", "--manifest-path", "rust/config-rs/Cargo.toml"],
                              cwd=root, env=gate_env, timeout=60)
    require(formatted.returncode == 0, "cannot format generated unit")
    checked = compiler_inputs(root, work)
    verify_copies(work, product, closure)
    for name, data in checked.items():
        if name.endswith(".py"):
            files.append((name, b"# Python source\n" + data))
        else:
            files.append((name, data))
    phase.pinned(root / "rust/config-rs/Cargo.lock", lock)
    for folder in ("app/rust/app-cases", "app/rust/config-rs", "checks"):
        for path, _ in phase.recording_files(lab / "scratch", lab / "scratch" / folder):
            relative = path.relative_to(lab / "scratch")
            if folder.endswith("config-rs") and path.suffix not in {".json", ".jsonl"}:
                continue
            files.append((relative.as_posix(), path.read_bytes()))
    generated = contract(answers)
    files.extend([("contract.json", generated), ("inputs.jsonl", phase.read_recording(root, root / "inputs.jsonl"))])
    scan = phase.scan(work, files, scanner)
    require(generated == (FIXTURES / "contract.json").read_bytes(), "pinned config contract mismatch")
    gate, failures = offline_gate(work, root, exe, env, gate_env, scanner, checked)
    unit["gate"] = gate
    verify_copies(work, product, closure)
    proof = {"unit": unit, "app": app, "scan": scan, "contract_sha256": hashlib.sha256(generated).hexdigest()}
    proof["oracle_sha256"] = {str(p.relative_to(lab / "oracle")): sha(p.read_bytes())
                              for p, _ in phase.recording_files(lab, lab / "oracle")}
    proof["product_sha256"] = product
    proof["config_sha256"] = sha(phase.canonical(product))
    proof["closure"] = closure
    proof["upstream_executable_sha256"] = sha(Path(exe).read_bytes())
    proof["profile_sha256"] = sha(phase.PROFILE.encode())
    proof["tooling_lock_sha256"] = TOOL_LOCK
    proof["timeouts"] = {"command": phase.COMMAND_TIMEOUT, "case": phase.CASE_TIMEOUT, "build": 120}
    proof["tools"] = {}
    for command in (["rustc", "-V"], ["cargo", "-V"], ["cargo", "clippy", "-V"], ["rustfmt", "-V"]):
        version = phase.capture(command, cwd=work, env=build_env, timeout=15)
        require(version.returncode == 0, "unable to confirm build tool versions")
        proof["tools"][" ".join(command)] = version.stdout.decode().strip()
    return proof, failures


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("inputs", "cargo-bin", "rust-tools-bin", "registry", "gitleaks", "tooling", "proof"):
        parser.add_argument("--" + arg, type=Path, required=True)
    args = parser.parse_args()
    require(sys.platform == "darwin" and sys.version_info[:2] == (3, 11) and sys.flags.isolated
            and sys.flags.no_site, "use system-installed Python 3.11 -I -S on macOS")
    require(all(p.is_absolute() for p in (args.cargo_bin, args.rust_tools_bin, args.gitleaks)),
            "give absolute tool paths")
    require(not args.proof.resolve().is_relative_to(phase.ROOT) and not os.path.lexists(args.proof),
            "choose a new proof file outside the worktree")
    with tempfile.TemporaryDirectory(prefix="oah-config-", dir="/private/tmp") as temp:
        work = Path(temp)
        phase.require_clean_ancestors(work)
        build_env = {"HOME": str(work), "TMPDIR": str(work), "PATH": f"{args.cargo_bin}:{args.rust_tools_bin}:/usr/bin:/bin",
                     "CARGO_HOME": str(work / "cargo"), "CARGO_NET_OFFLINE": "true",
                     "CARGO_PROFILE_DEV_DEBUG": "0", "CARGO_PROFILE_DEV_STRIP": "none"}
        source_dir = phase.unpack(args.inputs, work)
        seed_registry(args.registry, work, source_dir, args.tooling)
        phase.build(source_dir, build_env | {"CARGO_NET_OFFLINE": "false", "CARGO_NET_RETRY": "2",
                                            "CARGO_HTTP_TIMEOUT": "30"})
        proof, failed = verify(work, source_dir / "target/debug/rust-anything", build_env, args)
    report = {**proof, "rust_anything": phase.UPSTREAM, "beautifulrust": phase.BEAUTIFUL,
              "source_manifest_sha256": phase.SOURCE_MANIFEST, "base": phase.BASE, "cases_sha256": CASES_SHA256,
              "python": platform.python_version(), "os": platform.mac_ver()[0], "machine": platform.machine()}
    encoded = phase.canonical(report)
    phase.private_check(encoded.decode())
    require(all(str(path).encode() not in encoded for path in (work, phase.ROOT, args.tooling, args.cargo_bin)),
            "local path in proof")
    with args.proof.open("xb") as target:
        target.write(encoded)
    print("CONFIG_REPLAY_MATCH", json.dumps(proof["app"]), json.dumps(proof["scan"]))
    if failed:
        sys.exit("UNIT_GATE_FAILED " + json.dumps(failed))


if __name__ == "__main__":
    try:
        main()
    except phase.Refused as error:
        sys.exit(str(error))
    except KeyboardInterrupt:
        sys.exit(130)
    except Exception:
        sys.exit("Config input, tool or recording error (details redacted)")
