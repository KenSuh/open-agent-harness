# 리스 범위 검사 — Git 변경 경로와 작업 트리의 지문을 비교한다.
from __future__ import annotations

import hashlib
import json
import os
import pathlib
import stat
import time
from collections.abc import Collection, Sequence
from contextlib import ExitStack

from oah.paths import GIT_TIMEOUT, GitMissing, run_git
from oah.scope import outside

MAX_BASELINE_PATHS = 2048
MAX_BASELINE_PATH_BYTES = 256 * 1024
UNKNOWN_FINGERPRINT = "0" * 64
_HASH_WINDOW_SECONDS = 5.0
_MAX_GITLINK_DEPTH = 4
_DIRECTORY_FLAGS = os.O_RDONLY | getattr(os, "O_DIRECTORY", 0) | getattr(os, "O_NOFOLLOW", 0)
DIFF_PATHS = ("diff", "--no-ext-diff", "--no-textconv", "--no-renames", "--ignore-submodules=none", "--name-only", "-z")


def paths_output(root: pathlib.Path, *command: str, deadline: float | None = None) -> str:
    timeout = GIT_TIMEOUT if deadline is None else min(GIT_TIMEOUT, deadline - time.monotonic())
    if timeout <= 0:
        raise GitMissing(f"{GitMissing.code}: git inspection timed out in {root}")
    result = run_git(root, *command, timeout=timeout)
    if result.returncode != 0:
        raise GitMissing(f"{GitMissing.code}: git failed while listing changes in {root}: {result.stderr.strip()}")
    return result.stdout


def dirty_paths(root: pathlib.Path, *, deadline: float | None = None) -> list[str]:
    commands = ((*DIFF_PATHS, "--cached", "--"), (*DIFF_PATHS, "--"),
                ("ls-files", "--others", "--exclude-standard", "-z"))
    reported = (paths_output(root, *args, deadline=deadline) for args in commands)
    return list(dict.fromkeys(path for output in reported for path in output.split("\0") if path))


def baseline_fits(paths: Collection[str]) -> bool:
    return (len(paths) <= MAX_BASELINE_PATHS
            and sum(len(path.encode("utf-8", errors="surrogatepass")) for path in paths) <= MAX_BASELINE_PATH_BYTES)


def snapshot_paths(root: pathlib.Path, baseline: Collection[str] | None = None, *,
                   scope: Sequence[str] = (), deadline: float | None = None,
                   gitlink_depth: int = _MAX_GITLINK_DEPTH) -> tuple[list[str], dict[str, str]]:
    dirty = dirty_paths(root, deadline=deadline)
    stage = paths_output(root, "ls-files", "-v", "--stage", "-z", deadline=deadline).split("\0")
    gitlinks: dict[str, bool] = {}
    for entry in stage:
        flag, _, record = entry.partition(" ")
        if record.startswith("160000 "):
            meta, _, name = record.partition("\t")
            gitlinks[name] = flag == "H" and meta.endswith(" 0")
    candidates = list(dict.fromkeys([*dirty, *gitlinks]))

    requested = candidates if baseline is None else baseline
    if not baseline_fits(requested):
        return candidates, {}
    selected = {path for path in requested if "\ufffd" not in path
                and not any(0xd800 <= ord(char) <= 0xdfff for char in path)}
    if not selected:
        return candidates, {}
    index: dict[str, list[str]] = {}
    for entry in stage:
        tagged_meta, _, name = entry.partition("\t")
        if name in selected:
            index.setdefault(name, []).append(tagged_meta.partition(" ")[2])
    # Start holds the lease lock. Keep hashing bounded by time and use a fixed buffer for regular files.
    if deadline is None:
        deadline = time.monotonic() + _HASH_WINDOW_SECONDS
    result: dict[str, str] = {}
    beyond = set(outside(scope, selected))
    for partition in (beyond, selected - beyond):
        ordered = sorted(partition, key=lambda name: (_file_size_hint(root, name, deadline), name))
        for name in ordered:
            if time.monotonic() >= deadline:
                return candidates, result
            digest = hashlib.sha256(("\0".join(index.get(name, ())) + "\0").encode("ascii"))
            try:
                depth = gitlink_depth if gitlinks.get(name) else 0
                identity = _worktree_state(root, name, deadline, gitlink_depth=depth)
            except (OSError, GitMissing):
                continue
            if identity is not None:
                digest.update(identity)
                result[name] = digest.hexdigest()
    return candidates, result


def _reparse(info: os.stat_result) -> bool:
    return bool(getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT)


def _identity(info: os.stat_result) -> tuple[int, ...]:
    return info.st_dev, info.st_ino, info.st_mode, info.st_size, info.st_mtime_ns, info.st_ctime_ns


