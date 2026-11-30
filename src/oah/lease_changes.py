# 리스 범위 검사 — Git 변경 경로와 작업 트리의 지문을 비교한다.
from __future__ import annotations

import hashlib
import os
import pathlib
import stat
import time
from collections.abc import Iterable
from contextlib import ExitStack

from oah.paths import GitMissing, run_git

MAX_BASELINE_PATHS = 2048
MAX_BASELINE_PATH_BYTES = 256 * 1024
_HASH_WINDOW_SECONDS = 5.0
DIFF_PATHS = ("diff", "--no-ext-diff", "--no-textconv", "--no-renames", "--ignore-submodules=none", "--name-only", "-z")


def paths_output(root: pathlib.Path, *command: str) -> str:
    result = run_git(root, *command)
    if result.returncode != 0:
        raise GitMissing(f"{GitMissing.code}: git failed while listing changes in {root}: {result.stderr.strip()}")
    return result.stdout


def dirty_paths(root: pathlib.Path) -> tuple[list[str], set[str]]:
    staged = paths_output(root, *DIFF_PATHS, "--cached", "--").split("\0")
    unstaged = paths_output(root, *DIFF_PATHS, "--").split("\0")
    untracked = paths_output(root, "ls-files", "--others", "--exclude-standard", "-z").split("\0")
    return list(dict.fromkeys(path for path in (*staged, *unstaged, *untracked) if path)), set(unstaged) - {""}


def fingerprints(root: pathlib.Path, paths: Iterable[str], *, unstaged: set[str]) -> dict[str, str]:
    selected: set[str] = set()
    remaining = MAX_BASELINE_PATH_BYTES
    for path in sorted(set(paths)):
        if "\ufffd" in path or any(0xd800 <= ord(char) <= 0xdfff for char in path):
            continue
        remaining -= len(path.encode("utf-8"))
        if len(selected) == MAX_BASELINE_PATHS or remaining < 0:
            break
        selected.add(path)
    if not selected:
        return {}
    index: dict[str, list[str]] = {}
    clean_gitlinks: set[str] = set()
    for entry in paths_output(root, "ls-files", "-v", "--stage", "-z").split("\0"):
        flag, _, entry = entry.partition(" ")
        meta, _, name = entry.partition("\t")
        if name in selected:
            index.setdefault(name, []).append(meta)
            if flag == "H" and meta.startswith("160000 ") and meta.endswith(" 0") and name not in unstaged:
                clean_gitlinks.add(name)
    # Start holds the lease lock. Keep hashing bounded by time and use a fixed buffer for regular files.
    deadline = time.monotonic() + _HASH_WINDOW_SECONDS
    result: dict[str, str] = {}
    for name in sorted(selected):
        if time.monotonic() >= deadline:
            break
        digest = hashlib.sha256(("\0".join(index.get(name, ())) + "\0").encode("ascii"))
        try:
            identity = _worktree_state(root, name, deadline, clean_gitlink=name in clean_gitlinks)
        except OSError:
            continue
        if identity is not None:
            digest.update(identity)
            result[name] = digest.hexdigest()
    return result


def _reparse(info: os.stat_result) -> bool:
    return bool(getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT)


def _identity(info: os.stat_result) -> tuple[int, ...]:
    return info.st_dev, info.st_ino, info.st_mode, info.st_size, info.st_mtime_ns, info.st_ctime_ns


def _worktree_state(root: pathlib.Path, name: str, deadline: float, *, clean_gitlink: bool) -> bytes | None:
    parts = name.split("/")
    if any(part in ("", ".", "..") or "\0" in part for part in parts) or (os.name == "nt" and any(
            pathlib.PureWindowsPath(part).name != part or ":" in part for part in parts)):
        return None
    *parents, leaf = parts
    with ExitStack() as stack:
        directory = None
        parent = root
        try:
            if os.open in os.supports_dir_fd:
                flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
                directory = os.open(root, flags)
                stack.callback(os.close, directory)
                for part in parents:
                    directory = os.open(part, flags, dir_fd=directory)
                    stack.callback(os.close, directory)
                target: str | pathlib.Path = leaf
            else:
                for part in parents:
                    parent = parent / part
                    parent_info = parent.lstat()
                    if _reparse(parent_info) or not stat.S_ISDIR(parent_info.st_mode):
                        return None
                target = parent / leaf
            before = os.stat(target, dir_fd=directory, follow_symlinks=False)
        except FileNotFoundError:
            return b"missing"
        if stat.S_ISLNK(before.st_mode):
            link = os.fsencode(os.readlink(target, dir_fd=directory))
            after = (root / name).lstat()
            return b"link\0" + link if _identity(before) == _identity(after) else None
        if _reparse(before):
            return None
        if clean_gitlink and stat.S_ISDIR(before.st_mode):
            # Git checked the checkout against the index. An empty, uninitialized checkout also looks clean to Git.
            marker = (root / name / ".git").lstat()
            if (not _reparse(marker) and (stat.S_ISREG(marker.st_mode) or stat.S_ISDIR(marker.st_mode))
                    and _identity((root / name).lstat()) == _identity(before)):
                return b"gitlink"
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
