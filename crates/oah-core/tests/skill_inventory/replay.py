import ast
import dataclasses
import json
import pathlib
import subprocess
import sys
import types

assert sys.version_info[:2] == (3, 11), "use Python 3.11 for pinned Unicode behavior"
pin = "a02ace8a61a86562eced2d32a093739584f47150"
source = subprocess.check_output(["git", "show", f"{pin}:src/oah/skillsel.py"])
module = ast.parse(source)
imports = {"__future__", "hashlib", "json", "os", "pathlib", "dataclasses", "typing"}
definitions = {
    "_scalar", "parse_frontmatter", "SkillRoot", "InstalledSkill", "InstalledSet",
    "_read_skill", "installed", "SelectedSkill", "plugin_fingerprints",
}
constants = {"ORIGINS", "MAX_SKILL_BYTES"}
module.body = [node for node in module.body if (
    (isinstance(node, ast.Import) and all(item.name in imports for item in node.names))
    or (isinstance(node, ast.ImportFrom) and node.module in imports)
    or (isinstance(node, (ast.FunctionDef, ast.ClassDef)) and node.name in definitions)
    or (isinstance(node, ast.Assign) and any(
        isinstance(target, ast.Name) and target.id in constants for target in node.targets
    ))
)]
oracle = types.ModuleType("skill_inventory_oracle")
sys.modules[oracle.__name__] = oracle
namespace = vars(oracle)
exec(compile(module, f"{pin}:src/oah/skillsel.py", "exec"), namespace)

request = json.load(sys.stdin.buffer)
roots = [namespace["SkillRoot"](**{
    **root, "path": pathlib.Path(root["path"]),
    "switches": tuple((pathlib.Path(value) if kind == "path" else value, enabled)
                      for kind, value, enabled in root["switches"]),
}) for root in request["roots"]]
found = namespace["installed"](roots)
report = {
    "frontmatter": [list(namespace["parse_frontmatter"](text).items()) for text in request["frontmatter"]],
    "skills": [dataclasses.asdict(skill) for skill in found.skills.values()],
    "shadowed": [(key, [dataclasses.asdict(skill) for skill in values])
                 for key, values in found.shadowed.items()],
    "issues": found.issues,
    "fingerprints": namespace["plugin_fingerprints"]([*found.skills.values(), *found.shadowed["Addon:Utility😀"]]),
}
sys.stdout.buffer.write(json.dumps(report, default=str, ensure_ascii=False, separators=(",", ":"), sort_keys=True).encode("utf-8"))
