import contextlib
import datetime as dt
import hashlib
import json
import sys
import tempfile
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch


SOURCE = Path(sys.argv[1]).resolve() / "src"
PINS = {
    "design/fs.py": "7c6f89c1272d14281c0a6c2a7e3bc56bef70bfa07abd05b4a077ce8c6bcd5481",
    "design/model.py": "1010a5c16e2e767ba6a233e420f65b480dca9de656e4e53121a89db110bfd99a",
    "design/pages.py": "d53ae95d2af93d328e30bc6a79932957ff6009e4b11fe8a543755fbebb17a729",
    "design/store.py": "c09ec27c9bc45fce795d5662c5be6fcf52bba41b03711db7bf8980d5fa04d127",
    "wiki/base.py": "8dc9e5ae6bc90e7aaff860be66f65a871ae52e1f2a27f05267a279cf618bd51a",
    "wiki/log.py": "405fab533c321a13e5f30fbcaf6b7bd2854a1e84890fdee6040fe9e78ae9c598",
    "wiki/markdown.py": "4059d3378c6aa4d8d785d2877bc8821f07c3b997be7bd61eefc9f7a64b799a87",
    "wiki/notes.py": "78bf77efad2e2de0b79eac08beb2e7d9a169313e42b9cc25294511c34d7fdd55",
    "wiki/store.py": "c5b5048bbcdef0fa1d399d1fe69621072ccb55fd7693d6dc77e7d2de265fe31f",
}
if sys.implementation.name != "cpython" or sys.version_info[:2] != (3, 14):
    raise RuntimeError("expected CPython 3.14")
for name, digest in PINS.items():
    if hashlib.sha256((SOURCE / "oah" / name).read_bytes()).hexdigest() != digest:
        raise RuntimeError(f"unexpected 1.7.14 input: {name}")
sys.path.insert(0, str(SOURCE))
from oah.design import fs, model, pages, store
from oah.wiki.base import WikiError, WikiSettings


UID = "0123456789abcdef0123456789abcdef"
NOW = dt.datetime(2026, 1, 2, 3, 4, 5, tzinfo=dt.timezone.utc)
DAY = dt.date(2026, 2, 3)
BRANCH = "refs/heads/정본"
WIKI = "wiki"
PROJECT = fs.project_record_rel("acme")
PAGE = fs.project_page_rel(WIKI, "acme")
INDEX = "wiki/index.md"
LOG = "wiki/log.md"
FIXTURE = {INDEX: b"# Index\r\n\r\nProse with no final line", LOG: b"# Log\n\n<!-- OAH:LOG_INSERT_BELOW -->\n"}
store.new_uid = lambda: UID


class Capture(store.DesignStore):
    def __init__(self, root: Path, common_dir: Path, settings: WikiSettings, branch: str | None):
        super().__init__(SimpleNamespace(root=root, common_dir=common_dir), settings, root / "state", now=lambda: NOW)
        self.branch = branch
        self.projection = None
        self.captured = None

    def head_ref(self):
        return self.branch

    def _plan(self, *args, **kwargs):
        self.projection = super()._plan(*args, **kwargs)
        return self.projection

    def _run(self, journal, fault, result):
        self.captured = journal
        return result


def case(name, files: dict[str, bytes], *, title="  Acme [한글]|  ", rename=False, project="acme",
         head: str | None = BRANCH, event="plan.Event-1", limit=120, wiki=WIKI):
    operation = "rename" if rename else "add"
    with tempfile.TemporaryDirectory(prefix="oah-dp-") as temp:
        root = Path(temp).resolve()
        common_dir = root / ".git"
        target = Capture(root, common_dir, WikiSettings(dir=wiki, index_line_limit=limit), head)
        for path, data in files.items():
            destination = root / path
            destination.parent.mkdir(parents=True, exist_ok=True)
            destination.write_bytes(data)
        try:
            call = target.rename_project if rename else target.add_project
            with patch.object(target.wiki, "session", contextlib.nullcontext) if target.wiki else contextlib.nullcontext():
                result = call(project, title=title, event=event, today=DAY)
        except WikiError as error:
            observed = {"error": [error.code, str(error).removeprefix(f"{error.code}: "), error.exit_code]}
            after = None
        else:
            after = dict(files)
            edits, diagnostics = [], []
            if target.captured is not None:
                assert target.projection is not None
                _, (pointer, _, payload) = target._rebuild(target.captured)
                after[pointer] = payload
                edits = target.projection.writes
                after.update({path: data for path, _, data in target.projection.writes})
                diagnostics = [item.to_json() for item in target.projection.diagnostics]
            observed = dict(action=result.action, event=result.event, page=result.page,
                            journal=target.captured, edits=edits, diagnostics=diagnostics)
        assert {p.relative_to(root).as_posix(): p.read_bytes() for p in root.rglob("*") if p.is_file()} == files
        print(json.dumps(dict(name=name, files=files, operation=operation, project=project, title=title,
                              head=head, event=event, limit=limit, wiki=wiki, root=str(root),
                              common_dir=str(common_dir), expected=observed), default=list))
        return after


