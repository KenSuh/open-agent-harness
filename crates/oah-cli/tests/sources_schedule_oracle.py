import json
import os
from pathlib import Path
import shutil
import sys
import tempfile
import venv

from .skills_schedule_oracle import PIN, extract_pinned_source
from .sources_read_oracle import PAST, checked, inventory, run, write


def replay(root, repo, native):
    git = shutil.which("git")
    assert git
    release = root / "release"
    extract_pinned_source(git, repo, release)

    project = root / "my & checkout 한"
    home = root / "empty home"
    tools = root / "fixture tools"
    for directory in (project, home, tools):
        directory.mkdir()
    (tools / "git").symlink_to(git)
    python = tools / "missing" / "python3"
    assert not python.exists() and shutil.which("python3", path=str(tools)) is None
    env = dict(PATH=str(tools), HOME=str(home), OAH_HOME=str(home / "oah"), COLUMNS="80",
               GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_ALLOW_PROTOCOL="",
               PYTHONPATH=str(release / "src"), PYTHONUTF8="1", PYTHONIOENCODING="utf-8",
               OPEN_AGENT_HARNESS_PYTHON=str(python), FIXTURE=str(root))
    checked([git, "init", "-q", "--template="], project, env)
    legacy = [sys.executable, "-B", "-c", "import sys, runpy; sys.executable = sys.argv.pop(1); "
              "runpy.run_module('oah', run_name='__main__', alter_sys=True)", str(python)]
    assert checked([*legacy, "--version"], project, env).strip() == b"oah 1.7.14"

    comparisons = 0

    def snapshot():
        return {p: (item, (root / p).lstat().st_mtime_ns) for p, item in inventory(root).items()
                if p.parts[0] != "release"}

    def compare(args, *, expected=0):
        nonlocal comparisons
        before = snapshot()
        reference = run([*legacy, *args], project, env)
        actual = run([native, *args], project, env)
        assert snapshot() == before, args
        assert reference[0] == actual[0] == expected, (args, reference, actual)
        assert reference[2] == actual[2], (args, reference, actual)
        if "--json" not in args or not actual[1]:
            assert reference == actual, (args, reference, actual)
            comparisons += 1
            return
        a, b = [json.loads(result[1]) for result in (reference, actual)]
        assert list(a) == list(b), (list(a), list(b))
        for report in (a, b):
            observations = [*report["observations"], report["evidence"]["os_run_observation"].get("observation")]
            for observation in filter(None, observations):
                assert observation.pop("observed_at").endswith("+00:00")
        assert a == b, (args, a, b)
        comparisons += 1
        return b

    base = ["sources", "schedule"]
    compare([*base, "--help"])
    compare([*base, "install", "--help"])
    compare(base, expected=2)
    compare([*base, "elsewhere"], expected=2)
    status = [*base, "status"]

    def report(state, os_status, *, reason=None):
        result = compare([*status, "--json"])
        assert result is not None
        assert result["registration_state"] == state, result
        observation = result["evidence"]["os_run_observation"]
        assert (observation["status"], observation.get("reason")) == (os_status, reason), observation
        compare(status)
        return result

    if sys.platform == "linux":
        report("unsupported", "unknown", reason="unsupported")
    else:
        report("tool-missing", "unknown", reason="tool-missing")

    schedule = project / ".git/oah/sources/schedule.json"
    command = {"command": "sources check", "ended_at": PAST, "outcome": "complete",
               "started_at": PAST, "counts": {}, "executable": "/fixture/oah", "root": str(project),
               "version": "1.7.14"}
    cooperative = {"at": "2020-01-02T00:00:00+00:00", "flag": "--scheduled", "job": None,
                   "definition_digest": None}
    write(schedule, {"version": 1, "kind": "oah-sources-schedule", "source_command_run": command,
                     "cooperative_scheduled_run": cooperative,
                     "scan": {"generation": 0, "seq": 0, "counts": {}, "cycle": None,
                              "reservation": None, "last_command_at": PAST,
                              "last_complete_scan_at": None, "last_attempted": None}})
    write(project / ".oah/config.toml", b"[sources]\nauto_check = false\ncheck_interval_hours = 12.25\n")

    if sys.platform == "darwin":
        entry = json.loads(checked([*legacy, *status, "--json"], project, env))["entry"]
        label = entry["name"]
        domain = f"gui/{os.getuid()}"
        launchctl = tools / "launchctl"
        launchctl.write_text("#!/bin/sh\n" + '''case "$1 $2" in
    "print $FIXTURE_DOMAIN/$FIXTURE_LABEL")
        if [ -f "$FIXTURE/loaded" ]; then exec /bin/cat "$FIXTURE/loaded"; fi
        echo "Could not find service $FIXTURE_LABEL" >&2
        exit 113 ;;
    "print-disabled $FIXTURE_DOMAIN") exec /bin/cat "$FIXTURE/enablement" ;;
    *) exit 98 ;;
esac
''')
        launchctl.chmod(0o755)
        env.update(FIXTURE_LABEL=label, FIXTURE_DOMAIN=domain)
        absent = report("absent", "unknown", reason="not-reported")
        assert absent["auto_check_note"] == "auto-check-off"
        assert absent["check_interval_hours"] == 12.25
        assert absent["evidence"]["source_command_run"] == command
        assert absent["evidence"]["cooperative_scheduled_run"] == cooperative

        plist = home / "Library/LaunchAgents" / (label + ".plist")
        rendered = checked([*legacy[:-3], "-c",
                            "from pathlib import Path; from oah.toolkit.schedule import *; "
                            "import sys; sys.stdout.buffer.write(launchd_plist(plan_entry("
                            "project_root=Path.cwd(), home=Path.home(), state_dir=Path.cwd()/'.git/oah', "
                            "python=sys.argv[1], purpose='sources')))", str(python)], project, env)
        write(plist, rendered)
        report("file-only", "unknown", reason="not-reported")

        loaded = root / "loaded"
        log = project / ".git/oah/sources/scheduled-check.log"
        loaded_text = (f"{domain}/{label} = {{\n\tprogram = {python}\n\targuments = {{\n\t\t{python}\n"
                       "\t\t-m\n\t\toah\n\t\tsources\n\t\tcheck\n\t\t--scheduled\n\t}\n"
                       f"\tworking directory = {project}\n\tstdout path = {log}\n\tstderr path = {log}\n"
                       "\tspawn type = background (4)\n\trun interval = 86400 seconds\n"
                       "\truns = 3\n\tlast exit code = 0\n}\n")
        loaded.write_text(loaded_text)
        enablement = root / "enablement"
        enablement.write_text('disabled services = {\n\t"other" => enabled\n}\n')
        installed = report("scheduled", "observed")
        assert installed["desired_digest"] == installed["effective_digest"]
        assert installed["evidence"]["os_run_observation"]["runs"] == "3"

        enablement.write_text(f'disabled services = {{\n\t"{label}" => disabled\n}}\n')
        report("disabled", "observed")
        enablement.write_text(f'disabled services = {{\n\t"{label}" => unknown\n}}\n')
        missing = report("unverifiable", "observed")
        assert missing["missing_facts"] == ["enablement"]
        enablement.write_text("disabled services = {\n}\n")
        loaded.write_text(loaded_text.replace("86400 seconds", "3600 seconds"))
        report("scheduled-different", "observed")
        loaded.write_text(loaded_text.replace("\trun interval = 86400 seconds\n", ""))
        report("unverifiable", "observed")
        loaded.write_text("unrecognized launchctl output\n")
        report("unverifiable", "unknown", reason="not-reported")

        loaded.write_text(loaded_text)
        without_python = dict(env)
        del without_python["OPEN_AGENT_HARNESS_PYTHON"]
        undisclosed = json.loads(checked([native, *status, "--json"], project, without_python))
        assert undisclosed["registration_state"] == "unverifiable"
        assert undisclosed["missing_facts"] == ["compat-python"]
        assert undisclosed["effective_digest"] == installed["effective_digest"]

        launchctl.write_text("#!/bin/sh\necho 'Operation not permitted' >&2\nexit 1\n")
        inaccessible = json.loads(checked([native, *status, "--json"], project, env))
        assert inaccessible["registration_state"] == "unverifiable"
        assert inaccessible["missing_facts"] == ["print-failed"]
        assert inaccessible["evidence"]["os_run_observation"]["status"] == "unknown"

        empty_home = root / "system inspection home"
        empty_home.mkdir()
        system = dict(env, HOME=str(empty_home), PATH="/bin:/usr/bin")
        actual_os = json.loads(checked([native, *status, "--json"], project, system))
        registration = actual_os["registration_state"]
        assert registration in {"absent", "unverifiable"}, actual_os
        assert actual_os["evidence"]["os_run_observation"]["status"] == "unknown"
        print(f"macOS read-only OS inspection: {registration} {actual_os['missing_facts']}")
    else:
        report("unsupported", "unknown", reason="unsupported")

    for action in ("install", "remove"):
        result = run([native, *base, action, "--yes"], project, env)
        assert result[0] == 69 and result[2].startswith(b"OAH_SOURCE_PYTHON_INVALID:"), result

    console = root / "compat console"
    venv.create(console, with_pip=False, symlinks=True)
    compat = console / "bin/python3"
    site_packages = Path(checked([str(compat), "-c", "import sysconfig; print(sysconfig.get_path('purelib'))"],
                                 project, env).decode().strip())
    write(site_packages / "fixture-oah.pth", (str(release / "src") + "\n").encode())
    compat_env = dict(env, OPEN_AGENT_HARNESS_PYTHON=str(compat))
    for action in ("install", "remove"):
        before = snapshot()
        result = run([native, *base, action], project, compat_env)
        refusal = b"OAH_SOURCES_CONSENT_REQUIRED:" if sys.platform == "darwin" else b"OAH_SCHEDULE_UNSUPPORTED:"
        assert result[0] != 0 and result[2].startswith(refusal), result
        assert snapshot() == before, result
    print(f"{comparisons} native CLI comparisons against v1.7.14 {PIN}; state inventory unchanged")


if __name__ == "__main__":
    if sys.platform not in ("darwin", "linux"):
        raise SystemExit("POSIX public CLI fixture requires macOS or Linux")
    with tempfile.TemporaryDirectory(prefix="sources-schedule-oracle-") as directory:
        replay(Path(directory).resolve(), Path.cwd(), str(Path(sys.argv[1]).resolve(strict=True)))
