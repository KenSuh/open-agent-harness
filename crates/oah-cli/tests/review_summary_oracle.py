import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile

RELEASE = "a02ace8a61a86562eced2d32a093739584f47150"
SOURCE_TREE = "0e531d129f81cfdb063115d017f23a641cbbd966"


def main():
    env = {key: value for key, value in os.environ.items() if not key.upper().startswith("GIT_")}
    env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_NO_LAZY_FETCH="1",
               GIT_ALLOW_PROTOCOL="", PYTHONIOENCODING="utf-8")
    git = ["git", "-C", sys.argv[1], "-c", "core.autocrlf=false", "-c", "core.eol=lf"]
    tree = subprocess.check_output([*git, "rev-parse", f"{RELEASE}:src/oah"], env=env, timeout=30)
    assert tree.decode("ascii").strip() == SOURCE_TREE
    archive = subprocess.check_output([*git, "archive", RELEASE, "src/oah"], env=env, timeout=30)
    cases = json.load(sys.stdin)
    with tempfile.TemporaryDirectory(prefix="pinned-summary-") as folder:
        with tarfile.open(fileobj=io.BytesIO(archive)) as tar:
            tar.extractall(folder, filter="data")
        source = str(Path(folder) / "src")
        program = "import sys; sys.path.insert(0, sys.argv.pop(1)); from oah.cli import main; sys.exit(main())"
        results = []
        for root, state, args in cases:
            run = subprocess.run([sys.executable, "-I", "-B", "-X", "utf8", "-c", program, source, *args],
                                 cwd=root, env={**env, "OAH_STATE_DIR": state}, capture_output=True, timeout=30)
            results.append([run.returncode, run.stdout.decode("utf-8").replace("\r\n", "\n"),
                            run.stderr.decode("utf-8").replace("\r\n", "\n")])
        sys.stdout.buffer.write(json.dumps(results, ensure_ascii=False).encode("utf-8"))


if __name__ == "__main__":
    main()
