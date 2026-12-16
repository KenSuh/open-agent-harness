from contextlib import redirect_stderr, redirect_stdout
from datetime import date
from io import BytesIO, StringIO
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile

from .skills_list_oracle import PIN, SOURCE_TREE


def local_git(cwd, *args):
    return subprocess.check_output(["git", *args], cwd=cwd).decode().strip()


def cli(*args: str) -> tuple[int, str, str]:
    from oah.cli import main

    out, err = StringIO(), StringIO()
    with redirect_stdout(out), redirect_stderr(err):
        try:
            code = main(["skills", "review", *args])
        except SystemExit as result:
            code = result.code
    assert isinstance(code, int)
    return code, out.getvalue(), err.getvalue()


def extract(root, workspace):
    git = ["git", "-c", "core.autocrlf=false", "-c", "core.eol=lf"]
    env = dict(os.environ, GIT_NO_LAZY_FETCH="1", GIT_ALLOW_PROTOCOL="")
    tree = subprocess.check_output([*git, "rev-parse", f"{PIN}:src/oah"], cwd=workspace, env=env)
    assert tree.decode().strip() == SOURCE_TREE
    archive = subprocess.check_output([*git, "archive", PIN, "src/oah"], cwd=workspace, env=env)
    with tarfile.open(fileobj=BytesIO(archive)) as source:
        source.extractall(root / "reference", filter="data")
    return root / "reference/src"


