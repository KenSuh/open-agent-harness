import json
from pathlib import Path
import subprocess
import sys
import tarfile


def prepare(root):
    from oah.design import binding, fs, model, pages, store
    from oah.lease_cli import _wiki_settings

    def put(path, data):
        file = root / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_bytes(data)
        return path

    def git(*args):
        return subprocess.check_output(["git", *args], cwd=root).decode().strip()

    def rev(project, name, number, title, texts, parent=None):
        parts = {part: model.text_digest(text) for part, text in texts.items()}
        info = model.RevisionInfo.build(
            project=project.id, design=name, uid=project.uid, revision=number, title=title,
            parts=parts, digest=model.content_digest(project.uid, project.id, name, title, parts),
            parent=(parent.revision, parent.manifest) if parent else None,
            reason="Review  [material] | 🚀", origin="new", at=now, event=f"R{number}",
        )
        put(fs.manifest_rel(project.id, name, number), model.file_bytes(info.to_json()))
        for part, text in texts.items():
            put(fs.part_rel(project.id, name, number, part), text.encode())
        return info

    def accept(info, sequence, previous=None):
        item = model.AcceptanceInfo.build(
            project=info.project, design=info.design, uid=info.uid, revision=info.revision,
            digest=info.digest, manifest=info.manifest, sequence=sequence,
            previous=(previous.sequence, previous.record) if previous else None,
            reason="Accepted", event=f"A{sequence}", at=now,
        )
        put(fs.acceptance_rel(info.project, info.design, sequence), model.file_bytes(item.to_json()))
        return item

    def pointer(info, accepted=None):
        record = model.Pointer(
            info.project, info.uid, info.design, now, (info.revision, info.digest, info.manifest),
            (accepted.sequence, accepted.revision, accepted.digest, accepted.record) if accepted else None,
        )
        return put(fs.pointer_rel(info.project, info.design), model.file_bytes(record.to_json()))

    def project_page(tail):
        rows = []
        for name in sorted(store._design_names(reader, project.id)):
            info = store.load_head(reader, project, name)
            rows.append(pages.list_line(project.id, name, info.title, info.revision, info.status,
                                        info.accepted, info.updated))
        return pages.build_project_page(pages.ProjectPageView("marked", tail=tail, eol=b"\r\n"),
                                        project, rows)

    now = "2026-01-02T03:04:05+00:00"
    uid = "0123456789abcdef" * 2
    project = model.ProjectRecord("acme", uid, ' [예약]  "Workspace" | Lab ', 1, (), "refs/heads/main", now, "P")
    foreign = model.ProjectRecord("foreign", "f" * 32, "Foreign", 1, (), "refs/heads/main", now, "F")
    project_json = put(fs.project_record_rel(project.id), model.file_bytes(project.to_json()))
    foreign_json = put(fs.project_record_rel(foreign.id), model.file_bytes(foreign.to_json()))
    put(".oah/config.toml", b"[wiki]\ndir = 'handbook/notes'\n")
    settings = _wiki_settings(root)
    reader = fs.WorktreeReader(root, settings.dir)
    texts = {"design": "예약 A.\n", "protocol": "Protocol.\n"}
    first = rev(project, "booking", 1, "Booking   [A] | 🚀", texts)
    earlier = accept(first, 1)
    ptr = pointer(first, earlier)
    sibling = rev(project, "alpha", 1, "Sibling", {"design": "Sibling.\n"})
    sibling_ptr = pointer(sibling)
    tail = b"\r\nUser notes\n```text\r\n<!-- OAH:DESIGN_LIST:END -->\r\n```\n"
    project_rel = put(fs.project_page_rel(settings.dir, project.id), project_page(tail))
    design_rel = fs.design_page_rel(settings.dir, project.id, "booking")
    old_page = pages.render_design_page(project.id, project.title, first, texts)
    put(design_rel, old_page.encode())
    old_manifest = fs.manifest_rel(project.id, "booking", 1)
    old_part = fs.part_rel(project.id, "booking", 1, "design")
    old_acceptance = fs.acceptance_rel(project.id, "booking", 1)
    deleted = put(".oah/designs/acme/booking/retired.md", b"Removed\n")
    wiki_files = [put(f"{settings.dir}/{path}", b"Wiki maintenance\n")
                  for path in ("index.md", "log.md", "log_archive_01.md")]
    git("add", ".")
    git("commit", "-qm", "Initial design")
    head = git("rev-parse", "HEAD")
    line = model.DesignBinding(project.id, uid, "booking", first.revision, first.digest)
    baseline = binding.output_baseline(root, settings, line, head=head)
    task = binding.TaskBinding(
        binding.TaskIdentity("sha256:" + "1" * 64, "finish", uid),
        "sha256:" + "2" * 64, line, carried=(), draft_ack=None,
    )

    texts = {"design": "예약 B.\n", "zebra": "A final part.\n", "appendix": "Supplement.\n"}
    latest = rev(project, "booking", 7, "Booking [B] | 새 설계", texts, first)
    accepted = accept(latest, 4, earlier)
    pointer(latest, accepted)
    new_manifest = fs.manifest_rel(project.id, "booking", 7)
    new_part = put(fs.part_rel(project.id, "booking", 7, "design"), b"\xef\xbb\xbf"
                   + texts["design"].encode().replace(b"\n", b"\r\n"))
    new_acceptance = fs.acceptance_rel(project.id, "booking", 4)
    put(project_rel, project_page(tail))
    put(design_rel, pages.render_design_page(project.id, project.title, latest, texts).encode())
    put(old_manifest, (root / old_manifest).read_bytes() + b"\n")
    put(old_part, (root / old_part).read_bytes().replace(b"\n", b"\r\n"))
    put(old_acceptance, (root / old_acceptance).read_bytes() + b"\n")
    readme = put(fs.readme_rel(), binding._registry_template().replace(b"\n", b"\r\n"))
    orphan = put(fs.manifest_rel(project.id, "booking", 9), b"{}\n")
    orphan_acceptance = put(fs.acceptance_rel(project.id, "booking", 9), b"{}\n")
    unknown = put(".oah/designs/acme/booking/notes.md", b"Unknown\n")
    unnamed = put(fs.part_rel(project.id, "booking", 7, "unnamed"), b"Unknown\n")
    foreign_page = put(fs.project_page_rel(settings.dir, foreign.id), b"Foreign\n")
    (root / deleted).unlink()
    lease = dict(id="fixture", task="finish", agent="fixture", worktree=str(root), scope=["src"],
                 note="", created_at=now, expires_at="2099-01-01T00:00:00Z", head_at_start=head,
                 branch="main", design=task.to_json())
    changed = [new_part, old_manifest, readme, foreign_json, ptr, wiki_files[0], project_rel,
               sibling_ptr, orphan_acceptance, wiki_files[1], orphan, new_acceptance, new_manifest,
               unnamed, project_json, foreign_page, design_rel, deleted, wiki_files[2], unknown,
               old_part, old_acceptance, "src/excluded.rs"]
    return dict(lease=lease, baseline=baseline, changed=changed, page=design_rel, project=project_rel,
                readme=readme, historical=[old_manifest, old_part, old_acceptance], old_page=old_page,
                new_part=new_part, sibling=sibling_ptr, wiki_files=wiki_files)


def report(root, args):
    from oah.lease import Store, read_lease_document
    from oah.lease_cli import _design_outputs

    state = root / ".git/oah"
    path = state / "leases.json"
    lease = read_lease_document(path.read_bytes(), path).records[0].lease
    return _design_outputs(lease, Store(state), lease.design_record(), args["changed"])


mode = sys.argv[1]
if mode == "extract":
    with tarfile.open(fileobj=sys.stdin.buffer, mode="r|") as archive:
        archive.extractall("release", filter="data")
else:
    sys.path.insert(0, str(Path("release/src").resolve()))
    root = Path("main").resolve()
    print(json.dumps(prepare(root) if mode == "prepare" else report(root, json.load(sys.stdin))))
