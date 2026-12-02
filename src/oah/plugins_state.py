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
from typing import Literal

FILE_LIMIT = 1 << 20
SKILL_WALK_LIMIT = 10000
SKILL_DEPTH = 6
PART = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,127}")
SCOPES = {"user": 0, "project": 1, "local": 2}
SkillSwitches = tuple[tuple[str | pathlib.Path, bool], ...]


@dataclass(frozen=True, slots=True)
class Plugin:
    id: str
    enabled: bool
    path: pathlib.Path | None
    skills: tuple[pathlib.Path, ...]

    @property
    def name(self) -> str:
        return self.id.partition("@")[0]


def profile_directory(engine: Literal["claude", "codex"], *, root: pathlib.Path, env: Mapping[str, str],
                      home: pathlib.Path | None = None) -> pathlib.Path:
    option, default = ("CLAUDE_CONFIG_DIR", ".claude") if engine == "claude" else ("CODEX_HOME", ".codex")
    override = env.get(option)
    if override:
        return root / override
    if home is None:
        home = pathlib.Path(env.get("HOME") or "~").expanduser()
    return root / home / default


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
            active = enabled.get(key, False)
            skills = _claude_skills(path) if active and path is not None else ()
            result.append(Plugin(key, active, path, skills))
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


def codex_skill_switches(settings: Mapping[str, object], config: pathlib.Path, home: pathlib.Path) -> SkillSwitches:
    table = settings.get("skills")
    entries = table.get("config") if isinstance(table, Mapping) else None
    if not isinstance(entries, list):
        return ()
    switches: list[tuple[str | pathlib.Path, bool]] = []
    for entry in entries:
        if not isinstance(entry, Mapping):
            continue
        enabled = entry.get("enabled")
        if not isinstance(enabled, bool):
            continue
        name, path = entry.get("name"), entry.get("path")
        if path is None and isinstance(name, str) and name.strip():
            switches.append((name.strip(), enabled))
        elif name is None and isinstance(path, str) and path.strip() and "\0" not in path:
            relative = pathlib.Path(path)
            absolute = home.joinpath(*relative.parts[1:]) if relative.parts[:1] == ("~",) else config / relative
            switches.append((pathlib.Path(os.path.realpath(absolute)), enabled))
    return tuple(switches)


def _manifest(path: pathlib.Path, family: str) -> tuple[object, bool]:
    try:
        manifest = (path / f".{family}-plugin" / "plugin.json").resolve()
        if manifest.is_relative_to(path):
            return read_json(manifest)
    except (OSError, RuntimeError, ValueError):
        pass
    return None, False


def _claude_skills(path: pathlib.Path) -> tuple[pathlib.Path, ...]:
    try:
        canonical = path.resolve(strict=True)
    except (OSError, RuntimeError, ValueError):
        return ()
    manifest, readable = _manifest(canonical, "claude")
    if readable and (manifest is None or isinstance(manifest, Mapping)):
        return _skill_dirs(canonical, manifest.get("skills", "skills") if manifest else "skills")
    return ()


def _skill_dirs(path: pathlib.Path, value: object) -> tuple[pathlib.Path, ...]:
    items = [value] if isinstance(value, str) else value
    if not isinstance(items, list):
        return ()
    dirs: list[pathlib.Path] = []
    for item in items:
        if not isinstance(item, str) or not item or pathlib.Path(item).anchor:
            continue
        try:
            folder = (path / item).resolve(strict=True)
            if folder != path and folder.is_relative_to(path) and folder.is_dir():
                dirs.append(folder)
        except (OSError, RuntimeError, ValueError):
            continue
    return tuple(dict.fromkeys(dirs))


def skill_folders(plugin: Plugin) -> tuple[pathlib.Path, ...]:
    """Find actual skill folders under the plugin's declared paths, within a bounded local scan."""
    if not plugin.enabled or plugin.path is None:
        return ()
    try:
        root = plugin.path.resolve(strict=True)
    except (OSError, RuntimeError, ValueError):
        return ()
    found: set[pathlib.Path] = set()
    visited = 0
    for directory in plugin.skills:
        for current, dirs, files in os.walk(directory):
            folder = pathlib.Path(current)
            visited += 1
            if visited > SKILL_WALK_LIMIT:
                return tuple(sorted(found))
            if "SKILL.md" in files:
                try:
                    skill = (folder / "SKILL.md").resolve(strict=True)
                    if skill.is_relative_to(root) and skill.is_file():
                        found.add(folder)
                except (OSError, RuntimeError, ValueError):
                    pass
                dirs.clear()
            elif len(folder.relative_to(directory).parts) >= SKILL_DEPTH:
                dirs.clear()
            else:
                dirs[:] = sorted(name for name in dirs if not name.startswith("."))
    return tuple(sorted(found))


def _codex_copy(cache: pathlib.Path, plugin: str, market: str) -> tuple[pathlib.Path | None, tuple[pathlib.Path, ...]]:
    """Resolve an unambiguous local version. A prepared cache on its own cannot activate a plugin."""
    try:
        plugin_cache = cache / market / plugin
        if not plugin_cache.resolve().is_relative_to(cache.resolve()):
            return None, ()
        with os.scandir(plugin_cache) as folders:
            versions = (item for item in folders if not item.name.startswith(".") and item.is_dir(follow_symlinks=False))
            version = next(versions, None)
            if version is None or next(versions, None) is not None:
                return None, ()
        path = pathlib.Path(version.path).resolve(strict=True)
        data, readable = _manifest(path, "codex")
        if data is None and readable:
            data, readable = _manifest(path, "claude")
        if not readable or not isinstance(data, Mapping) or data.get("name") != plugin:
            return None, ()
        return path, _skill_dirs(path, data.get("skills", "skills"))
    except (OSError, RuntimeError, ValueError):
        return None, ()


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