def fixture(root, workspace):
    sys.path.insert(0, str(extract(root, workspace)))

    from oah.cli import main
    from oah.design import coverage
    from oah.design.sources.adapters import Transport
    from oah.design.sources.state import State
    from oah.design.store import open_store
    from oah.discovery import providers, review, store
    from oah.wiki.notes import scaffold_files

    version = StringIO()
    with redirect_stdout(version):
        try:
            main(["--version"])
        except SystemExit as result:
            assert result.code == 0
    assert version.getvalue() == "oah 1.7.14\n"

    project, upstream = root / "project", root / "upstream"
    project.mkdir()
    upstream.mkdir()
    local_git(project, "init", "-q", "-b", "main", "--template=")
    local_git(upstream, "init", "-q", "-b", "main", "--template=")
    paths = json.loads((root / "files.json").read_bytes())
    for name, content in paths.items():
        target = upstream / name
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(content.encode())

    def commit(message):
        local_git(upstream, "add", ".")
        local_git(upstream, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                  "-c", "commit.gpgSign=false", "commit", "-qm", message)
        return local_git(upstream, "rev-parse", "HEAD")

    old = commit("old")
    offline = False

    def local_remote(locator):
        assert locator in ("https://github.com/fixture/skills", "https://github.com/supabase/agent-skills")
        return str(root / "offline" if offline else upstream)

    def deny_http(*args, **kwargs):
        raise AssertionError("the fixture protocol is local Git only")

    review.TRANSPORT = Transport(git_url=local_remote, getter=deny_http)
    os.chdir(project)
    today = date(2026, 1, 1)
    for name, body in scaffold_files(today).items():
        path = Path("docs/wiki") / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(body.encode() if isinstance(body, str) else body)
    state = root / "oracle-state"
    os.environ["OAH_STATE_DIR"] = str(state)
    ident = store.query_id(providers.PROVIDER, "synthetic", providers.PARSER)
    hits = [dict(name=name, source="fixture/skills", installs=0) for name in ("fallback", "mismatch", "missing")]
    store.put_query(state, dict(version=1, provider=providers.PROVIDER, query="synthetic", parser=providers.PARSER,
        query_id=ident, purpose={}, detail="", outcome="ok", checked_at="2026-01-01T00:00:00+00:00",
        count=len(hits), hits=hits))
    shutil.copytree(state / "skills/queries", root / "rust-state/skills/queries")

    rows = []

    def case(label, status, *args, commit=old, policy=None):
        config = project / ".oah/config.toml"
        if policy is not None:
            config.parent.mkdir(exist_ok=True)
            config.write_bytes(policy.encode())
        result = cli(*args)
        if policy is not None:
            config.unlink()
        assert result[0] == status, (label, result)
        rows.append(dict(label=label, args=args, commit=commit, policy=policy, result=result))
        return json.loads(result[1]) if result[1] and "--json" in args else None

    github = ["--github", "fixture/skills", "--path", "skills/tidy"]
    record = case("GitHub reviewed", 0, *github, "--json")
    assert isinstance(record, dict)
    assert State(state / "skills").get_blob(record["source"]["skill_sha256"][7:]) == paths["skills/tidy/SKILL.md"].encode()
    case("review text and screening", 0, *github)
    case("seed", 0, "--seed", "S1", "--json")
    case("hit second literal folder", 0, "--hit", f"{ident}:0", "--json")
    case("hit mismatch", 1, "--hit", f"{ident}:1", "--json")
    case("hit absent", 1, "--hit", f"{ident}:2")
    case("unknown hit", 1, "--hit", f"{ident}:4")
    case("unknown seed", 1, "--seed", "unknown")
    case("unknown review", 1, "--update", "unknown")
    case("malformed front matter", 1, "--github", "fixture/skills", "--path", "skills/broken", "--json")
    case("ineligible license", 1, *github, "--json", policy="[sources]\nlicense_allow=['ISC']\n")
    case("discovery license overrides sources", 0, *github, "--json",
         policy="[sources]\nlicense_allow=['ISC']\n[skills.discovery]\nlicense_allow=['MIT']\nenabled=false\nmax_queries=0\n")
    case("invalid policy", 69, *github, "--json", policy="[skills.discovery]\nmax_queries=17\n")

    design_store = open_store()
    design_store.add_project("fixture", title="Fixture", event="add", today=today)
    texts = {"design": "# Review fixture\n"}
    design = design_store.new("fixture", "plan", title="Review", parts=texts, event="new", today=today)
    assert design.revision is not None and design.digest is not None
    ref = dict(project="fixture", design="plan", revision=design.revision, digest=design.digest)
    need = dict(version=1, id=None, design_stage="purpose", check="terms", condition="always", required=True,
                required_by=["user.scope"], scope=["README.md"], dispatch_stages=["initial"], resolution="skill",
                review=record["id"], gap=None, auxiliary=[], host=["claude"], invocation="model")
    need["id"] = coverage.need_id(need)
    link = dict(skill="tidy", need_id=need["id"], required=True, required_by=need["required_by"], seed=None,
                review=record["id"], installed=None, condition="always", mode="reference", status="linked",
                reason=None, pin=coverage.review_pin(record), license=coverage.review_license(record),
                invocation=dict(model=True, user_only=False))
    class Evidence(coverage.Evidence):
        def review(self, digest):
            return store.ReviewEvidence(state).review(digest)

    view = coverage.apply(coverage.empty("en"), dict(version=1, expected=ref,
        ops=[dict(op="link-skill", stage="purpose", need=need, link=link)]), texts=texts,
        ref=ref, evidence=Evidence())
    design_store.save("fixture", "plan", expect_revision=design.revision, expect_digest=design.digest,
                      parts={"coverage": coverage.render(view)}, reason="Fixture coverage", event="linked", today=today)
    case("stored update", 0, "--update", record["id"], "--json")
    case("unchanged link", 0, "--links", "fixture/plan", "--json")
    case("unchanged link summary", 0, "--links", "fixture/plan")
    budget = design_store.new("fixture", "budget", title="Review budget", parts=texts, event="new", today=today)
    assert budget.revision is not None and budget.digest is not None
    ref = dict(project="fixture", design="budget", revision=budget.revision, digest=budget.digest)
    budget_ids = []
    operations = []
    for number in range(17):
        _, stored = store.put_review(state, dict(record, candidate=dict(record["candidate"], provider="seed",
                                                                        seed=f"fixture-{number}")))
        budget_ids.append(stored["id"])
        obligation = dict(need, scope=[f"fixture-{number}.md"], review=stored["id"])
        obligation["id"] = coverage.need_id(obligation)
        binding = dict(link, need_id=obligation["id"], review=stored["id"])
        operations.append(dict(op="link-skill", stage="purpose", need=obligation, link=binding))
    view = coverage.apply(coverage.empty("en"), dict(version=1, expected=ref, ops=operations), texts=texts,
                          ref=ref, evidence=Evidence())
    design_store.save("fixture", "budget", expect_revision=budget.revision, expect_digest=budget.digest,
                      parts={"coverage": coverage.render(view)}, reason="Fixture coverage", event="linked", today=today)
    limited = case("links budget", 0, "--links", "fixture/budget", "--json")
    assert isinstance(limited, dict)
    assert [row["outcome"] for row in limited["links"]] == ["unchanged"] * 16 + ["deferred"]
    (upstream / "skills/tidy/SKILL.md").write_bytes((paths["skills/tidy/SKILL.md"] + "Second revision.\n").encode())
    new = commit("new")
    case("changed linked upstream", 0, "--links", "fixture/plan", "--json", commit=new)
    case("stored update to changed upstream", 0, "--update", record["id"], "--json", commit=new)
    offline = True
    case("failed link with prior review", 69, "--links", "fixture/plan", "--json", commit="offline")

    (root / "oracle.json").write_text(json.dumps(dict(rows=rows, initial=record["id"], budget_ids=budget_ids)), encoding="utf-8")


