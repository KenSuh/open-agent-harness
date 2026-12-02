"""Read locally configured plugin identities and installed copies without invoking an engine."""

from __future__ import annotations

import json
import os
import pathlib
import re
import stat
import tomllib
from collections.abc import Mapping
from dataclasses import dataclass

FILE_LIMIT = 1 << 20
PART = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,127}")
SCOPES = {"user": 0, "project": 1, "local": 2}


@dataclass(frozen=True, slots=True)
class Plugin:
    id: str
    enabled: bool
    path: pathlib.Path | None
    skills: pathlib.Path | None

    @property
    def name(self) -> str:
        return self.id.partition("@")[0]


def read_json(path: pathlib.Path) -> tuple[object, bool]:
    """Return the document and whether the read was complete. A missing file is ordinary."""
    try:
        if not stat.S_ISREG(path.stat().st_mode):
            return None, False
        with path.open("rb") as stream:
            data = stream.read(FILE_LIMIT + 1)
        if len(data) <= FILE_LIMIT:
            return json.loads(data.decode("utf-8")), True
    except FileNotFoundError:
        return None, True
    except (OSError, ValueError, RecursionError):
        pass
    return None, False


def claude_settings(config: pathlib.Path, root: pathlib.Path) -> tuple[list[Mapping[str, object]], bool]:
    """Read the settings the child merges, from user to project-local."""
    values: list[Mapping[str, object]] = []
    complete = True
    for path in (config / "settings.json", root / ".claude" / "settings.json",
                 root / ".claude" / "settings.local.json"):
        data, readable = read_json(path)
        complete &= readable and (data is None or isinstance(data, Mapping))
        if isinstance(data, Mapping):
            values.append(data)
    return values, complete


def claude(config: pathlib.Path, root: pathlib.Path,
           settings: list[Mapping[str, object]]) -> tuple[list[Plugin], bool]:
    """Match Claude's current settings to the most specific install for this folder."""
    enabled: dict[str, bool] = {}
    for layer in settings:
        table = layer.get("enabledPlugins")
        if isinstance(table, Mapping):
            enabled.update({key: value for key, value in table.items() if isinstance(value, bool)})
    data, complete = read_json(config / "plugins" / "installed_plugins.json")
    plugins = data.get("plugins") if isinstance(data, Mapping) else None
    result: list[Plugin] = []
    if not isinstance(plugins, Mapping):
        return result, complete and data is None
    project = os.path.normcase(os.path.realpath(root))
    for key, entries in plugins.items():
        if not isinstance(entries, list) or not PART.fullmatch(key.partition("@")[0]):
            continue
        matches: dict[int, set[pathlib.Path]] = {}
        for record in entries:
            if not isinstance(record, Mapping):
                continue
            scope, target, path = record.get("scope"), record.get("projectPath"), record.get("installPath")
            if not isinstance(scope, str) or scope not in SCOPES or not isinstance(path, str) or "\0" in path:
                continue
            if scope != "user" and (not isinstance(target, str) or "\0" in target or not os.path.isabs(target)
                                    or os.path.normcase(os.path.realpath(target)) != project):
                continue
            folder = pathlib.Path(path)
            if folder.is_absolute():
                matches.setdefault(SCOPES[scope], set()).add(folder)
        if matches:
            candidates = matches[max(matches)]
            path = next(iter(candidates)) if len(candidates) == 1 else None
            if path is not None:
                try:
                    if not path.is_dir():
                        path = None
                except OSError:
                    path = None
            result.append(Plugin(key, enabled.get(key, False), path, path / "skills" if path else None))
    return result, complete


def codex_config(home: pathlib.Path) -> tuple[dict[str, object], bool]:
    """Read one Codex home, using the same bound for the two local inventory consumers."""
    try:
        path = home / "config.toml"
        if not stat.S_ISREG(path.stat().st_mode):
            return {}, False
        with path.open("rb") as stream:
            data = stream.read(FILE_LIMIT + 1)
        if len(data) <= FILE_LIMIT:
            return tomllib.loads(data.decode("utf-8")), True
    except FileNotFoundError:
        return {}, True
    except (OSError, ValueError, RecursionError):
        pass
    return {}, False


def _codex_copy(cache: pathlib.Path, plugin: str, market: str) -> tuple[pathlib.Path | None, pathlib.Path | None]:
    """Resolve an unambiguous local version. A prepared cache on its own cannot activate a plugin."""
    try:
        plugin_cache = cache / market / plugin
        if not plugin_cache.resolve().is_relative_to(cache.resolve()):
            return None, None
        with os.scandir(plugin_cache) as folders:
            versions = (item for item in folders if not item.name.startswith(".") and item.is_dir(follow_symlinks=False))
            version = next(versions, None)
            if version is None or next(versions, None) is not None:
                return None, None
        path = pathlib.Path(version.path).resolve(strict=True)
        manifest = (path / ".codex-plugin" / "plugin.json").resolve(strict=True)
        if not manifest.is_relative_to(path):
            return None, None
        data, _ = read_json(manifest)
        if not isinstance(data, Mapping) or data.get("name") != plugin:
            return None, None
        if data.get("version", version.name) != version.name:
            return None, None
        skills = data.get("skills", "skills")
        if isinstance(skills, str) and skills and not pathlib.Path(skills).is_absolute():
            folder = (path / skills).resolve()
            if folder != path and folder.is_relative_to(path) and folder.is_dir():
                return path, folder
        return path, None
    except (OSError, RuntimeError, ValueError):
        return None, None


def codex(home: pathlib.Path, settings: Mapping[str, object]) -> list[Plugin]:
    """Combine a plugin's qualified configuration entry and its local version, when available."""
    table = settings.get("plugins")
    if not isinstance(table, Mapping):
        return []
    cache = home / "plugins" / "cache"
    result: list[Plugin] = []
    for key, value in table.items():
        name, _, market = key.partition("@")
        if len(key) > 128 or not (PART.fullmatch(name) and PART.fullmatch(market)) or not isinstance(value, Mapping):
            continue
        enabled = value.get("enabled")
        if not isinstance(enabled, bool):
            continue
        path, skills = _codex_copy(cache, name, market)
        result.append(Plugin(key, enabled, path, skills))
    return result
