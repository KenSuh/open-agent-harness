import base64
import hashlib
import json
import os
import sys

from .design_carry_oracle import TASK

RUN = "saved design 계획"
LIMIT = 32768
REFUSED = "OAH_DESIGN_REFERENCE_UNAVAILABLE:"


def sha(data):
    return hashlib.sha256(data).hexdigest()


def recorded_blobs(task, observe, repo, home, *, hfs_blob_only=False):
    windows = sys.platform == "win32"
    compatibility = hfs_blob_only or sys.platform not in ("darwin", "win32")
    data_dir = repo / ".oah-design-data"
    data_dir.mkdir()
    text = 'A한🙂\n"\\\x00\x1b\x7f\u2028Z'.encode()
    binary = b"\x00\xff\x80"
    long = b"x" * (LIMIT + 1)
    originals = {sha(data): data for data in (text, binary, long, b"")}
    target = dict(run=RUN, task_identity=dict(task_id=TASK))
    files = [dict(id=item, bytes=len(data), sha256=f"sha256:{item}") for item, data in originals.items()]
    record = dict(target_identity=target, files=files)

    def install(plan, data=originals):
        raw = plan if isinstance(plan, bytes) else json.dumps(plan, ensure_ascii=False).encode()
        manifest = sha(raw)
        folder = data_dir / manifest
        folder.mkdir()
        (folder / manifest).write_bytes(raw)
        for item, contents in data.items():
            (folder / item).write_bytes(contents)
        return manifest, folder

    plan, folder = install(record)

    def result(label, data, offset=0, length=LIMIT, *args):
        output = task(label, "--run", RUN, "--evidence-plan", plan, "--blob", sha(data), *args,
                      compatibility=compatibility)
        piece = data[offset:offset + length]
        try:
            rendered, encoding = piece.decode(), "utf-8"
        except UnicodeDecodeError:
            rendered, encoding = base64.b64encode(piece).decode("ascii"), "base64"
        assert json.loads(output) == dict(
            version=1, run=RUN, manifest=plan, item=sha(data), offset=offset, length=len(piece),
            full_bytes=len(data), full_sha256=f"sha256:{sha(data)}", slice_sha256=f"sha256:{sha(piece)}",
            encoding=encoding, data=rendered,
        ), (label, output[:900])

    result("blob-utf8-defaults", text)
    if hfs_blob_only:
        return
    result("blob-binary", binary)
    result("blob-utf8-byte-slice", text, 1, 3, "--off=+０_１", "--len", "3")
    result("blob-split-utf8", text, 2, 1, "--offset=2", "--length=1")
    result("blob-end", text, len(text), LIMIT, f"--offset={len(text)}")
    result("blob-after-end-huge-offset", text, 10**90, LIMIT, f"--offset={10**90}")
    result("blob-empty-member", b"")
    result("blob-length-limit", long)
    result("blob-check-and-json", text, 0, 1, "--check", "--json", "--length=1")
    result("blob-before-cleanup-and-gates", text, 0, 1, "--transport-c", "--retain", "--gate-h",
           "--restore-gate-history=ignored", "--length=1")
    result("blob-last-options-win", text, 1, 3, "--ru", RUN, f"--evid={plan}", f"--blo={sha(text)}",
           "--offset=500", "--off=1", "--length=0", "--len=3")

    nested = repo / "nested"
    nested.mkdir()
    task("blob-from-project-subdirectory", "--run", RUN, "--evid", plan, "--blob", sha(text),
         cwd=nested, contains='"encoding": "utf-8"', compatibility=compatibility)
    task("blob-options-without-run", "--blo=ignored", "--evidence-plan=ignored", "--gate-history",
         contains="page=live entries=0")
    task("blob-missing-plan-before-name-and-bounds", "--ru", RUN, "--blo=part with spaces", "--offset=-1",
         code=1, contains="--blob needs --evidence-plan", compatibility=compatibility)
    observe("blob-project-before-task-and-plan", "bad/task", "--run=x", "--blob=x", cwd=home,
            code=69, contains="OAH_NOT_A_REPO", compatibility=compatibility)
    observe("blob-task-before-plan", "bad/task", "--run=x", "--blob=x",
            code=1, contains="OAH_TASK_INVALID:", compatibility=compatibility)
    task("blob-invalid-number-before-project", "--run=x", "--blob=x", "--length=oops", cwd=home,
         code=2, contains="invalid int value")
    task("blob-bad-hex-before-bounds", "--run", RUN, "--evidence-plan", plan, "--blob", sha(text).upper(),
         "--length=0", code=1, contains="lowercase sha256 hex names", compatibility=compatibility)
    for label, flag in (("zero", "--length=0"), ("over", "--length=32769"), ("negative", "--offset=-1")):
        task(f"blob-bounds-{label}", "--run", RUN, "--evid", plan, "--blob", sha(text), flag,
             code=1, contains="the chunk length must be 1 to 32768 bytes", compatibility=compatibility)

    if compatibility:
        return

    def reject(label, manifest=plan, item=sha(text), run=RUN, name=TASK, *, contains=REFUSED, checked=False):
        observe(label, name, "--run", run, "--evid", manifest, "--blob", item,
                code=None if checked else 1, contains="" if checked else contains,
                checked_boundary=REFUSED if checked else None, boundary_code=1)

    reject("blob-foreign-task", name="other-task", contains="belongs to another task or run")
    reject("blob-foreign-run", run="another run", contains="belongs to another task or run")
    reject("blob-undeclared", item=sha(b"undeclared"),
           contains="not a valid bounded read-plan member" if windows else "is not in the read plan")
    storage = "the native design read cannot be verified" if windows else "is not a single-link data file"
    reject("blob-missing-directory", manifest="0" * 64,
           contains=storage if windows else "FileNotFoundError")
    duplicate, _ = install(json.dumps(record).encode()[:-1] + b',"files":[]}')
    reject("blob-duplicate-plan-member", manifest=duplicate, checked=True)
    for label, member in (
        ("false-size", dict(files[0], bytes=True)),
        ("over-bound-size", dict(files[0], bytes=4 * 1024 * 1024 + 1)),
        ("different-digest", dict(files[0], sha256="sha256:" + "0" * 64)),
    ):
        manifest, _ = install(dict(target_identity=target, files=[member]))
        reject(f"blob-{label}", manifest=manifest, checked=True)

    plan_file = folder / plan
    plan_bytes = plan_file.read_bytes()
    plan_file.write_bytes(plan_bytes + b" ")
    reject("blob-plan-content-digest", contains="the read plan does not match its name")
    plan_file.write_bytes(plan_bytes)
    payload = folder / sha(text)
    mismatch = (f"{REFUSED} the blob does not match its plan entry\r\n" if windows
                else f"{REFUSED} blob {sha(text)} does not match its plan entry\n")
    payload.write_bytes(b"!" + text[1:])
    reject("blob-content-digest", contains=mismatch)
    payload.write_bytes(text[:-1])
    reject("blob-content-size", contains=mismatch)
    payload.write_bytes(text + b"x")
    reject("blob-size-limit", contains=storage)
    payload.write_bytes(text)
    other = repo / "fixture-leaf"
    os.link(payload, other)
    reject("blob-hardlinked-member", contains=storage)
    other.unlink()
    payload.rename(other)
    if not windows:
        payload.symlink_to(other)
        reject("blob-symlinked-member", checked=True)
        payload.unlink()
    wrong_case = payload.with_name(payload.name.upper())
    other.rename(wrong_case)
    reject("blob-nonexact-member-name", checked=True)
    wrong_case.rename(other)
    other.rename(payload)
    if windows:
        folder.rename(other)
        wrong_case = folder.with_name(folder.name.upper())
        other.rename(wrong_case)
        reject("blob-nonexact-plan-directory", contains=storage)
        wrong_case.rename(other)
        other.rename(folder)
        return

    folder.rename(other)
    folder.symlink_to(other, target_is_directory=True)
    reject("blob-symlinked-plan-directory", checked=True)
    folder.unlink()
    other.rename(folder)
    data_dir.rename(other)
    data_dir.symlink_to(other, target_is_directory=True)
    reject("blob-symlinked-data-directory", checked=True)
