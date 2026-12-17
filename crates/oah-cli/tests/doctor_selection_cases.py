import json

STAMP = "2026-01-02T14:03:00Z"


def write(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(data, encoding="utf-8", newline="\n")


def record(path, data):
    write(path, json.dumps(data) + "\n")


def model(name, efforts=("low", "medium", "high", "max"), *, listed=True):
    return dict(name=name, listed=listed, efforts=efforts)


def entry(*models):
    return dict(cli_version="fixture", source="fixture", checked_at=STAMP, models=models)


def model_cases(fixture):
    stored = fixture("stored-model")
    stored.tools()
    pool_config = '[engines.codex.tier_pools]\nlow = ["codex-current"]\n'
    stored.project(pool_config)
    catalog = stored.state / "models/catalog.json"
    report, _ = stored.compare("no stored catalog", 0)
    assert report["model_choices"] == report["model_notices"] == []
    write(catalog, "{")
    report, _ = stored.compare("catalog with invalid JSON", 0)
    assert report["model_choices"] == report["model_notices"] == []
    record(catalog, {"codex": entry(model("codex-extra", ("low",)))})
    report, _ = stored.compare("stored unpooled model and unavailable explicit pool", 0)
    assert [row["model"] for row in report["model_notices"]] == ["codex-extra"]
    assert report["model_choices"][0]["tiers"]["low"]["error"].startswith("OAH_MODEL_UNRESOLVED:")
    date_cases = [
        ("year-forward", "2025-12-31T23:30:00-02:00", "2026-01-01"),
        ("year-back", "2026-01-01T00:30:00+02:00", "2025-12-31"),
        ("day-forward", "2026-03-01T00:15:00+01:00", "2026-02-28"),
        ("fractional", "2026-03-01T00:15:00.125000Z", "2026-03-01"),
        ("unicode-separator", "2026-03-01한00:15:00Z", "2026-03-01"),
        ("naive", "2026-03-01T00:15:00", ""),
        ("invalid", "not-a-date", ""),
        ("trailing-garbage", "2026-03-01T00:15:00Zbad", ""),
        ("invalid-date", "2026-02-29T00:15:00Z", ""),
    ]
    record(catalog, {"codex": dict(cli_version="fixture", source="fixture", checked_at=STAMP,
                                  models=[model(name, ("low",)) for name, _, _ in date_cases])})
    for name, stamp, _ in date_cases:
        record(catalog, {"codex": dict(cli_version="fixture", source="fixture", checked_at=stamp,
                                      models=[model(name, ("low",))])})
        report, text = stored.compare(f"stored notice date {name}", 0)
        assert report["model_notices"] == [{"code": "OAH_MODEL_NEW_UNPOOLED", "engine": "codex",
            "model": name, "date": next(date for case, _, date in date_cases if case == name),
            "message": report["model_notices"][0]["message"]}]
        assert stamp not in json.dumps(report["model_notices"])
        assert f"OAH_MODEL_NEW_UNPOOLED: the codex CLI lists {name}" in text
        assert stamp not in text
    write(stored.cwd / ".oah/config.toml", pool_config + '[engines.codex.tiers.high]\nmodel = "codex-pinned"\n')
    record(catalog, {"codex": entry(model("codex-extra", ("low",)), model("codex-current", ("low",)))})
    report, _ = stored.compare("stored unpooled model, pool, pin and no usable scores", 0)
    assert [row["model"] for row in report["model_notices"]] == ["codex-extra"]
    assert report["model_choices"][0]["tiers"]["low"] == {"model": "codex-current", "source": "pool"}
    assert report["model_choices"][0]["tiers"]["high"] == {"model": "codex-pinned", "source": "pin"}

    scored = fixture("scored-model")
    scored.tools()
    scored.project('[models]\nprofile = "efficient"\n[engines.codex.effort_caps]\n"gpt-6.1-sol" = "medium"\n')
    directory = scored.state / "models"
    catalog = directory / "catalog.json"
    claude = entry(model("haiku"), model("sonnet"), model("opus"), model("fable"), model("secret", listed=False))
    codex = entry(model("gpt-6-sol"), model("gpt-6.1-sol"), model("gpt-6.1-terra"),
                  model("gpt-6-luna"), model("gpt-6-astra"), model("codex-unknown"))
    record(catalog, {"claude": claude, "codex": codex})
    report, _ = scored.compare("both engines scored from the packaged snapshot", 0)
    assert [row["engine"] for row in report["model_choices"]] == ["claude", "codex"]
    assert all(row["tiers"]["low"]["source"] == "scored" for row in report["model_choices"])
    assert report["model_choices"][1]["left_out"]["gpt-6-sol"] == "superseded"
    assert "cap-below-floor" in report["model_choices"][1]["left_out"]["gpt-6.1-sol"]
    packaged_codex = report["model_choices"][1]["scores"]["models"]

    aa = directory / "benchmarks-aa.json"
    epoch = directory / "benchmarks-epoch.json"
    write(aa, "{")
    write(epoch, "[]")
    report, _ = scored.compare("invalid score data reported once across both engines", 0)
    first, second = report["model_choices"]
    assert len(first["notices"]) == 2 and second["notices"] == []
    assert first["scores"]["source"] == second["scores"]["source"] == "Epoch AI"
    credit_url = "https://epoch.ai/benchmarks/use-this-data"
    packaged = scored.pinned_python("from oah.scoring import bundled; import json; print(json.dumps(bundled()))")
    epoch_data = json.loads(packaged)
    epoch_data.update(date=STAMP[:10], fetched_at=STAMP, source_url="https://epoch.ai/data/benchmarks.csv",
                      credit="Epoch AI, 'Capabilities & benchmarking'. Published online at epoch.ai. Retrieved from "
                             f"'{credit_url}'. Accessed 2 Jan 2026.")
    epoch_data["scores"]["gpt-6.1-terra"] = dict.fromkeys(epoch_data["scores"]["gpt-6.1-terra"], 0.05)
    record(epoch, epoch_data)
    aa_url = "https://artificialanalysis.ai/"
    record(aa, dict(schema=1, source="Artificial Analysis", url=aa_url, date=STAMP[:10],
                    credit=f"Artificial Analysis, {aa_url}", min_tasks=1, fetched_at=STAMP,
                    source_url=aa_url + "api/v2/data/llms/models",
                    scores={name: {"Coding Index": value} for name, value in (
                        ("claude-haiku-5", 0.1), ("claude-sonnet-5", 0.4),
                        ("claude-opus-5", 0.2), ("claude-fable-5", 0.8),
                        ("gpt-6.1-sol", 0.6),
                    )}))
    report, _ = scored.compare("stored AA covers Claude and stored Epoch covers Codex", 0)
    first, second = report["model_choices"]
    assert [row["scores"]["source"] for row in (first, second)] == ["Artificial Analysis", "Epoch AI"]
    assert all(row["scores"]["fetched_at"] == STAMP for row in (first, second))
    assert second["scores"]["models"] != packaged_codex
    write(scored.cwd / ".oah/config.toml", "[models]\nfetch_scores = false\n")
    report, _ = scored.compare("fetch_scores false selects packaged scores despite valid stored data", 0)
    assert all("fetched_at" not in row["scores"] for row in report["model_choices"])
    damaged = entry(dict(name="gpt-6-sol", listed=True, efforts=None))
    record(catalog, {"claude": claude, "codex": damaged})
    report, _ = scored.compare("malformed catalog entry suppresses both model-choice rows", 0)
    assert report["model_choices"] == report["model_notices"] == []
    write(scored.cwd / ".oah/config.toml", '[stages]\nreview = "cursor"\n')
    report, _ = scored.compare("invalid source stage owner is a model configuration error", 0)
    assert report["model_notices_error"] == "ConfigError"


def agent_cases(fixture):
    tier_files = fixture("tier-files")
    tier_files.tools()
    tier_files.project('[engines.claude.tiers.low]\nmodel = "claude-new"\n')
    agents = tier_files.cwd / ".claude/agents"
    render = tier_files.pinned_python(
        "from oah.init import agent_text; import json; "
        "print(json.dumps([agent_text('low', 'claude-old', 'low').decode()]))"
    )
    previous, = json.loads(render)
    write(agents / "oah-low.md", previous)
    write(agents / "oah-medium.md", "Manually edited fixture\n")
    report, _ = tier_files.compare("stale and edited generated files with no catalog", 0)
    expected = [
        (".claude/agents/oah-low.md", "OAH_AGENT_FILE_STALE"),
        (".claude/agents/oah-medium.md", "OAH_AGENT_FILE_EDITED"),
    ]
    assert [(row["file"], row["code"]) for row in report["agent_notices"]] == expected
    write(agents / "oah-high.md", tier_files.pinned_python(
        "from oah.init import tier_agents; from oah.call import ENGINE_DEFAULTS; import sys; "
        "sys.stdout.buffer.write(tier_agents(ENGINE_DEFAULTS).files['.claude/agents/oah-high.md'])"
    ).replace("\n", "\r\n"))
    report, _ = tier_files.compare("stale, edited and current generated files with no catalog", 0)
    assert [(row["file"], row["code"]) for row in report["agent_notices"]] == expected
    installed = {"hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": "oah hook session-start"}]}]}}
    for name in ("settings.json", "settings.local.json"):
        settings = tier_files.cwd / ".claude" / name
        record(settings, installed)
        report, _ = tier_files.compare(f"installed SessionStart hook in {name} suppresses only stale", 0)
        assert [row["code"] for row in report["agent_notices"]] == ["OAH_AGENT_FILE_EDITED"]
        settings.unlink()

    write(tier_files.cwd / ".oah/config.toml", "")
    record(tier_files.state / "models/catalog.json", {"claude": entry(model("haiku"), model("opus"))})
    selected = tier_files.pinned_python(
        "from pathlib import Path; from oah.init import tier_agents; from oah.call import ENGINE_DEFAULTS; import sys; "
        "sys.stdout.buffer.write(tier_agents(ENGINE_DEFAULTS, state_dir=Path('.git/oah'))"
        ".files['.claude/agents/oah-high.md'])"
    )
    write(agents / "oah-high.md", selected)
    (agents / "oah-low.md").unlink()
    (agents / "oah-medium.md").unlink()
    report, _ = tier_files.compare("current generated file selected using the stored Claude catalog", 0)
    assert "agent_notices" not in report
    older = "".join(line for line in selected.splitlines(keepends=True)
                    if not line.startswith("- A brief that starts with the native subagent line"))
    write(agents / "oah-high.md", older)
    report, _ = tier_files.compare("prior generated template is stale rather than edited", 0)
    assert [row["code"] for row in report["agent_notices"]] == ["OAH_AGENT_FILE_STALE"]


def selection_cases(fixture):
    model_cases(fixture)
    agent_cases(fixture)
