from contextlib import redirect_stdout
from datetime import datetime
import io
import json
from pathlib import Path
import sys


def main():
    checkout, state, case, stamp, catalog_text = sys.argv[1:]
    sys.path.insert(0, str(Path(checkout) / "src"))
    from oah import __version__
    from oah.skills_cli import _report_scheduled
    from oah.toolkit.catalog import Bundled, Catalog, Mcp
    from oah.toolkit import update

    assert __version__ == "1.7.14"
    state = Path(state)
    fixture = json.loads(catalog_text)
    catalog = Catalog(
        tuple(Bundled(**row, kind="skill", notice_paths=(), purpose="fixture", official_install="fixture")
              for row in fixture["bundled"]),
        (),
        mcp=tuple(Mcp(**row, purpose="fixture") for row in fixture["mcp"]),
    )
    assert all(Path(entry.repository).is_absolute() for entry in catalog.bundled)
    toolkit = state / "toolkit"
    item = update.cache_dir(state) / "fixture"

    def registry(package):
        assert package == "@fixture/tool"
        if case == "destination-race":
            (item / "SKILL.md").write_text("Concurrent edit.\n", encoding="utf-8")
        if case == "state-race":
            (toolkit / update.STATE_FILE).write_text(
                '{"last_check":"2026-10-31T12:00:00Z","why":"another check"}', encoding="utf-8"
            )
        return "1.1.0"

    update.LOCK_TIMEOUT = 0.01
    settings = update.DEFAULTS | {"auto_update": case != "disabled"}
    now = datetime.fromisoformat(stamp)
    gitleaks = update.find_gitleaks()
    notice = None
    check = case in ("check", "scanner-blocked")
    if check or case in ("advance", "license-changed", "destination-race", "fetch-failed", "current"):
        status = "check" if check else "manual"
        results = update.refresh_cache(
            catalog=catalog, state_dir=state, bundle_dir=None, settings=settings, now=now,
            registry=registry, gitleaks=gitleaks, check_only=check, why="update",
        )
    else:
        status, results = update.scheduled_update(
            catalog=catalog, state_dir=state, bundle_dir=None, settings=settings, now=now,
            registry=registry, gitleaks=gitleaks,
        )
        output = io.StringIO()
        with redirect_stdout(output):
            _report_scheduled(status, results)
        notice = output.getvalue().removesuffix("\n") or None

    def read(path, convert=lambda text: text):
        return convert(path.read_text(encoding="utf-8")) if path.is_file() else None

    print(json.dumps({
        "status": status, "results": [result.to_json() for result in results], "notice": notice,
        "state": read(toolkit / update.STATE_FILE, json.loads),
        "log": read(toolkit / update.LOG_FILE, lambda text: list(map(json.loads, text.splitlines()))) or [],
        "skill": read(item / "SKILL.md"),
        "manifest": read(item / "UPSTREAM.json", json.loads),
    }))


if __name__ == "__main__":
    main()