registered = case("register_crlf_index", FIXTURE)
assert registered is not None
case("repeat_add", registered, head=None, event="different")
case("repeat_add_with_broken_projection", dict(registered, **{INDEX: b"```\n", PAGE: b"foreign"}))
case("duplicate_registration", registered, title="Other")
case("add_detached", FIXTURE, head=None)
case("rename_missing", FIXTURE, rename=True)
case("rename_detached", registered, rename=True, head=None)
case("rename_wrong_branch_before_noop", registered, rename=True, head="refs/heads/topic")
case("rename_bad_id", FIXTURE, rename=True, project="con")
case("bad_title", FIXTURE, title="first\tsecond")
case("bad_event", FIXTURE, event="-first")
case("title_only_link_punctuation", FIXTURE, title=" [|] ")

old_page = registered[PAGE].replace(b"\n", b"\r\n").replace(b"# Acme", b"# Former page edit")
old_page += "\r\n사용자 본문\r\nlast line".encode()
old_pointer = registered[PROJECT].replace(b"\n", b"\r\n")
edited_design_path = fs.design_page_rel(WIKI, "acme", "draft")
renamed = case("rename_preserving_tail_and_raw_pointer", dict(registered, **{
    PROJECT: old_pointer, PAGE: old_page, edited_design_path: b"User-owned fixture\n",
}), rename=True, title=" 새 프로젝트 \"🚀\" ", event="rename")
assert renamed is not None
case("repeat_rename", renamed, title="새 프로젝트 \"🚀\"", rename=True)
case("rename_twice", renamed, title="Third title", rename=True)
case("foreign_page", dict(registered, **{PAGE: b"# User page\n"}), title="Other", rename=True)
case("non_utf8_project_page", dict(registered, **{PAGE: b"\xff"}), title="Other", rename=True)
case("duplicate_project_markers", dict(registered, **{PAGE: registered[PAGE] + pages.LIST_BEGIN.encode()}),
     title="Other", rename=True)
case("duplicate_index_markers", dict(registered, **{INDEX: registered[INDEX] + pages.INDEX_END.encode()}),
     title="Other", rename=True)
case("open_index_fence", dict(FIXTURE, **{INDEX: b"# Index\n```\n"}))
case("non_utf8_index", dict(FIXTURE, **{INDEX: b"abc\xff\n"}))
case("index_cannot_hold_link", FIXTURE, limit=5)
case("missing_wiki", {})
case("missing_log_even_on_idempotent_add", {key: value for key, value in registered.items() if key != LOG})
case("invalid_log", dict(FIXTURE, **{LOG: b"# Log without a marker\n"}))
case("registry_overlaps_wiki", FIXTURE, wiki=".oah")
case("root_wiki", {key.removeprefix("wiki/"): value for key, value in FIXTURE.items()}, wiki=".")

record = model.ProjectRecord("zeta", "f" * 32, "Other", 1, (), BRANCH, model.iso(NOW), "zeta")
text = "Synthetic design.\n"
parts = {"design": model.text_digest(text)}
title = "한글 [예약]| 🚀"
digest = model.content_digest(UID, "acme", "draft", title, parts)
info = model.RevisionInfo.build(project="acme", uid=UID, design="draft", revision=1, parent=None,
                                digest=digest, title=title, parts=parts, reason="Created", origin="new",
                                event="draft", at=model.iso(NOW))
pointer = model.Pointer("acme", UID, "draft", info.at, (1, digest, info.manifest), None)
design = {fs.pointer_rel("acme", "draft"): model.file_bytes(pointer.to_json()),
          fs.manifest_rel("acme", "draft", 1): model.file_bytes(info.to_json()),
          fs.part_rel("acme", "draft", 1, "design"): text.replace("\n", "\r\n").encode()}
stale = f"""# Index

```markdown
{pages.INDEX_BEGIN}
{pages.INDEX_END}
```
{pages.INDEX_BEGIN}
old label
- [[designs/deleted|Stale project]]
- [[designs/acme|Old]]
  - [[acme--gone|Stale design]]
  - [[acme--broken|Broken design]]
  - [[acme--broken]]
  - [[acme--broken-extra|Remove this]]
- [[designs/unknown|Preserved corrupt project]]
  - [[unknown--old|Keep this too]]
{pages.INDEX_END}""".encode()
broken_rows = ("- [[acme--broken|First]]: hand-edited\n- [[acme--broken|Duplicate]]\n" + pages.LIST_END)
page_with_rows = registered[PAGE].replace(pages.LIST_END.encode(), broken_rows.encode())
case("stale_index_and_corrupt_record_diagnostics", dict(registered, **{
    **design, INDEX: stale, PAGE: page_with_rows,
    fs.project_record_rel("zeta"): model.file_bytes(record.to_json()),
    fs.project_record_rel("unknown"): b"{}",
    fs.pointer_rel("acme", "broken"): b"{}",
    edited_design_path: b"User edited the design page.\n",
}), title="긴 제목 🚀 가나다", rename=True, limit=25)
case("same_projection_bytes", registered, title=" Acme 한글 ", rename=True)

bad_part = {**design, fs.part_rel("acme", "draft", 1, "design"): b"Part digest mismatch\n"}
case("broken_part_keeps_old_index_row", dict(registered, **{
    **bad_part, INDEX: stale.replace(b"acme--gone", b"acme--draft"),
}), title="Title on repaired metadata", rename=True)
