from __future__ import annotations

import hashlib
import json
import os
import pathlib
import stat
import sys
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from oah.call import Prepared
    from oah.lease import Lease

_LIMIT = 8 * 1024 * 1024
_MACH_O = {bytes.fromhex(magic) for magic in ("cffaedfe", "cefaedfe", "cafebabe", "cafebabf")}
_ADVISORY = {"rerank", "kind", "stage", "risk", "scope_count", "file_kinds", "mode", "skills",
             "unavailable", "warnings"}


def _open(path: pathlib.Path):
    if path.resolve() != path:
        raise ValueError("linked preparation evidence")
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    handle = os.fdopen(fd, "rb")
    if not stat.S_ISREG(os.fstat(fd).st_mode):
        handle.close()
        raise ValueError("nonregular preparation evidence")
    return handle


def _read(path: pathlib.Path, limit: int = _LIMIT) -> bytes:
    with _open(path) as handle:
        data = handle.read(limit + 1)
    if len(data) > limit:
        raise ValueError("preparation evidence exceeds its limit")
    return data


def authorize(prepared: Prepared, lease: Lease, launch: dict[str, object]) -> dict[str, object] | None:
    from oah import call, intent
    from oah.config import ConfigError, parse_config
    from oah.design import binding as design
    from oah.discovery.store import canonical
    from oah.engines import codex
    from oah.engines.effort import EngineError, ORDINARY
    from oah.paths import GitMissing, run_git

    if (sys.platform != "darwin" or prepared.engine != "codex" or prepared.stage != "review"
            or prepared.e_digest is not None or not prepared.retain_worker_text or prepared.prepared_prompt_sha256 is None
            or not 0 < prepared.timeout_s <= call.WAIT_LIMIT_S or prepared.launch_effort not in ORDINARY
            or prepared.cwd != lease.worktree or lease.design is not None or lease.design_invalid):
        return None
    run = prepared.run
    root, state = pathlib.Path(prepared.cwd), run.path.parents[2]
    review = state / "reviews" / run.task
    bound = lease.binding()
    if bound is None or bound.revision > (1 << 64) - 1 or pathlib.Path(bound.source).is_absolute():
        return None
    if any(os.path.lexists(path) for path in (
        run.path / "design.json", run.path / "capabilities.json", run.path / "native-offer.json",
        review / "index.jsonl", state / "skills/task-selections/index.json",
    )):
        return None
    if run.read().get("override_stage") is not False:
        return None
    try:
        config_path = root / ".oah/config.toml"
        config = _read(config_path)
        settings = call.Settings.from_config(parse_config(config, path=config_path))
        base = settings.engines["codex"]["command"]
        if settings.stages.get("review") != "codex" or len(base) != 1:
            return None
        executable = pathlib.Path(base[0])
        if not executable.is_absolute() or str(executable) != base[0]:
            return None
        expected = codex.build_command(base, workdir=prepared.cwd, read_only=True, model=prepared.model,
                                       effort=prepared.launch_effort, output_last_message=str(run.path / "last-message.md"))
        if tuple(expected) != prepared.argv:
            return None
        with _open(executable) as handle:
            if os.fstat(handle.fileno()).st_size > 512 * 1024 * 1024 or handle.read(4) not in _MACH_O:
                return None
            handle.seek(0)
            program = hashlib.file_digest(handle, "sha256").hexdigest()
        skills = run.path / "skills.json"
        skill_sha = None
        if os.path.lexists(skills):
            raw = _read(skills)
            record = json.loads(raw)
            if not isinstance(record, dict) or set(record) - _ADVISORY or record.get("skills") != []:
                return None
            skill_sha = hashlib.sha256(raw).hexdigest()
        packet = _read(root / bound.source)
        parsed = intent.parse(packet.decode("utf-8-sig"))
        head = run_git(root, "rev-parse", "--verify", "HEAD")
        if head.returncode != 0 or parsed.digest != bound.digest:
            return None
        committed = design.committed_text(root, bound.source, head.stdout.strip())
        if committed is None or design.has_section(committed) or design.has_section(packet.decode("utf-8-sig")):
            return None
        events = _read(state / "events.jsonl").splitlines(keepends=True)
        evidence = {
            "config": config, "packet": packet, "prompt": _read(run.path / "prompt.md", 524_288),
            "launch": (json.dumps(launch, ensure_ascii=False, indent=2, sort_keys=True) + "\n").encode("utf-8"),
            "lease": _read(run.path / "lease.json"),
            "scope": canonical({"scope": lease.scope, "gates": lease.gates}),
            "binding": _read(run.path.parent / call.BINDING_NAME),
            "events": b"".join(line for line in events if json.loads(line).get("task") == run.task),
            "rounds": _read(review / "rounds.jsonl"),
        }
        owned = [row for line in evidence["rounds"].splitlines()
                 if (row := json.loads(line)).get("run_id") == run.id]
        if len(owned) != 1 or (owned[0].get("event"), owned[0].get("stage")) != ("reservation", "review"):
            return None
        if hashlib.sha256(evidence["prompt"]).hexdigest() != prepared.prepared_prompt_sha256:
            return None
        return {"version": 1, "executable": str(executable), "program": program, "head": head.stdout.strip(),
                "skills": skill_sha, **{key: hashlib.sha256(data).hexdigest() for key, data in evidence.items()}}
    except (OSError, ValueError, RuntimeError, ConfigError, EngineError, GitMissing, intent.IntentInvalid):
        return None
