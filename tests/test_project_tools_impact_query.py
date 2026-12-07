# 프로젝트 도구 영향 지도 이웃 질의 검사 — 저장된 지도에서 파일·DB 대상 한 쪽을 읽고, 없는·낡은 지도, 잘못된 대상, 유니코드 경로, 많은 행의 쪽 나누기와 묶음을 실제 git 저장소와 합성 지도로 본다.
from __future__ import annotations

import json
import os
import unicodedata
import unittest
from unittest import mock

from oah import project_tools_impact as impact
from oah import project_tools_runner as runner
from oah.impact.defaults import configured
from tests.helpers import git_commit, make_git_repo, make_tmp_dir

FILES = {
    "src/app.py": "from util import helper\nprint('app')\n",
    "src/util.py": "def helper():\n    return 1\n",
    "src/repo.py": "QUERY = 'select * from orders'\n",
    "docs/guide.md": "See src/util.py for the helper.\n",
    "db/001_init.sql": "CREATE TABLE orders (id int);\nCREATE TABLE items (id int, order_id int REFERENCES orders(id));\n",
}


class QueryTest(unittest.TestCase):
    def setUp(self):
        self.enterContext(mock.patch.dict(os.environ))
        os.environ.pop("OAH_STATE_DIR", None)
        self.repo = make_git_repo(self)
        git_commit(self.repo, FILES, "init")

    def query(self, target: str, **options) -> impact.Outcome:
        return impact.query(str(self.repo), target=target, selected=True, **options)

    def test_a_missing_map_answers_nothing_and_builds_nothing(self):
        seen = self.query("src/util.py")
        self.assertEqual((seen.ok, seen.state, seen.performed), (True, "missing", "none"))
        self.assertEqual((seen.query["known"], seen.query["rows"], seen.query["coverage"]["map"]), (False, [], "missing"))
        self.assertIsNone(seen.query["map_id"])
        self.assertFalse(any((self.repo / ".git" / "oah").rglob("*.json")))

    def test_a_file_and_a_table_answer_from_the_stored_map(self):
        self.assertTrue(impact.refresh(str(self.repo), selected=True).ok)
        seen = self.query("src/util.py")
        self.assertEqual((seen.ok, seen.state, seen.query["known"], seen.query["file_kind"]), (True, "fresh", True, "code"))
        sources = {row["source"] for row in seen.query["rows"]}
        self.assertIn("docs/guide.md", sources)
        self.assertEqual(seen.query["coverage"]["map"], "fresh")
        self.assertEqual(sum(seen.query["counts"].values()), seen.query["total"])
        self.assertEqual(len({row["id"] for row in seen.query["rows"]}), len(seen.query["rows"]))
        # Every page of one stored map carries the same identity; a rebuild with another result gives a new one.
        self.assertRegex(seen.query["map_id"], r"^sha256:[0-9a-f]{64}$")
        self.assertEqual(self.query("src/util.py", offset=50).query["map_id"], seen.query["map_id"])
        git_commit(self.repo, {"src/more.py": "import util\n"}, "more")
        impact.refresh(str(self.repo), selected=True)
        self.assertNotEqual(self.query("src/util.py").query["map_id"], seen.query["map_id"])
        table = self.query("db_table:ORDERS")
        rows = table.query["rows"]
        self.assertEqual((table.query["target"], table.query["kind"]), ("db_table:orders", "db-table"))
        self.assertTrue({"src/repo.py", "db/001_init.sql"} <= {row["source"] for row in rows})
        self.assertTrue(all(row["binding"] == "link" for row in rows))
        # The foreign key's detail names the next entity to explore.
        self.assertIn("db_table:items", {row["entity"] for row in rows})

    def test_live_gate_and_graph_evidence_that_moves_rows_changes_the_page_identity(self):
        commit = git_commit(self.repo, {f"docs/note_{n:02d}.md": "See src/util.py\n" for n in range(51)}, "notes")
        self.assertTrue(impact.refresh(str(self.repo), selected=True).ok)
        head = self.query("src/util.py").query
        ledger = self.repo / ".oah/tasks/live/GATES.md"
        graph = self.repo / "graphify-out/graph.json"
        ledger.parent.mkdir(parents=True)
        graph.parent.mkdir()

        def write_graph(relation: str) -> None:
            graph.write_text(json.dumps({
                "built_at_commit": commit,
                "nodes": [{"id": "u", "source_file": "src/util.py"}, {"id": "r", "source_file": "src/repo.py"}],
                "links": [{"source": "u", "target": "r", "relation": relation}]}), encoding="utf-8")

        def identity(**options) -> str:
            """The one identity both pages of an unchanged source carry."""
            first = self.query("src/util.py", **options).query
            self.assertEqual(self.query("src/util.py", offset=50, **options).query["map_id"], first["map_id"])
            return first["map_id"]

        ledger.write_text("# Gates: live\n\n- [ ] G1: pinned\n  CHECK: shasum src/util.py\n  EXPECT: src/util.py\n"
                          "  EVIDENCE: pending\n", encoding="utf-8")
        gated, linked = identity(), identity(group="linked")
        first = self.query("src/util.py").query
        self.assertEqual((first["counts"]["pin"], first["rows"][0]["source"]), (1, ".oah/tasks/live/GATES.md#G1"))
        ledger.unlink()
        later = self.query("src/util.py", offset=50).query
        # Every later row moved up by one, so the old second page would skip one: it must not carry the old identity.
        self.assertEqual(later["total"], first["total"] - 1)
        self.assertNotEqual(later["map_id"], gated)
        self.assertNotEqual(identity(group="linked"), linked)
        plain = identity()
        self.assertEqual(plain, head["map_id"])  # the same list again is the same identity
        write_graph("calls")
        calls = identity()
        self.assertNotEqual(calls, plain)
        write_graph("imports")
        self.assertNotEqual(identity(), calls)
        graph.unlink()
        self.assertEqual(identity(), plain)

    def test_every_database_target_answers_with_the_wire_spelling_of_its_kind(self):
        # The desktop bridge and screen read db-table, db-routine and db-grant; target keeps its db_*: prefix.
        wire = {"db_table:orders": "db-table", "db_routine:missing_proc": "db-routine",
                "db_grant:missing_role": "db-grant"}

        def answers() -> dict:
            return {target: self.query(target).query for target in wire}

        for target, answer in answers().items():  # no map yet
            self.assertEqual((answer["target"], answer["kind"], answer["known"], answer["coverage"]["map"]),
                             (target, wire[target], False, "missing"))
        impact.refresh(str(self.repo), selected=True)
        for target, answer in answers().items():
            known = target == "db_table:orders"
            self.assertEqual((answer["target"], answer["kind"], answer["known"], answer["refusal"]),
                             (target, wire[target], known, None if known else "OAH_IMPACT_UNKNOWN_ENTITY"))
        self.assertEqual(self.query("src/util.py").query["kind"], "file")

    def test_an_unknown_entity_or_file_is_not_known_and_the_answer_says_why(self):
        impact.refresh(str(self.repo), selected=True)
        entity = self.query("db_routine:missing_proc")
        self.assertEqual((entity.ok, entity.query["known"], entity.query["refusal"]),
                         (True, False, "OAH_IMPACT_UNKNOWN_ENTITY"))
        new_file = self.query("src/new.py")
        self.assertEqual((new_file.query["known"], new_file.query["total"]), (False, 0))

    def test_a_stale_map_still_answers_and_says_it_is_stale(self):
        impact.refresh(str(self.repo), selected=True)
        git_commit(self.repo, {"src/extra.py": "import util\n"}, "more")
        seen = self.query("src/util.py")
        self.assertEqual((seen.state, seen.query["coverage"]["map"], seen.query["known"]), ("stale", "stale", True))
        self.assertFalse(seen.query["coverage"]["complete"])
        self.assertEqual(seen.performed, "none")

    def test_a_map_from_another_version_is_stale_and_answers_nothing_until_rebuilt(self):
        impact.refresh(str(self.repo), selected=True)
        with mock.patch.object(impact.mapstore, "tool_digest", return_value="another-oah-version"):
            seen = self.query("src/util.py")
        self.assertEqual((seen.ok, seen.state, seen.query["coverage"]["map_reason"]), (True, "stale", "tool-changed"))
        self.assertEqual((seen.query["known"], seen.query["rows"]), (False, []))
        missing = impact.query(str(make_git_repo(self)), target="a.py", selected=True)
        self.assertIn(missing.state, ("no_commit", "missing"))

    def test_a_valid_map_swapped_in_from_another_worktree_answers_none_of_its_rows(self):
        impact.refresh(str(self.repo), selected=True)
        other = make_git_repo(self)
        git_commit(other, FILES, "init")
        _top, own_slot, _settings = impact.mapstore._context(self.repo, None, configured(self.repo))
        _top, other_slot, _settings = impact.mapstore._context(other, None, configured(other))
        other_slot.parent.mkdir(parents=True, exist_ok=True)
        other_slot.write_bytes(own_slot.read_bytes())
        with mock.patch.object(impact.mapstore, "digest", wraps=impact.mapstore.digest) as digests:
            seen = impact.query(str(other), target="src/util.py", selected=True)
        self.assertEqual((seen.ok, seen.state, seen.query["coverage"]["map_reason"]), (True, "stale", "other-worktree"))
        self.assertEqual((seen.query["known"], seen.query["rows"], seen.query["total"]), (False, [], 0))
        self.assertIsNone(seen.query["map_id"])
        # The stored map's result digest is checked once, by the store's own judgement, not again by the query.
        self.assertEqual(sum(1 for call in digests.call_args_list if call.args and call.args[0] is not None
                             and isinstance(call.args[0], dict) and "files" in call.args[0]), 1)
        self.assertTrue(self.query("src/util.py").query["known"])

    def test_bad_targets_groups_and_offsets_are_refused_before_anything_runs(self):
        for target in ("", "../outside.py", "/etc/passwd", "C:/x.py", "a\\b.py", "a\x00b", "x" * 1025):
            seen = self.query(target)
            self.assertEqual((seen.ok, seen.error["code"]), (False, "OAH_IMPACT_TARGET_INVALID"), repr(target))
        self.assertFalse(self.query("src/app.py", group="everything").ok)
        self.assertFalse(self.query("src/app.py", offset=-1).ok)

    def test_a_unicode_path_is_found_in_either_normal_form(self):
        name = unicodedata.normalize("NFD", "문서/안내.md")
        git_commit(self.repo, {name: "See src/util.py\n"}, "unicode")
        impact.refresh(str(self.repo), selected=True)
        seen = self.query(unicodedata.normalize("NFC", "문서/안내.md"))
        self.assertTrue(seen.query["known"], seen.query)
        util = self.query("src/util.py")
        self.assertTrue(any(unicodedata.normalize("NFC", row["source"]) == "문서/안내.md" for row in util.query["rows"]))

    def test_the_runner_takes_query_options_only_for_impact_query(self):
        self.assertEqual(runner._parse(["impact", "query", "--root", "/r", "--target", "src/a.py", "--offset", "50",
                                        "--group", "possible"])[2]["--offset"], "50")
        for args in (["impact", "query", "--root", "/r"], ["impact", "status", "--root", "/r", "--target", "x"],
                     ["impact", "query", "--root", "/r", "--target", "x", "--offset", "-1"],
                     ["jev", "status", "--root", "/r", "--target", "x"]):
            with self.assertRaises(runner._Usage, msg=repr(args)):
                runner._parse(args)


