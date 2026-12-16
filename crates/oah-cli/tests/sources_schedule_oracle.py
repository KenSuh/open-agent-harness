import json
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import sys
import tempfile
import venv
import xml.etree.ElementTree as ET

from .skills_schedule_oracle import PIN, extract_pinned_source
from .sources_read_oracle import PAST, checked, inventory, run, write


def decline_in_terminal(command, cwd, env):
    import pty
    import select
    import termios

    master, slave = pty.openpty()
    try:
        mode = termios.tcgetattr(slave)
        mode[3] &= ~termios.ECHO
        termios.tcsetattr(slave, termios.TCSANOW, mode)
        os.write(master, b" n \n")
        process = subprocess.run(command, cwd=cwd, env=env, stdin=slave, stdout=slave,
                                 stderr=subprocess.PIPE, timeout=5)
        transcript = bytearray()
        while select.select([master], [], [], 0)[0]:
            transcript.extend(os.read(master, 4096))
        return process.returncode, bytes(transcript).replace(b"\r\n", b"\n"), process.stderr
    finally:
        os.close(master)
        os.close(slave)


def replay_removal(root, repo, native):
    windows = sys.platform == "win32"
    python = Path(sys.executable)
    git_on_path = shutil.which("git")
    assert git_on_path
    git = Path(git_on_path).resolve(strict=True)
    release, project, home, tools = (root / name for name in (
        "release", "project & 한", "home", "fixture tools",
    ))
    extract_pinned_source(str(git), repo, release)
    for folder in (project, home, tools):
        folder.mkdir()
    backend = tools / ("schtasks.exe" if windows else "launchctl")
    subprocess.run(["rustc", "--edition=2024",
                    str(Path(__file__).parent / "fixtures/sources_schtasks.rs"), "-o", str(backend)],
                   check=True, timeout=60)
    legacy_program = root / ("python.exe" if windows else "python3")
    shutil.copy2(backend, legacy_program)
    search = [str(tools)]
    if windows:
        assert shutil.which("schtasks.exe", path=str(git.parent)) is None
        search.append(str(git.parent))
    else:
        (tools / "git").symlink_to(git)

    state = root / "state & log"
    env = {key: os.environ[key] for key in ("SYSTEMROOT", "WINDIR") if key in os.environ}
    env.update(PATH=os.pathsep.join(search), PATHEXT=".EXE", HOME=str(home), USERPROFILE=str(home),
               OAH_HOME=str(home / "oah"), OAH_STATE_DIR=str(state), COLUMNS="80",
               GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_ALLOW_PROTOCOL="",
               PYTHONPATH=str(release / "src"), PYTHONUTF8="1", PYTHONIOENCODING="utf-8",
               OPEN_AGENT_HARNESS_PYTHON=str(python), FIXTURE_ROOT=str(root))
    checked([git, "init", "-q", "--template="], project, env)
    cwd = project / "nested"
    cwd.mkdir()
    legacy = [str(python), "-B", "-m", "oah"]
    assert checked([*legacy, "--version"], cwd, env).strip() == b"oah 1.7.14"
    source_plan = (
        "import json, sys\n"
        "from pathlib import Path\n"
        "from oah.toolkit.schedule import launchd_plist, plan_entry, task_xml\n"
        "entry = plan_entry(project_root=Path.cwd(), home=Path.home(), state_dir=Path(sys.argv[1]),\n"
        "                   python=sys.argv[2], purpose='sources')\n"
        "definition = task_xml(entry) if entry.path is None else launchd_plist(entry).decode()\n"
        "print(json.dumps(dict(name=entry.name, plist=str(entry.path) if entry.path else None,\n"
        "                      log=str(entry.log_path), definition=definition)))\n"
    )
    plan = checked([python, "-B", "-c", source_plan, str(state), str(legacy_program)], project, env)
    facts = json.loads(plan)
    name, plist, log = facts["name"], facts["plist"], Path(facts["log"])
    assert log == state / "sources/scheduled-check.log"
    registered = root / "registered"
    target = registered if windows else Path(plist)
    env.update(FIXTURE_NAME=name, FIXTURE_PLIST=plist or "",
               FIXTURE_DOMAIN="" if windows else f"gui/{os.getuid()}")
    calls = root / "calls"
    write(log, b"existing source log\n")
    write(log.with_name("schedule.json"), checked([
        python, "-B", "-c", "import json; from oah.design.sources.queue import empty; print(json.dumps(empty()))",
    ], cwd, env))
    write(target.with_name("other-registration"), b"other registration\n")

    def stable_files():
        excluded = {item.relative_to(root) for item in (registered, target, calls)}
        return {path: (item, (root / path).lstat().st_mtime_ns if item[0] != "directory" else None)
                for path, item in inventory(root).items()
                if path not in excluded and path.parts[0] not in {"release", "fixture tools"}}

    def seed(program, *, native_argv=False):
        if windows:
            task = ET.fromstring(facts["definition"])
            command = task.find(".//{*}Command")
            assert command is not None
            command.text = str(program)
            if native_argv:
                arguments = task.find(".//{*}Arguments")
                assert arguments is not None
                arguments.text = "sources check --scheduled"
            write(registered, ET.tostring(task, encoding="utf-16", xml_declaration=True))
        else:
            definition = plistlib.loads(facts["definition"].encode())
            definition["ProgramArguments"] = [str(program), *(
                ("sources", "check", "--scheduled") if native_argv else definition["ProgramArguments"][1:])]
            write(target, plistlib.dumps(definition))
            write(registered, b"loaded")

    args = ["sources", "schedule", "remove"]
    approved = [*args, "--json", "--y"]
    query = ("/Query", "/TN", name)
    mutation_calls = [query, ("/Delete", "/TN", name, "/F")] if windows else [
        ("bootout", env["FIXTURE_DOMAIN"], str(target)),
    ]
    absence_calls = [query] if windows else []
    baseline = stable_files()

    def observe(command, argv, settings=env):
        calls.unlink(missing_ok=True)
        result = run([*command, *argv], cwd, settings)
        rows = calls.read_text(encoding="utf-8").splitlines() if calls.exists() else []
        captured = [tuple(line.split("\0")) for line in rows]
        assert stable_files() == baseline, (command, argv)
        return result, captured

    def parity(argv, code, expected_calls, *, installed=False, settings=env):
        results = []
        for command in (legacy, [native]):
            if installed:
                seed(legacy_program)
            result, captured = observe(command, argv, settings)
            assert result[0] == code and captured == expected_calls, (argv, result, captured)
            assert registered.exists() == target.exists() == (installed and argv != approved)
            results.append(result)
        assert results[0] == results[1], (argv, results)
        return results[0]

    reference_absent = parity(approved, 0, absence_calls)
    reference_removed = parity(approved, 0, mutation_calls, installed=True)
    assert reference_absent[1].splitlines()[-1] == f"OAH_SCHEDULE_ABSENT {name}".encode()
    assert reference_removed[1].splitlines()[-1] == f"OAH_SCHEDULE_REMOVED {name}".encode()
    denied = parity([*args, "--yes", "--json"], 1, mutation_calls, installed=True,
                    settings=dict(env, FIXTURE_DENY="denied fixture-secret", FIXTURE_TOKEN="fixture-secret"))
    assert b"OAH_SCHEDULE_FAILED:" in denied[2] and b"denied [REDACTED]" in denied[2]
    hidden_backend = backend.with_suffix(".disabled")
    backend.rename(hidden_backend)
    try:
        missing_tool = parity([*args, "--yes"], 69, [], installed=True)
        assert missing_tool[2].startswith(b"OAH_SCHEDULE_TOOL_MISSING:")
    finally:
        hidden_backend.rename(backend)
    refused = parity([*args, "--json"], 1, [], installed=True)
    assert refused[2].startswith(b"OAH_SOURCES_CONSENT_REQUIRED:")

    for argv, code in (([*args, "--bogus", "--help"], 0),
                       ([*args, "--yes=invalid", "--help"], 2),
                       ([*args, "--", "--yes"], 2),
                       ([*args[:2], "bad", "--help"], 2)):
        parity(argv, code, [], installed=True)
    if not windows:
        calls.unlink(missing_ok=True)
        declined = [decline_in_terminal([*command, *args, "--json"], cwd, env)
                    for command in (legacy, [native])]
        assert declined[0] == declined[1] and declined[0][0] == 1, declined
        assert declined[0][2] == (b"This removes the OS scheduler entry. Continue? [y/N] "
                                  b"OAH_SOURCES_DECLINED: nothing was changed\n")
        assert target.is_file() and registered.exists() and not calls.exists() and stable_files() == baseline

        foreign = plistlib.loads(target.read_bytes())
        foreign["Label"] = "com.example.other-task"
        write(target, plistlib.dumps(foreign))
        result, captured = observe([native], approved)
        assert result[0] == 1 and b"cannot verify the launchd label" in result[2], result
        assert not captured and plistlib.loads(target.read_bytes()) == foreign and registered.exists()

    without_python = env.copy()
    del without_python["OPEN_AGENT_HARNESS_PYTHON"]
    invalid = dict(env, OPEN_AGENT_HARNESS_PYTHON=str(root / "missing" / python.name))
    for settings, native_argv in ((without_python, False), (invalid, True), (invalid, False)):
        seed(native if native_argv else legacy_program, native_argv=native_argv)
        result, captured = observe([native], approved, settings)
        assert captured == mutation_calls and not registered.exists() and not target.exists()
        repeated, captured = observe([native], approved, settings)
        assert captured == absence_calls
        for actual, reference in ((result, reference_removed), (repeated, reference_absent)):
            assert actual[0] == reference[0] and actual[2] == reference[2] == b"", actual
            lines, expected = actual[1].splitlines(), reference[1].splitlines()
            display = subprocess.list2cmdline((native, "sources", "check", "--scheduled"))
            assert lines[1].decode() == f"  runs daily in {project}: {display}", actual
            assert lines[:1] + lines[2:] == expected[:1] + expected[2:], actual

    result, captured = observe([native], ["sources", "schedule", "install", "--yes"], invalid)
    assert result[0] == 69 and result[2].startswith(b"OAH_SOURCE_PYTHON_INVALID:") and not captured, result
    check_help = ["sources", "check", "--scheduled", "--help"]
    result, captured = observe([native], check_help, invalid)
    assert result[0] == 0 and result == run([*legacy, *check_help], cwd, env) and not captured, result
    result, captured = observe([native], ["sources", "list", "--json"], invalid)
    assert result == run([*legacy, "sources", "list", "--json"], cwd, env) and not captured
    status = ["sources", "schedule", "status"]
    reference, reference_calls = observe(legacy, status)
    result, captured = observe([native], status, invalid)
    assert result[0] == 0 and result == reference and captured == reference_calls, (reference, result)
    print(f"v1.7.14 {PIN} {sys.platform} public removal parity, exact target and scheduler calls, "
          "legacy and native registrations, absence, consent, redaction and adjacent routing")


