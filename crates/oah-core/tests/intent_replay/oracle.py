from dataclasses import asdict
import json
from pathlib import Path
from random import Random
import sys
import unicodedata
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[4]
sys.path[:0] = [str(ROOT / "src"), str(ROOT)]

from oah import intent
from tests.test_intent import HEADINGS, ParseTest, packet, section


def public_inputs():
    inputs = []
    parse = intent.parse

    def capture(text):
        inputs.append(text)
        return parse(text)

    with patch.object(intent, "parse", capture):
        result = unittest.defaultTestLoader.loadTestsFromTestCase(ParseTest).run(unittest.TestResult())
    if not result.wasSuccessful():
        raise RuntimeError(f"Public ParseTest fixtures failed: {result.failures + result.errors}")
    return inputs


def boundary_inputs(scalars):
    canonical = section()
    for newline in ("\n", "\r\n", "\r"):
        yield packet().replace("\n", newline)
        yield canonical.rstrip("\n").replace("\n", newline)
    yield "\ufeff" + canonical
    yield "outside\r" + canonical + "after\r\n"
    yield f"\t{intent.BEGIN}\r{intent.END}\r{intent.BEGIN}\r{intent.END} \r"
    yield intent.BEGIN + intent.END

    whitespace_and_near_misses = [char for char in scalars if char.isspace()]
    whitespace_and_near_misses.extend("\u180e\u200b\u2060\ufeff")
    for char in whitespace_and_near_misses:
        yield char + canonical
        yield (section(status=f"{char}draft{char}# comment")
               .replace("## Intent\n", f"## Intent{char}\n")
               .replace("### Problem\n", f"### {char}Problem{char}\n"))
        yield section(acs=(f"-{char}AC1: first", "- AC2: second"))
        yield section(acs=(f"- AC1:{char}", "- AC1: first", "- AC1: repeat", "- AC10: last"))

    for size in (63, 64, 65):
        yield section(ident="A" * size)
    for digits in (20, 4299, 4300, 4301, 10000):
        for status in ("accepted", "done"):
            yield section(revision="9" * digits, status=status)
    for value in ("single 'quote", 'double "quote', "'both\"\\", "\U0001fae9\x00\u2028"):
        yield section(ident=value)

    overlapping = section(
        ident="bad 'id'", revision="01", status="done",
        header_extra=("Status: draft", "Unknown: a"),
        headings=(HEADINGS[1], HEADINGS[0], *HEADINGS[2:]),
        acs=("- AC2:", "- AC10: kept", "- AC10: repeated", "* invalid"),
    )
    yield overlapping.replace("Agents forget the goal.", "# stray 'heading'\n## second stray")
    yield section(status="draft", acs=("- AC10: first", "  - continuation", "- AC2: second"))


def seeded_inputs():
    random = Random(20261214)
    edits = ("", intent.BEGIN, " " + intent.BEGIN, intent.END, "\ufeff", "## Original intent",
             "# stray 'heading'", "### Success conditions", "Status: draft\t# later", "Status: done",
             "Revision: 01", "Intent-ID: \U0001fae9", "- AC1:", "+\u00a0invalid", "- AC2: text", "prose")
    for _ in range(512):
        lines = packet().split("\n")
        for _ in range(random.randint(1, 5)):
            index = random.randrange(len(lines))
            replacement = random.choice(edits)
            if random.randrange(2):
                lines[index] = replacement
            else:
                lines.insert(index, replacement)
        yield random.choice(("\n", "\r", "\r\n")).join(lines)


def observe(text):
    try:
        found = intent.parse(text)
    except intent.IntentInvalid as error:
        parsed = {"problems": [asdict(problem) for problem in error.problems], "message": str(error)}
    else:
        parsed = asdict(found)
        parsed["revision"] = str(found.revision)
        parsed["line"] = found.line()
    return {
        "parse": parsed,
        "normalized": intent.normalize_newlines(text),
        "digest": intent.digest_of(text),
    }


def main():
    limit = getattr(sys, "get_int_max_str_digits", lambda: None)()
    implementation = sys.implementation.name
    unicode_version = unicodedata.unidata_version
    profile = f"{implementation} {sys.version.split()[0]}, Unicode {unicode_version}, {limit} digits"
    if (implementation, sys.version_info[:2], unicode_version, limit) != ("cpython", (3, 14), "16.0.0", 4300):
        raise SystemExit(
            f"Out-of-profile Intent oracle ({profile}). Require CPython 3.14, Unicode 16.0.0, 4300 digits."
        )
    sys.stdout.buffer.write(profile.encode("ascii") + b"\n")

    # CR and LF delimit lines. The remaining scalars fit in a single quoted heading diagnostic.
    scalars = "".join(
        chr(code) for code in range(0x110000)
        if code not in (10, 13) and not 0xD800 <= code < 0xE000
    )
    assert len(scalars) == 1_112_062
    groups = (
        ("public", public_inputs()),
        ("boundary", boundary_inputs(scalars)),
        ("seeded", seeded_inputs()),
        ("unicode", (section(headings=(scalars, *HEADINGS[1:])),)),
    )
    for group, inputs in groups:
        for text in inputs:
            record = json.dumps((group, text, observe(text)), ensure_ascii=False)
            sys.stdout.buffer.write(record.encode("utf-8") + b"\n")


if __name__ == "__main__":
    main()