def arguments(binary):
    workspace = Path(__file__).resolve().parents[3]
    with tempfile.TemporaryDirectory(prefix="skills-review-") as temporary:
        root = Path(temporary).resolve()
        reference = extract(root, workspace)
        repo, home, empty = [root / name for name in ("repo", "home", "no-git")]
        for path in (repo, home, empty):
            path.mkdir()
        git = shutil.which("git")
        assert git is not None
        host_vars = ("PATH", "SYSTEMROOT", "WINDIR", "SYSTEMDRIVE", "COMSPEC", "PATHEXT")
        env = {name: os.environ[name] for name in host_vars if name in os.environ}
        env.update(HOME=str(home), USERPROFILE=str(home), GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull,
                   GIT_CEILING_DIRECTORIES=str(root), GIT_ALLOW_PROTOCOL="", PYTHONUTF8="1", PYTHON_COLORS="0",
                   PYTHONPATH=str(reference), COLUMNS="80", NO_COLOR="1", OAH_STATE_DIR=str(root / "state"),
                   OPEN_AGENT_HARNESS_PYTHON=str(root / "missing-python"))
        subprocess.run([git, "init", "-q", "--template="], cwd=repo, env=env, check=True)
        command = [sys.executable, "-S", "-B", "-m", "oah"]

        def invoke(tool, flags, cwd, given):
            result = subprocess.run([*tool, *flags], cwd=cwd, env=given, capture_output=True, timeout=20)
            return result.returncode, result.stdout, result.stderr

        assert invoke(command, ["--version"], repo, env)[1].strip() == b"oah 1.7.14"

        def compare(*tail, cwd=repo, native=None, **extra):
            args = ["skills", "review", *tail]
            expected = invoke(command, args, cwd, env | extra)
            actual = invoke([binary], native or args, cwd, env | extra)
            assert actual == expected, (tail, expected, actual)
            print(f"verified CLI {tail}, exit {actual[0]}")

        compare("--help", cwd=home, PATH=str(empty))
        compare("--help", native=["help", "skills", "review"])
        for flags in [(), ("--hi",), ("--h",), ("--seed",), ("--g=",), ("--seed", "S1", "--github=x/y"),
                      ("--json=yes",), ("-h=no",), ("--seed=S1", "--", "other"), ("unknown",),
                      ("--path=skills/demo",), ("--seed=S1", "--path=skills/demo"), ("--github=x/y",),
                      ("--github=x/y", "--path=skills/demo", "--ref=main"), ("--github=bad", "--path=skills/demo", "--json"),
                      ("--github=x/y", "--path=../elsewhere"), ("--links=missing-slash",), ("--update=missing", "--json")]:
            compare(*flags)
        compare("--seed=S1", cwd=home, PATH=str(empty), OAH_WORKER="1")
        compare("--seed=S1", cwd=home)
        compare("--seed=S1", PATH=str(empty))
        assert not (root / "state").exists()
        assert not any(home.iterdir())


if __name__ == "__main__":
    if sys.argv[1] == "--arguments":
        arguments(Path(sys.argv[2]).resolve(strict=True))
    else:
        fixture(Path(sys.argv[1]), Path(sys.argv[2]))
