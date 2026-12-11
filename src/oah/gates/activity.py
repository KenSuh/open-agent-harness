from __future__ import annotations

import contextlib
import hashlib
import os
import pathlib
import stat
from collections.abc import Callable, Iterator, Mapping

from oah.atomic import StateCorrupt, write_json_atomic
from oah.journal import PendingTransaction
from oah.lease import LeaseError, Store
from oah.lease_changes import _reparse
from oah.lockfile import LockTimeout, StateLock

LEDGER_LIMIT = 256 * 1024
ID_LIMIT = 120


def record_path(state: pathlib.Path, root: pathlib.Path, ledger: str) -> pathlib.Path:
    canonical = os.path.normcase(os.path.realpath(root))
    tag = hashlib.sha256(os.fsencode(canonical) + b"\0" + os.fsencode(ledger)).hexdigest()
    return state / "gate-activity" / f"{tag}.json"


def digest(raw: bytes) -> str:
    return hashlib.sha256(raw).hexdigest()


def _digest_file(path: pathlib.Path) -> str | None:
    with path.open("rb") as stream:
        data = stream.read(LEDGER_LIMIT + 1)
    return digest(data) if len(data) <= LEDGER_LIMIT else None


def _plain_entry(path: pathlib.Path, *, directory: bool = False) -> bool:
    try:
        entry = path.lstat()
    except FileNotFoundError:
        return True
    return not _reparse(entry) and (stat.S_ISDIR if directory else stat.S_ISREG)(entry.st_mode)


@contextlib.contextmanager
def record_run(root: pathlib.Path, ledger: pathlib.Path, state: pathlib.Path, task: str, *, approved: bool
               ) -> Iterator[Callable[[Mapping[str, str]], None]]:
    if not approved:
        yield lambda _: None
        return
    path = None
    session = None
    lock = contextlib.ExitStack()
    try:
        root = root.resolve(strict=True)
        relative = ledger.resolve(strict=True).relative_to(root).as_posix()
        candidate = record_path(state, root, relative)
        lock_path = candidate.with_suffix(".lock")
        running = candidate.with_suffix(".running.json")
        if not all(_plain_entry(folder, directory=True) for folder in (state, candidate.parent)):
            raise ValueError("unsafe gate activity folder")
        if not all(_plain_entry(entry) for entry in (candidate, lock_path, running, state / "leases.json",
                                                     state / "transaction.json")):
            raise ValueError("unsafe gate activity file")
        owners = [lease.id for lease, expired in Store(state).snapshot()
                  if not expired and lease.task == task and pathlib.Path(os.path.realpath(lease.worktree)) == root
                  and relative in (lease.gates or (f".oah/tasks/{task}/GATES.md",))]
        session = owners[0] if len(owners) == 1 else None
        ledger_digest = _digest_file(ledger)
        if ledger_digest is not None:
            lock.enter_context(StateLock(lock_path, timeout=0.5))
            write_json_atomic(running, {"ledger": ledger_digest, "session": session}, mode=0o600)
            path = candidate
    except (OSError, ValueError, LeaseError, LockTimeout, StateCorrupt, PendingTransaction):
        path = None

    def finish(actions: Mapping[str, str]) -> None:
        if path is None or not actions:
            return
        try:
            ledger_digest = _digest_file(ledger)
            if ledger_digest is not None:
                outcomes = {key: value for key, value in list(actions.items())[:ID_LIMIT]
                            if len(key) <= 96 and value in {"run", "carry", "attest", "failed", "stale", "invalidated"}}
                if outcomes:
                    write_json_atomic(path, {"ledger": ledger_digest, "session": session, "actions": outcomes},
                                      mode=0o600)
        except OSError:
            pass

    with lock:
        yield finish
