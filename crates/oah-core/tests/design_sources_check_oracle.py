import datetime as dt
import io
import json
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
from collections.abc import Callable, Mapping
from unittest.mock import patch


REFERENCE = "a02ace8a61a86562eced2d32a093739584f47150"
START = dt.datetime(2026, 1, 1, tzinfo=dt.timezone.utc)


def inventory(root):
    return {path.relative_to(root).as_posix(): path.read_bytes().decode()
            for path in sorted(root.rglob("*")) if path.is_file()}


def run():
    from oah.design.sources.adapters import TransportRefused
    from oah.design.sources.check import Sources, queue
    from oah.design.sources.model import Observation, SourceError, build_spec
    from oah.design.sources.state import StateProblem

    def replay(root, scenario, operations, *, settings=None,
               seed: Callable[[Sources], Mapping[str, object]] | None = None):
        state_dir = root / scenario
        clock = [0, 0]
        hour = 0

        def monotonic():
            tick, step = clock
            clock[0] += step
            return tick

        sources = Sources(state_dir, repo_root=root, settings=settings, now=lambda: START + dt.timedelta(hours=hour),
                          clock=monotonic)
        entries: dict[str, dict[str, object]] = {"bad": {}}
        registry = {"version": 1, "kind": "oah-sources-registry", "sources": entries}
        for index, key in enumerate(("a", "b", "c"), 1):
            spec = build_spec(url=f"https://example.com/{key}", source_id=key)
            entries[key] = dict(spec.to_json(), registration=str(index) * 32,
                                registered_at=START.isoformat())
        sources.state.write_json("registry.json", registry)
        baseline = sources.state.put_record("snapshots", {
            "version": 1, "kind": "oah-source-snapshot", "spec": entries["a"],
            "content_key": "sha256:" + "1" * 64, "files": [], "observed": {},
            "notices": [], "problems": [], "verified": True,
        })
        other = sources.state.put_record("snapshots", {
            "version": 1, "kind": "oah-source-snapshot", "spec": entries["a"],
            "content_key": "sha256:" + "2" * 64, "files": [], "observed": {},
            "notices": [], "problems": [], "verified": False,
        })
        selection = sources.state.put_record("selections", {"synthetic": True})
        state = state_dir / "sources"
        if seed is not None:
            sources.state.write_json("schedule.json", seed(sources))
        initial = inventory(state)
        results = []
        for operation in operations:
            hour = operation.get("hour", hour)
            clock[:] = [0, 0]
            seen = []
            if operation.get("registry_change"):
                entries.pop("b")
                entries["c"]["registration"] = "e" * 32
                extra = build_spec(url="https://example.com/d", source_id="d")
                entries["d"] = dict(extra.to_json(), registration="d" * 32, registered_at=START.isoformat())
                operation["write"] = {"registry.json": json.dumps(registry, indent=2, sort_keys=True) + "\n"}
            for name, data in operation.get("write", {}).items():
                (state / name).write_text(data, encoding="utf-8", newline="\n")

            def dispatch(plan, spec):
                seen.append(spec.id)
                effect = plan.get("effect")
                if effect == "nested":
                    with patch.object(sources.observer, "observe",
                                      side_effect=lambda inner, *_args, **_kw: dispatch(SNAPSHOT, inner)):
                        sources.check_one(sources.spec(plan["inner"]))
                elif effect == "replace-registration":
                    with sources.state.lock():
                        entries[spec.id]["registration"] = "f" * 32
                        sources.state.write_json("registry.json", registry)
                elif effect == "corrupt-registry":
                    with sources.state.lock():
                        sources.state.write_json("registry.json", {"version": 2})
                elif effect == "corrupt-head":
                    sources.state.write_json(f"heads/{spec.id}.json", {})
                elif effect == "block-observation-store":
                    (state / "observations").write_bytes(b"occupied")
                elif effect == "scheduled-busy":
                    before = inventory(state)
                    assert sources.scheduled().outcome == "busy"
                    assert before == inventory(state)
                clock[0] += plan.get("elapsed", 0)
                clock[1] = plan.get("clock_step", clock[1])

                kind = plan["kind"]
                if kind == "exception":
                    raise OSError("synthetic private collector detail")
                if kind == "refused":
                    raise TransportRefused("transport refused synthetic observation")
                retry = plan.get("retry")
                return Observation(kind, snapshot=(other if plan.get("other") else baseline)
                                   if kind == "snapshot" else None,
                                   verified=plan.get("verified", False), problems=tuple(plan.get("problems", [])),
                                   seen=plan.get("seen"), code=plan.get("code"), http=plan.get("http"),
                                   selection=selection if plan.get("select") else None,
                                   retry_after=None if retry is None else START + dt.timedelta(hours=retry))

            plan = operation.get("observe", SNAPSHOT)

            def fault(point):
                if operation.get("interrupt") == point:
                    raise KeyboardInterrupt("synthetic interruption")

            with patch.object(sources.observer, "observe",
                              side_effect=lambda spec, *_args, **_kw: dispatch(plan, spec)):
                try:
                    if "scheduled" in operation:
                        outcome = sources.scheduled(budget=operation.get("budget", queue.RUN_BUDGET),
                                                    scheduled=operation["scheduled"], fault=fault).to_json()
                    elif "one" in operation:
                        outcome = sources.check_one(sources.spec(operation["one"]),
                                                    skip_fresh=operation.get("skip_fresh", False),
                                                    deadline=operation.get("budget")).to_json()
                    else:
                        batch = sources.check(operation.get("ids"), deadline_seconds=operation.get("budget"),
                                              max_sources=operation.get("max_sources"),
                                              skip_fresh=operation.get("skip_fresh", False))
                        outcome = [item.to_json() for item in batch]
                except (TransportRefused, SourceError) as error:
                    outcome = {"error": str(error),
                               "refused": isinstance(error, TransportRefused)
                               or (isinstance(error, SourceError) and error.code == "OAH_SOURCES_NOT_FOUND")}
                except StateProblem as error:
                    outcome = {"error": str(error), "refused": False}
                except KeyboardInterrupt as error:
                    outcome = {"interrupted": str(error)}
            results.append({"outcome": outcome, "seen": seen, "files": inventory(state)})
        print(json.dumps(dict(name=scenario, initial=initial, baseline=baseline, other=other, selection=selection,
                              operations=operations, results=results, settings=settings or {})))

    SNAPSHOT = {"kind": "snapshot", "verified": True, "seen": "a" * 64}
    REFETCH = {"kind": "unchanged", "http": 304}
    FAILURE = {"kind": "failed", "code": "http-error", "http": 503}

    with tempfile.TemporaryDirectory(prefix="oah-source-turn-fixtures-") as directory:
        root = Path(directory)
        if sys.argv[1:] == ["scheduled"]:
            def rotated_queue(_sources):
                seeded = queue.empty()
                seeded["scan"]["last_attempted"] = "a"
                seeded["scan"]["last_complete_scan_at"] = (START + dt.timedelta(hours=8)).isoformat()
                seeded["retained_extension"] = {"opaque": ["기록"]}
                return seeded

            replay(root, "fair-cycle", [
                {"scheduled": True, "budget": 0},
                {"scheduled": True, "budget": 5, "observe": dict(FAILURE, elapsed=5, effect="scheduled-busy")},
                {"scheduled": False, "registry_change": True, "hour": 1},
                {"scheduled": True, "hour": 1},
                {"scheduled": True, "hour": 0},
                {"scheduled": True, "hour": 1},
                {"scheduled": True, "hour": 25},
            ], seed=rotated_queue, settings={"check_interval_hours": 1})
            replay(root, "retry-cycle", [
                {"scheduled": True, "observe": {"kind": "failed", "code": "rate-limited", "retry": 3, "http": 429}},
                {"scheduled": True, "hour": 1},
                {"scheduled": True, "hour": 3},
            ], settings={"check_interval_hours": 1})

            def retry_queue(sources):
                seeded = queue.empty()
                queue.start_cycle(seeded, sources.registry()[0].sources, START)
                pending = seeded["scan"]["cycle"]["pending"]
                pending[0]["not_before"] = (START + dt.timedelta(hours=4)).isoformat()
                pending[1]["not_before"] = (START + dt.timedelta(hours=2)).isoformat()
                return seeded

            replay(root, "pending-retry", [
                {"scheduled": True, "budget": 0},
                {"scheduled": True},
            ], seed=retry_queue)
            replay(root, "in-flight-expiry", [
                {"scheduled": True, "budget": 3480, "observe": {"kind": "refused"}},
                {"scheduled": True, "hour": -1},
                {"scheduled": True, "hour": 0},
                {"scheduled": True, "hour": 1},
            ])
            replay(root, "committed-turn-interruption", [
                {"scheduled": True, "budget": 3480, "interrupt": "after-source"},
                {"scheduled": True},
                {"scheduled": True, "hour": 1},
            ])
            replay(root, "corrupt", [
                {"scheduled": True, "write": {"schedule.json": '{"version": 1, "kind": "oah-sources-schedule", "scan": {}}\n'}},
                {"scheduled": True, "write": {"schedule.json": '{"version": 1, "version": 1}\n'}},
                {"scheduled": True, "write": {"schedule.json": "null\n"}},
            ])
            replay(root, "disabled", [
                {"scheduled": True},
                {"scheduled": False, "hour": 3},
                {"scheduled": True, "write": {"schedule.json": "{}\n"}},
            ], settings={"auto_check": False})
            return
        replay(root, "continuity", [
            {"one": "a"}, {"one": "a", "hour": 1}, {"one": "a", "hour": 2, "observe": REFETCH},
            {"one": "a", "hour": 3, "skip_fresh": True}, {"one": "a", "hour": 27, "skip_fresh": True},
            {"one": "a", "hour": 28, "observe": FAILURE},
            {"one": "a", "hour": 29, "observe": FAILURE},
            {"one": "a", "hour": 30, "observe": REFETCH},
            {"one": "a", "hour": 31, "observe": {"kind": "snapshot", "other": True}},
            {"one": "a", "hour": 32, "observe": {"kind": "snapshot", "other": True,
                                                "problems": ["tag-moved", "invalid-code"]}},
            {"one": "a", "hour": 33, "observe": {"kind": "blocked", "problems": ["invalid-code"]}},
        ])
        replay(root, "budgets", [
            {"one": "c"}, {"one": "a", "hour": 1},
            {"hour": 10, "max_sources": 1}, {"hour": 11, "max_sources": 1, "skip_fresh": True},
            {"ids": ["c", "a", "c", "bad"], "budget": 0},
            {"ids": ["c", "a", "b"], "hour": 12, "budget": 3,
             "observe": dict(SNAPSHOT, elapsed=3)},
            {"ids": ["b", "missing"]}, {"ids": ["bad", "a"], "max_sources": 0},
        ])
        replay(root, "retry", [
            {"one": "a", "observe": {"kind": "failed", "code": "rate-limited",
                                     "retry": 500, "http": 429}},
            {"one": "a", "hour": 1}, {"one": "a", "hour": 2, "skip_fresh": True},
            {"one": "a", "hour": 168},
        ])
        replay(root, "concurrent", [
            {"one": "a", "observe": dict(SNAPSHOT, effect="nested", inner="a")},
            {"ids": ["b", "c"], "skip_fresh": True,
             "observe": dict(SNAPSHOT, effect="nested", inner="c")},
            {"one": "a", "observe": dict(SNAPSHOT, effect="replace-registration")},
            {"one": "a", "hour": 1},
        ])
        replay(root, "late-confirmation", [
            {"one": "a", "budget": 2, "observe": dict(SNAPSHOT, clock_step=2, select=True)},
            {"one": "a", "hour": 1},
        ])
        replay(root, "refusal-and-faults", [
            {"ids": ["a", "b"], "observe": {"kind": "refused"}},
            {"one": "a", "observe": REFETCH},
            {"ids": ["a", "b"], "observe": {"kind": "exception"}},
            {"one": "b", "observe": dict(SNAPSHOT, effect="block-observation-store")},
            {"ids": ["a", "c"], "observe": dict(FAILURE, effect="corrupt-head")},
            {"ids": ["a", "c"], "max_sources": 1},
            {"ids": ["a", "b"], "observe": dict(FAILURE, effect="corrupt-registry")},
        ])


if __name__ == "__main__":
    repo = Path(__file__).resolve().parents[3]
    archive = subprocess.check_output(
        ["git", "-c", "core.autocrlf=false", "-c", "core.eol=lf",
         "archive", REFERENCE, "src/oah"], cwd=repo,
    )
    with tempfile.TemporaryDirectory(prefix="oah-source-turn-reference-") as release:
        with tarfile.open(fileobj=io.BytesIO(archive)) as files:
            files.extractall(release, filter="data")
        sys.path.insert(0, str(Path(release) / "src"))
        run()