class NeighborhoodTest(unittest.TestCase):
    """A synthetic map with far more rows than one page."""

    def setUp(self):
        self.settings = configured(make_tmp_dir(self))
        sources = [f"pkg/{n % 50:02d}/mod_{n:04d}.py" for n in range(1200)]
        files = {"src/hub.py": "code", **{source: "code" for source in sources}, "GATES.md": "doc"}
        hits = {"src/hub.py": [[source, 3, "path"] for source in sources[:900]],
                "hub": [[source, 1, "stem"] for source in sources[900:]]}
        self.data = {"files": files, "hits": hits, "db": None, "db_hits": {}, "history": []}

    def page(self, **options) -> dict:
        return impact.neighborhood(self.data, impact.QueryRequest("src/hub.py", **options), settings=self.settings)

    def test_rows_page_by_offset_and_every_row_is_reached_once(self):
        first = self.page()
        self.assertEqual((first["total"], first["matched"], len(first["rows"])), (1200, 1200, impact.QUERY_PAGE))
        seen = []
        for offset in range(0, first["total"], impact.QUERY_PAGE):
            seen += [row["id"] for row in self.page(offset=offset)["rows"]]
        self.assertEqual((len(seen), len(set(seen))), (1200, 1200))
        self.assertEqual(self.page(offset=1200)["rows"], [])

    def test_groups_keep_confirmed_links_apart_from_uncertain_mentions(self):
        linked, possible = self.page(group="linked"), self.page(group="possible")
        self.assertEqual((linked["matched"], possible["matched"]), (900, 300))
        self.assertTrue(all(row["binding"] == "link" for row in linked["rows"]))
        self.assertTrue(all(row["binding"] == "mention" for row in possible["rows"]))
        self.assertEqual(self.page(group="confirmed")["matched"], 0)
        self.assertEqual(linked["counts"], {"pin": 0, "exec": 0, "link": 900, "mention": 300})


if __name__ == "__main__":
    unittest.main()
