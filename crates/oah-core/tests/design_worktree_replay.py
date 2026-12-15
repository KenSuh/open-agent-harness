import hashlib
import json
import sys
from pathlib import Path


def signature(data):
    if data is None:
        return None
    return [len(data), hashlib.sha256(data).hexdigest()]


def main():
    source, root, wiki, queries = sys.argv[1:]
    if sys.implementation.name != "cpython" or sys.version_info[:2] != (3, 14):
        raise RuntimeError("expected CPython 3.14")
    source = Path(source).resolve() / "src"
    pins = {
        "fs.py": "7c6f89c1272d14281c0a6c2a7e3bc56bef70bfa07abd05b4a077ce8c6bcd5481",
        "model.py": "1010a5c16e2e767ba6a233e420f65b480dca9de656e4e53121a89db110bfd99a",
        "store.py": "c09ec27c9bc45fce795d5662c5be6fcf52bba41b03711db7bf8980d5fa04d127",
    }
    for name, digest in pins.items():
        if hashlib.sha256((source / "oah/design" / name).read_bytes()).hexdigest() != digest:
            raise RuntimeError(f"unexpected 1.7.14 input: {name}")
    sys.path.insert(0, str(source))
    from oah.design import fs, store
    from oah.wiki.base import WikiError

    root = Path(root)
    reader = fs.WorktreeReader(root, wiki)

    def observe(operation, arg):
        if operation == "read":
            return signature(reader.read(arg))
        if operation == "page":
            path = fs.guarded_path(root, arg, fs.pages_rel(wiki))
            return signature(fs.read_file(path, limit=fs.PAGE_LIMIT))
        if operation == "list":
            return reader.list_dir(arg)
        if operation == "project":
            record = store.load_project(reader, arg)
            return [record.id, signature(record.record_bytes)]
        if operation == "design":
            project = store.load_project(reader, "acme")
            record = store.load_design(reader, project, arg)
            return [record.status, [str(item.revision) for item in record.chain],
                    [str(item.sequence) for item in record.acceptances], list(record.orphans),
                    signature(record.pointer_bytes)]
        raise ValueError(f"unknown operation: {operation}")

    results = []
    for operation, arg in json.loads(queries):
        try:
            results.append(observe(operation, arg))
        except WikiError as error:
            results.append({"error": [error.code, error.exit_code, str(error).split(": ", 1)[1]]})
    print(json.dumps(results))


if __name__ == "__main__":
    main()
