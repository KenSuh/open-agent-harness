from __future__ import annotations

import pathlib
import re
from collections.abc import Mapping
from dataclasses import dataclass

from oah.config import ConfigError, load_config
from oah.wiki.notes import packaged

HEADINGS = {"en": "## Team workflow (managed by OAH)", "ko": "## 팀 작업 흐름 (OAH 관리)"}
_AGENTS = {
    "claude": "Claude Code", "codex": "Codex", "gemini": "Gemini CLI", "copilot": "Copilot CLI",
    "opencode": "OpenCode", "antigravity": "Antigravity",
}
_BUILTINS = {
    "plan": ("Plan & Clarify", "claude", ()),
    "build": ("Write Code", "claude", ()),
    "review": ("Code Review", "codex", ("build",)),
    "fix": ("Fix Issues", "codex", ()),
}
_SECTION_ID = re.compile(r"[a-z][a-z0-9-]{0,31}")
_WHITESPACE = re.compile(r"[\t\n\v\f\r \x85\xa0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000]+")


def _bad(key: str) -> ConfigError:
    return ConfigError("OAH_CONFIG_INVALID", f"check {key} in .oah/config.toml, then retry the rules command")


def _table(config: Mapping[str, object], key: str) -> Mapping[str, object]:
    value = config.get(key, {})
    if not isinstance(value, Mapping):
        raise _bad(key)
    return value


def _strings(value: object, key: str) -> tuple[str, ...]:
    if not isinstance(value, tuple) or not all(isinstance(entry, str) for entry in value):
        raise _bad(key)
    return value


@dataclass(frozen=True)
class _Section:
    label: str
    agent: str | None
    independent: tuple[str, ...]
    skills: tuple[str, ...]


def _sections(config: Mapping[str, object]) -> dict[str, _Section]:
    settings, stages = _table(config, "sections"), _table(config, "stages")
    order = _strings(settings.get("order", tuple(_BUILTINS)), "sections.order")
    if any(not _SECTION_ID.fullmatch(key) for key in order) or len(set(order)) != len(order):
        raise _bad("sections.order")
    legacy = bool(stages.keys() & {"initial", "correction"}) and not stages.keys() & {"plan", "build", "fix"}
    aliases = {"initial": ("plan", "build"), "correction": ("fix",)}
    assigned = {}
    for key, value in stages.items():
        keys = aliases.get(key, (key,)) if legacy else (key,)
        if any(name in order for name in keys) or (legacy and key in aliases):
            if not isinstance(value, str) or value not in _AGENTS:
                raise _bad(f"stages.{key}")
            assigned.update((name, value) for name in keys)
    result = {}
    for key in order:
        label, agent, independence = _BUILTINS.get(key, (key, None, ()))
        section = settings.get(key)
        fields = section if isinstance(section, Mapping) else {}
        label = fields.get("label", label)
        if not isinstance(label, str):
            raise _bad(f"sections.{key}.label")
        other = _strings(fields.get("independent_of", independence), f"sections.{key}.independent_of")
        if any(not _SECTION_ID.fullmatch(name) for name in other):
            raise _bad(f"sections.{key}.independent_of")
        result[key] = _Section(_WHITESPACE.sub(" ", label).strip(" "), assigned.get(key, agent), other,
                               _strings(fields.get("skills", ()), f"sections.{key}.skills"))
    return result


def render_body(root: pathlib.Path, lang: str) -> str:
    sections = _sections(load_config(root).raw)
    ko = lang == "ko"
    header = "| 단계 | 에이전트 |" if ko else "| Section | Agent |"
    lines = [HEADINGS[lang], "", header, "|---|---|"]
    unassigned = "배정 없음" if ko else "Not assigned"
    for section in sections.values():
        label = section.label.replace("|", r"\|")
        agent = _AGENTS[section.agent] if section.agent is not None else unassigned
        lines.append(f"| {label} | {agent} |")

    listed = ("- 자기 에이전트가 맡은 단계만 한다. 다른 단계를 요청받으면 그 단계를 맡은 에이전트를 알려 준다."
              if ko else
              "- Do the section your agent is listed for. If asked to do another section, say which agent is listed for it.")
    lines.extend(("", listed))
    for key, section in sections.items():
        for other in section.independent:
            if other != key and other in sections:
                label, independent = section.label, sections[other].label
                lines.append(f"- {label} 단계는 {independent} 단계와 다른 에이전트가 맡는다." if ko else
                             f"- {label} is done by a different agent than {independent}.")
    plan = sections.get("plan")
    if plan is not None and plan.skills:
        label = plan.label
        lines.append(f"- {label} 단계는 작성된 작업 패킷으로 끝난다. {label} 단계에 등록된 스킬을 쓴다." if ko else
                     f"- {label} ends with a written work packet. Use the skills listed for {label}.")
    skills = []
    for section in sections.values():
        if section.skills:
            names = ", ".join(f"`{_WHITESPACE.sub(' ', skill).strip(' ')}`" for skill in section.skills)
            skills.append(f"- {section.label}: {names}")
    if skills:
        lines.extend(("", "### 스킬" if ko else "### Skills", *skills))
    lines.extend(("", packaged("rules", f"workflow.{lang}.md").rstrip("\n")))
    return "\n".join(lines)
