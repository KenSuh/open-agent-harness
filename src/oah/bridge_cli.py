from __future__ import annotations

import argparse
import json
import os
import pathlib
import shutil
import signal
import subprocess
import sys
from typing import Sequence

COMMANDS = ("bridge",)
MACOS_SETUP_STEPS = (
    "1. Enable remote debugging in chrome://inspect/#remote-debugging.",
    "2. In System Settings > Privacy & Security > Files & Folders, grant Google Chrome access to the host app. "
    "If the host is not listed, use Full Disk Access. Restart the host if needed.",
    '   open "x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders"',
    "3. Use a verified session or run oah bridge workers allow in the project, then oah bridge run agy.",
    "4. Request Chrome access from OAH Desktop and choose Allow for OAH in Chrome. "
    "Confirm with oah bridge setup --status --json and bridge_status in the agent.",
)


def register(commands: argparse._SubParsersAction[argparse.ArgumentParser]) -> None:
    commands.add_parser("bridge", help="manage Gemini Bridge with the OAH Desktop CLI")


def run(args: argparse.Namespace) -> int:
    return forward(())


def native_cli() -> pathlib.Path:
    home = pathlib.Path(os.environ.get("OAH_HOME") or pathlib.Path.home() / ".oah")
    return home.absolute() / "bin" / ("oah.exe" if os.name == "nt" else "oah")


def _same_file(first: str | pathlib.Path, second: pathlib.Path) -> bool:
    try:
        return pathlib.Path(first).samefile(second)
    except OSError:
        return False


def forward(args: Sequence[str]) -> int:
    native = native_cli()
    if not native.is_file() or _same_file(sys.argv[0], native):
        print("OAH_BRIDGE_CLI_MISSING: Open OAH Desktop once to install its bundled Bridge CLI "
              f"at {native}, then retry oah bridge.", file=sys.stderr)
        return 1
    argv = (str(native), "bridge", *args)
    try:
        if os.name == "nt":
            with subprocess.Popen(argv) as child:
                previous_handler = signal.signal(signal.SIGINT, signal.SIG_IGN)
                try:
                    return child.wait()
                finally:
                    signal.signal(signal.SIGINT, previous_handler)
        os.execv(argv[0], argv)
    except OSError as error:
        print(f"OAH_BRIDGE_CLI_UNAVAILABLE: OAH could not run its Desktop CLI: {error}", file=sys.stderr)
    return 1


def diagnostics() -> dict[str, str | dict[str, str]] | None:
    native = native_cli()
    if not native.is_file() or _same_file(sys.argv[0], native):
        return None
    selected = shutil.which("oah")
    report: dict[str, str | dict[str, str]] = {"native_cli": str(native)}
    if selected and not _same_file(selected, native):
        report["warning"] = (f"PATH resolves oah to {selected}; Desktop Bridge uses {native}. "
                             "The source CLI forwards oah bridge commands to the Desktop CLI.")
    if not (native.parent.parent / "gemini-bridge.json").is_file():
        return report if "warning" in report else None
    try:
        result = subprocess.run((str(native), "bridge", "setup", "--status", "--json"),
                                capture_output=True, text=True, encoding="utf-8",
                                timeout=6, check=True)
        status = json.loads(result.stdout)
        if isinstance(status, dict) and isinstance(status.get("phase"), str) and status["phase"] != "off":
            report["chrome"] = {key: value for key, value in status.items()
                                if key in {"phase", "guidance", "settings_command"} and isinstance(value, str)}
    except (OSError, UnicodeError, ValueError, subprocess.SubprocessError):
        report["setup_check"] = "Run oah bridge setup --status --json to check Chrome."
    return report if len(report) > 1 else None