def replay(root, repo, native, homebrew_python=None):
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
    missing_python = tools / "missing" / "python3"
    assert not missing_python.exists() and shutil.which("python3", path=str(tools)) is None
    python = Path(sys.executable)
    env = dict(PATH=str(tools), HOME=str(home), OAH_HOME=str(home / "oah"), COLUMNS="80",
               GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_ALLOW_PROTOCOL="",
               PYTHONPATH=str(release / "src"), PYTHONUTF8="1", PYTHONIOENCODING="utf-8",
               OPEN_AGENT_HARNESS_PYTHON=str(python), FIXTURE=str(root))
    checked([git, "init", "-q", "--template="], project, env)
    legacy = [str(python), "-B", "-m", "oah"]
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

    def native_status(configured):
        before = snapshot()
        result = checked([native, *status, "--json"], project,
                         dict(env, OPEN_AGENT_HARNESS_PYTHON=str(configured)))
        assert snapshot() == before, configured
        return json.loads(result)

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
        rendered = checked([str(python), "-B", "-c",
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

        foreign_program = "/bin/sh"
        loaded.write_text(loaded_text.replace(str(python), foreign_program))
        foreign = native_status(python)
        assert foreign["registration_state"] == "scheduled-different", foreign
        assert "program-differs" in foreign["reasons"], foreign

        if homebrew_python:
            actual = checked([homebrew_python, "-B", "-c", "import sys; print(sys.executable)"],
                             project, env).decode().strip()
            assert homebrew_python != actual and Path(homebrew_python).samefile(actual)
            legacy = [homebrew_python, "-B", "-m", "oah"]
            former_environment = env.copy()
            env["OPEN_AGENT_HARNESS_PYTHON"] = homebrew_python
            plist.unlink()
            checked([homebrew_python, "-B", "-c",
                     "from pathlib import Path\nfrom types import SimpleNamespace\n"
                     "from oah.toolkit.schedule import install_entry, plan_entry\n"
                     "def fake_launchctl(argv, *, timeout):\n"
                     "    assert Path(argv[0]).name == 'launchctl' and argv[1] == 'bootstrap', argv\n"
                     "    return SimpleNamespace(returncode=0, timed_out=False)\n"
                     "install_entry(plan_entry(project_root=Path.cwd(), home=Path.home(), "
                     "state_dir=Path.cwd()/'.git/oah', purpose='sources'), runner=fake_launchctl)"], project, env)
            registered = loaded_text.replace(str(python), actual)
            loaded.write_text(registered)
            alias = report("scheduled", "observed")
            assert alias["desired_digest"] == alias["effective_digest"]
            assert alias["effective"]["program"] == actual

            for before, after, difference in (
                ("86400 seconds", "3600 seconds", "triggers-differs"),
                (f"working directory = {project}", f"working directory = {home}", "working-directory-differs"),
                (f"\t\t{actual}\n", f"\t\t{homebrew_python}\n", "arguments-differs"),
                ("\truns = 3\n", "\tenvironment = {\n\t\tPYTHONHOME => /other\n\t}\n\truns = 3\n",
                 "environment-differs"),
            ):
                loaded.write_text(registered.replace(before, after))
                drift = native_status(homebrew_python)
                assert drift["registration_state"] == "scheduled-different", drift
                assert drift["reasons"] == [difference], drift
            loaded.write_text(registered)
            installed_plist = plist.read_bytes()
            plist.write_bytes(installed_plist.replace(b"<integer>86400</integer>", b"<integer>3600</integer>"))
            drift = native_status(homebrew_python)
            assert drift["registration_state"] == "scheduled-different", drift
            assert drift["reasons"] == ["plist-differs"], drift
            plist.write_bytes(installed_plist)

            loaded.write_text(loaded_text)
            write(plist, rendered)
            env = former_environment
            legacy = [str(python), "-B", "-m", "oah"]
            print(f"v1.7.14 Homebrew alias fixture: {homebrew_python} -> {actual}")

        loaded.write_text(loaded_text)
        wrapper = tools / "python3"
        wrapper.write_text('#!/bin/sh\n/bin/touch "$FIXTURE/wrapper-was-run"\n')
        wrapper.chmod(0o755)
        for configured in (missing_python, wrapper):
            unknown = native_status(configured)
            assert unknown["registration_state"] == "unverifiable", unknown
            assert unknown["missing_facts"] == ["compat-python-identity"], unknown
            assert unknown["reasons"] == ["missing:compat-python-identity"], unknown

        venv_programs = []
        for name in ("venv A", "venv B"):
            folder = root / name
            venv.create(folder, with_pip=False, symlinks=True)
            venv_programs.append(folder / "bin" / "python3")
        assert venv_programs[0].samefile(venv_programs[1])
        loaded.write_text(loaded_text.replace(str(python), str(venv_programs[1])))
        unknown = native_status(venv_programs[0])
        assert unknown["registration_state"] == "unverifiable", unknown
        assert unknown["reasons"] == ["missing:compat-python-identity"], unknown
        assert unknown["effective"]["program"] == str(venv_programs[1]), unknown
        loaded.write_text(loaded_text)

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

    for action in (("install",) if sys.platform == "darwin" else ("install", "remove")):
        result = run([native, *base, action, "--yes"], project,
                     dict(env, OPEN_AGENT_HARNESS_PYTHON=str(missing_python)))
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
    native = str(Path(sys.argv[1]).resolve(strict=True))
    if sys.platform in ("darwin", "win32"):
        with tempfile.TemporaryDirectory(prefix="sources-removal-oracle-") as directory:
            replay_removal(Path(directory).resolve(), Path.cwd(), native)
    if sys.platform in ("darwin", "linux"):
        with tempfile.TemporaryDirectory(prefix="sources-schedule-oracle-") as directory:
            replay(Path(directory).resolve(), Path.cwd(), native, os.environ.get("OAH_TEST_HOMEBREW_PYTHON"))
