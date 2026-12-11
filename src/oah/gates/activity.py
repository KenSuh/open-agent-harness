from __future__ import annotations

import contextlib
import hashlib
import os
import pathlib
from collections.abc import Callable, Iterator, Mapping

from oah.atomic import StateCorrupt, StorageError, write_json_atomic
from oah.journal import PendingTransaction
from oah.lease import LeaseError, Store
from oah.lockfile import LockTimeout, StateLock

LEDGER_LIMIT = 256 * 1024
ID_LIMIT = 120


def record_path(state: pathlib.Path, root: pathlib.Path, ledger: str) -> pathlib.Path:
    tag = hashlib.sha256(os.fsencode(os.path.normcase(str(root))) + b"\0" + os.fsencode(ledger)).hexdigest()
    return state / "gate-activity" / f"{tag}.json"


def digest(raw: bytes) -> str:
    return hashlib.sha256(raw).hexdigest()


def _digest_file(path: pathlib.Path) -> str | None:
    with path.open("rb") as stream:
        data = stream.read(LEDGER_LIMIT + 1)
    return digest(data) if len(data) <= LEDGER_LIMIT else None


@contextlib.contextmanager
def record_run(root: pathlib.Path, ledger: pathlib.Path, state: pathlib.Path, task: str, *, approved: bool
               ) -> Iterator[Callable[[Mapping[str, str]], None]]:
    path = None
    session = None
    lock = contextlib.ExitStack()
    try:
        relative = ledger.resolve(strict=True).relative_to(root).as_posix()
        owners = [lease.id for lease, expired in Store(state).snapshot()
                  if not expired and lease.task == task and pathlib.Path(lease.worktree) == root
                  and relative in (lease.gates or (f".oah/tasks/{task}/GATES.md",))]
        session = owners[0] if len(owners) == 1 else None
        ledger_digest = _digest_file(ledger)
        if ledger_digest is not None:
            candidate = record_path(state, root, relative)
            lock.enter_context(StateLock(candidate.with_suffix(".lock"), timeout=0))
            path = candidate
            write_json_atomic(candidate, {"ledger": ledger_digest, "session": session, "running": approved,
                                          "actions": {}})
    except (OSError, ValueError, LeaseError, LockTimeout, StateCorrupt, StorageError, PendingTransaction):
        path = None

    def finish(actions: Mapping[str, str]) -> None:
        if path is None:
            return
        try:
            ledger_digest = _digest_file(ledger)
            if ledger_digest is not None:
                outcomes = {key: value for key, value in list(actions.items())[:ID_LIMIT]
                            if len(key) <= 96 and value in {"run", "carry", "attest", "failed", "stale", "invalidated"}}
                write_json_atomic(path, {"ledger": ledger_digest, "session": session, "running": False,
                                         "actions": outcomes})
        except OSError:
            pass

    with lock:
        yield finish
