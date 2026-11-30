from __future__ import annotations

import json
import os
import unittest
from pathlib import Path

from oah.impact.call_sites import compiler
from oah.impact.errors import ImpactError
from tests.helpers import git_commit, make_git_repo, make_tmp_dir
from tests.test_impact_map import run_impact


class TypeScriptCallSitesTest(unittest.TestCase):
    def repository(self) -> Path:
        repo = make_git_repo(self)
        try:
            compiler(repo, None)
        except ImpactError as exc:
            self.skipTest(str(exc))
        return repo

    def test_routes_through_aliases_exports_and_dynamic_imports_at_one_git_ref(self):
        repo = self.repository()
        definition = "packages/formatter/src/format.ts"
        first = git_commit(repo, {
            "tsconfig.json": json.dumps({"extends": "./settings/base.json", "include": ["src", "packages"]}),
            "settings/base.json": json.dumps({
                "compilerOptions": {
                    "target": "ES2022", "module": "ESNext", "moduleResolution": "Bundler",
                    "strict": True, "paths": {"@surface": ["../src/barrel.ts"]},
                },
            }),
            "packages/formatter/package.json": json.dumps({
                "name": "@demo/formatter",
                "exports": {"./clean": {"types": "./src/format.ts", "default": "./src/format.ts"}},
            }),
            definition: "export function format(n: number): string { return String(n); }\n",
            "src/barrel.ts": 'export { format as render } from "@demo/formatter/clean";\n',
            "src/bridge.mjs": 'export { render as prettier } from "./barrel";\n',
            "src/caller.ts": (
                'import { render as format } from "@surface";\n'
                'import * as names from "./barrel";\n'
                'import { prettier } from "./bridge.mjs";\n'
                'format(1);\n'
                '/* 🧭 */ names.render(2);\n'
                'prettier(3);\n'
                'void import("./barrel").then(m => m.render(4));\n'
                'async function later() {\n'
                '  const { render: renamed } = await import("./barrel");\n'
                '  renamed(5);\n'
                '  let { render } = await import("./barrel");\n'
                '  render = String;\n'
                '  render(6);\n'
                '}\n'
                'const callback = format;\n'
                'callback(7);\n'
            ),
            "src/other.ts": "export function format(n: number) { return n; }\nformat(1);\n",
            "src/other.js": 'import { render } from "./barrel"; render(10);\n',
        })
        git_commit(repo, {"src/caller.ts": 'import { render } from "./barrel"; render(9);\n'})
        (repo / "src" / "caller.ts").write_text("const shadowed = true;\n", encoding="utf-8")
        (repo / "src" / "untracked.ts").write_text('import { render } from "./barrel"; render(11);\n', encoding="utf-8")

        result = run_impact(repo, definition, "--call-sites", "format", "--ref", first, "--top", "2", "--json")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        result_json = json.loads(result.stdout)
        self.assertEqual(result_json["commit"], first)
        self.assertEqual(result_json["total_calls"], 5, result.stdout)
        self.assertEqual(result_json["total_files"], 1)
        self.assertEqual(
            [(row["path"], row["line"], row["column"]) for row in result_json["calls"]],
            [("src/caller.ts", 4, 1), ("src/caller.ts", 5, 10)],
        )
        self.assertTrue(result_json["truncated"])
        self.assertFalse((repo / ".git" / "oah" / "impact").exists())

        current = run_impact(repo, definition, "--call-sites", "format", "--json")
        self.assertEqual(current.returncode, 0, current.stdout + current.stderr)
        self.assertEqual(json.loads(current.stdout)["total_calls"], 1)

    def test_ignores_host_files_and_reports_the_confirmed_lower_bound(self):
        repo = self.repository()
        outside = make_tmp_dir(self)
        config = outside / "outside.json"
        config.write_text('{"compilerOptions":{"baseUrl":".","paths":{"hidden":["./hidden.ts"]}}}', encoding="utf-8")
        (outside / "hidden.ts").write_text("export function secret() {}\n", encoding="utf-8")
        git_commit(repo, {
            "tsconfig.json": json.dumps({"extends": str(config), "include": ["src"]}),
            "src/format.ts": "export const format = (name: string) => name.trim();\n",
            "src/caller.ts": 'import { format } from "./format"; format("x");\n',
            "src/incomplete.ts": 'import { hidden } from "./local-only"; hidden();\n',
        })
        (repo / "src" / "local-only.ts").write_text("export function hidden() {}\n", encoding="utf-8")

        result = run_impact(
            repo, "src/format.ts", "--call-sites", "format", "--json",
            env_extra={"NODE_OPTIONS": "--not-a-real-node-option"},
        )
        self.assertEqual(result.returncode, 1, result.stderr)
        data = json.loads(result.stdout)
        self.assertEqual(data["state"], "incomplete")
        self.assertEqual(data["total_calls"], 1)
        self.assertTrue(data["calls_are_lower_bound"])
        self.assertIn("src/incomplete.ts", {row.get("path") for row in data["diagnostics"]})
        self.assertIn("config", {row["reason"] for row in data["diagnostics"]})
        self.assertNotIn(str(outside), result.stdout)

    def test_follows_project_references_with_custom_config_names_before_build(self):
        repo = self.repository()
        options = {"composite": True, "module": "ESNext", "moduleResolution": "Bundler"}
        definition = "library/render.ts"
        child = "tsconfig.build.json"
        git_commit(repo, {
            "tsconfig.json": json.dumps({
                "files": [], "references": [{"path": f"./{name}/{child}"} for name in ("app", "library")],
            }),
            "app/tsconfig.build.json": json.dumps({
                "compilerOptions": options, "include": ["*.ts"],
                "references": [{"path": "../library/tsconfig.build.json"}],
            }),
            "library/tsconfig.build.json": json.dumps({"compilerOptions": options, "include": ["*.ts"]}),
            definition: "export function render() {}\n",
            "app/main.ts": 'import { render as run } from "../library/render";\nrun();\n',
        })

        result = run_impact(repo, definition, "--call-sites", "render", "--json")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(json.loads(result.stdout)["calls"], [
            {"path": "app/main.ts", "line": 2, "column": 1, "evidence": "typescript-symbol"},
        ])
        self.assertFalse((repo / "library" / "render.d.ts").exists())

    def test_ambiguity_runtime_refusal_and_exact_zero_are_distinct(self):
        repo = self.repository()
        path = "src/format.ts"
        git_commit(repo, {
            path: "export function format() {}\nfunction nested() { function format() {} }\n",
            "local/typescript.js": "module.exports = {};\n",
        })
        ambiguous = run_impact(repo, path, "--call-sites", "format", "--json")
        self.assertEqual(ambiguous.returncode, 1, ambiguous.stderr)
        self.assertEqual(json.loads(ambiguous.stdout)["state"], "ambiguous")

        explicit_local = os.fspath(repo / Path("local/typescript.js"))
        unavailable = run_impact(repo, path, "--call-sites", "format", "--typescript", explicit_local, "--json")
        self.assertEqual(unavailable.returncode, 69, unavailable.stderr)
        unavailable_json = json.loads(unavailable.stdout)
        self.assertEqual(unavailable_json["state"], "unavailable")
        self.assertNotIn("total_calls", unavailable_json)

        git_commit(repo, {path: "export function format() {}\n"})
        none = run_impact(repo, path, "--call-sites", "format", "--json")
        self.assertEqual(none.returncode, 0, none.stdout + none.stderr)
        self.assertEqual(json.loads(none.stdout)["total_calls"], 0)