def _worktree_target(root: pathlib.Path, name: str, stack: ExitStack) -> tuple[str | pathlib.Path, int | None] | None:
    parts = name.split("/")
    if any(part in ("", ".", "..") or "\0" in part for part in parts) or (os.name == "nt" and any(
            pathlib.PureWindowsPath(part).name != part or ":" in part for part in parts)):
        return None
    *parents, leaf = parts
    if os.open in os.supports_dir_fd:
        directory = os.open(root, _DIRECTORY_FLAGS)
        stack.callback(os.close, directory)
        for part in parents:
            directory = os.open(part, _DIRECTORY_FLAGS, dir_fd=directory)
            stack.callback(os.close, directory)
        return leaf, directory
    parent = root
    for part in parents:
        parent = parent / part
        info = parent.lstat()
        if _reparse(info) or not stat.S_ISDIR(info.st_mode):
            return None
    return parent / leaf, None


def _file_size_hint(root: pathlib.Path, name: str, deadline: float) -> int | float:
    if time.monotonic() >= deadline:
        return 0
    try:
        with ExitStack() as stack:
            location = _worktree_target(root, name, stack)
            if location is None:
                return 0
            target, directory = location
            info = os.stat(target, dir_fd=directory, follow_symlinks=False)
    except OSError:
        return 0
    if stat.S_ISDIR(info.st_mode):
        return float("inf")
    return info.st_size if stat.S_ISREG(info.st_mode) else 0


def _worktree_state(root: pathlib.Path, name: str, deadline: float, *, gitlink_depth: int) -> bytes | None:
    with ExitStack() as stack:
        try:
            location = _worktree_target(root, name, stack)
            if location is None:
                return None
            target, directory = location
            before = os.stat(target, dir_fd=directory, follow_symlinks=False)
        except FileNotFoundError:
            return b"missing"
        if stat.S_ISLNK(before.st_mode):
            link = os.fsencode(os.readlink(target, dir_fd=directory))
            after = (root / name).lstat()
            return b"link\0" + link if _identity(before) == _identity(after) else None
        if _reparse(before):
            return None
        if gitlink_depth and stat.S_ISDIR(before.st_mode):
            checkout = root / name
            handle = None
            if directory is not None:
                handle = os.open(target, _DIRECTORY_FLAGS, dir_fd=directory)
                stack.callback(os.close, handle)
                if _identity(os.fstat(handle)) != _identity(before):
                    return None
            state = _gitlink_state(checkout, handle, deadline, gitlink_depth)
            return state if _identity(checkout.lstat()) == _identity(before) else None
        if not stat.S_ISREG(before.st_mode):
            return None
        flags = os.O_RDONLY | getattr(os, "O_BINARY", 0) | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
        fd = os.open(target, flags, dir_fd=directory)
        stack.callback(os.close, fd)
        if _identity(os.fstat(fd)) != _identity(before):
            return None
        content = hashlib.sha256()
        remaining = before.st_size
        while remaining and time.monotonic() < deadline:
            chunk = os.read(fd, min(remaining, 1024 * 1024))
            if not chunk:
                break
            content.update(chunk)
            remaining -= len(chunk)
        after = (root / name).lstat()
        if remaining or _identity(os.fstat(fd)) != _identity(before) or _identity(after) != _identity(before):
            return None
        mode = str(before.st_mode & 0o111).encode("ascii")
        return b"file\0" + mode + b"\0" + content.digest()


def _gitlink_state(checkout: pathlib.Path, handle: int | None, deadline: float, depth: int) -> bytes | None:
    target = checkout / ".git" if handle is None else ".git"
    try:
        marker = os.stat(target, dir_fd=handle, follow_symlinks=False)
    except FileNotFoundError:
        # Git can report an uninitialized directory with local files as clean.
        with os.scandir(checkout if handle is None else handle) as contents:
            return b"gitlink-empty" if next(contents, None) is None else None
    if _reparse(marker) or not (stat.S_ISREG(marker.st_mode) or stat.S_ISDIR(marker.st_mode)):
        return None
    revision_command = ("rev-parse", "--show-toplevel", "--verify", "HEAD")
    revision = paths_output(checkout, *revision_command, deadline=deadline)
    root, _, head = revision.rstrip("\n").rpartition("\n")
    if not root or not os.path.samefile(root, checkout):
        return None
    candidates, paths = snapshot_paths(checkout, deadline=deadline, gitlink_depth=depth - 1)
    if len(paths) != len(candidates) or revision != paths_output(checkout, *revision_command, deadline=deadline):
        return None
    if _identity(marker) != _identity(os.stat(target, dir_fd=handle, follow_symlinks=False)):
        return None
    snapshot = json.dumps(paths, sort_keys=True, separators=(",", ":")).encode("ascii")
    return b"gitlink\0" + head.encode("ascii") + b"\0" + snapshot
