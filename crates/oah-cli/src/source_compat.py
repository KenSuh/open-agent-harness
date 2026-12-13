"""Embedded by the Rust CLI. Check and call the installed entry point in one isolated interpreter."""
import os
import sys

expected = sys.argv.pop(1)
sys.argv[0] = sys.executable
try:
    if sys.version_info < (3, 11):
        raise ImportError
    import oah

    if oah.__version__ != expected:
        raise ImportError
    from oah.cli import main

    if not callable(main):
        raise ImportError
except Exception:
    print(f"OAH_SOURCE_PYTHON_INVALID: expected Python 3.11+ with oah {expected} and oah.cli:main", file=sys.stderr)
    raise SystemExit(69) from None

# Startup has fixed sys.path and the bytecode cache location. Restore these only for the command and its children.
empty_windows_settings: list[str] = []
for name in ("PYTHONHOME", "PYTHONPATH", "PYTHONPLATLIBDIR", "PYTHONPYCACHEPREFIX", "PYTHONSAFEPATH"):
    original = os.environ.pop("_OAH_SOURCE_" + name, None)
    if original is None:
        os.environ.pop(name, None)
    else:
        os.environ[name] = original
        if os.name == "nt" and not original:
            empty_windows_settings.append(name)

if empty_windows_settings:
    from ctypes import WinDLL, wintypes

    # Windows' C runtime deletes empty settings. The Win32 environment can pass them on.
    set_environment = WinDLL("kernel32").SetEnvironmentVariableW
    set_environment.argtypes = (wintypes.LPCWSTR, wintypes.LPCWSTR)
    set_environment.restype = wintypes.BOOL
    for name in empty_windows_settings:
        if not set_environment(name, ""):
            print("OAH_SOURCE_PYTHON_INVALID: could not restore the Python environment", file=sys.stderr)
            raise SystemExit(69)

# A worker may legitimately launch another oah through PATH.
os.environ.pop("_OAH_PYTHON_HANDOFF", None)
raise SystemExit(main())
