# 문서 검사 — 문제 해결 문서의 OAH_* 코드가 Rust 소스(crates/)에 실제로 있는지, 고정 effort 상한 주장·깨진 링크·한국어 쌍·콜론 종결이 없는지, README 언어 전환 줄·앵커·배너 SVG 규칙을 본다.
from __future__ import annotations

from html.parser import HTMLParser
import pathlib
import re
import shutil
import tomllib
import unittest
import xml.etree.ElementTree as ET
from typing import Final
from unittest.mock import patch

from tests.helpers import make_tmp_dir

REPO = pathlib.Path(__file__).resolve().parent.parent
SRC = REPO / "crates"
__version__ = tomllib.loads((REPO / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]
NATIVE_SCRATCH = REPO / "crates" / "oah-core" / "src" / "fsx" / "scratch.rs"
PAGES = ("concepts", "troubleshooting", "upgrade", "keys", "how-it-works", "commands")
EXAMPLE = REPO / "examples" / "hello-oah"
CODE = re.compile(r"\bOAH_[A-Z0-9]+(?:_[A-Z0-9]+)*\b")
INSTALLER_FILENAME = re.compile(r"\bOAH_[0-9]+\.[0-9]+\.[0-9]+_(?:aarch64\.dmg|x64-setup\.exe|amd64\.AppImage)\b")
# Environment variables and code prefixes that docs may name; they are not diagnostics.
NOT_DIAGNOSTICS = {"OAH_STATE_DIR", "OAH_WORKER", "OAH_RUN_ID", "OAH_TASK", "OAH_UNLAZY_DIR", "OAH_NODE"}
STALE_EFFORT_CLAIM = re.compile(
    r"max(?:imum)?\s+(?:effort\s+)?is\s+(?:rejected|refused|not\s+(?:allowed|supported|permitted))"
    r"|no\s+fixed\s+(?:effort\s+)?cap"
    r"|effort\s+(?:is\s+)?capped\s+at\s+xhigh|caps?\s+(?:the\s+)?effort\s+at\s+xhigh"
    r"|highest\s+(?:allowed\s+)?effort\s+is\s+xhigh"
    r"|xhigh\s+is\s+the\s+(?:highest|top|maximum)",
    re.IGNORECASE)
# Historical codes still documented in guides/troubleshooting after the Pure Rust transition
# and v1.9.1 retirement of Jev difficulty tiering in favor of the pure Rust local router.
RETIRED_CODES: Final[set[str]] = {
    "OAH_CAPABILITY_RECEIVING_FAILED",
    "OAH_DESIGN_APPLIED",
    "OAH_LAND_CHECKS_REQUIRED",
    "OAH_LAND_CI_FAILED",
    "OAH_LAND_CI_PENDING",
    "OAH_LAND_DESIGN_NOT_CURRENT",
    "OAH_LAND_GATES_DEFERRED",
    "OAH_LAND_IMPACT_STALE",
    "OAH_LAND_LANDED_WITH_CI_EXCEPTION",
    "OAH_LAND_LEASE_OPEN",
    "OAH_LAND_POLICY_LOOSENED",
    "OAH_LAND_REVIEW_REQUIRED",
    "OAH_LAND_SCAN_REQUIRED",
    "OAH_RERANK_SCOPE_WIDENED",
    "OAH_RERANK_SECRET",
    "OAH_REVIEW_ATTEMPTS_EXHAUSTED",
    "OAH_REVIEW_DIRTY_TREE",
    "OAH_REVIEW_VERSION_MISMATCH",
    "OAH_SKILL_DISCOVERY",
    "OAH_SKILL_DISCOVERY_FAILED",
    "OAH_SKILL_HOST_UNSUPPORTED",
    "OAH_SKILL_RECEIVING_FAILED",
    "OAH_SKILL_UNMANAGED_RUN",
    "OAH_STAGE_ENGINE_MISMATCH",
}
LINK = re.compile(r"\]\(([^)\s]+)\)")
HANGUL_COLON = re.compile(r"[가-힣][)\]`*]*:\s*$")
# Match only the fixed four-exclusion condition; conclusions elsewhere require review.
MANAGED_CONDITION: Final = re.compile(
    r"\b(?:with\s+no|without)\s+managed\s+delivery,\s*discovery,\s*capability\s+inputs\s+or\s+"
    r"permitted,?\s*configured\s+task\s+advice\b"
    r"|관리\s*전달[·,\s]+탐색[·,\s]+능력\s*입력[·,\s]+허용되고\s*설정된\s*작업\s*조언이?\s*(?:모두\s*)?없으면",
    re.IGNORECASE)
MANAGED_RULES: Final = (
    ("docs/skills-and-capabilities.md", "### Ordinary work and managed admission", "ordinary-work-and-managed-admission",
     (("README.md", "## New in v0.4.0"), ("docs/upgrade.md", "## 7. From 0.3.0 to 0.4.0"),
      ("docs/troubleshooting.md", "## Design coverage, skills and capabilities"))),
    ("docs/ko/skills-and-capabilities.md", "### 일반 작업과 관리 입장", "일반-작업과-관리-입장",
     (("README.ko.md", "## v0.4.0의 새 기능"), ("docs/ko/upgrade.md", "## 7. 0.3.0에서 0.4.0으로"),
      ("docs/ko/troubleshooting.md", "## 설계 coverage, 스킬, 능력"))),
)


def read(path: pathlib.Path) -> str:
    return path.read_text(encoding="utf-8")


def codes_in(text: str) -> set[str]:
    declared_scratch_selectors = re.findall(
        r'^pub\(crate\) const OVERRIDE: &str = "(OAH_[A-Z0-9]+(?:_[A-Z0-9]+)*)";$',
        read(NATIVE_SCRATCH), re.MULTILINE,
    )
    tokens = set(CODE.findall(INSTALLER_FILENAME.sub(" ", text)))
    return tokens - NOT_DIAGNOSTICS - set(declared_scratch_selectors)


_SOURCE_CODES_CACHE: dict[pathlib.Path, set[str]] = {}


def source_codes(src_root: pathlib.Path) -> set[str]:
    if src_root == SRC and SRC in _SOURCE_CODES_CACHE:
        return _SOURCE_CODES_CACHE[SRC]
    found: set[str] = set()
    for path in sorted(src_root.rglob("*.rs")):
        found.update(CODE.findall(read(path)))
    if src_root == SRC:
        _SOURCE_CODES_CACHE[SRC] = found
    return found


def missing_codes(doc_text: str, src_root: pathlib.Path) -> list[str]:
    """The OAH_* codes named in doc_text that no Rust file under src_root contains."""
    return sorted(codes_in(doc_text) - source_codes(src_root))


def lane_docs() -> list[pathlib.Path]:
    pages = [REPO / "docs" / f"{page}.md" for page in PAGES] + [REPO / "docs" / "ko" / f"{page}.md" for page in PAGES]
    return [REPO / "README.md", REPO / "README.ko.md", *pages, EXAMPLE / "README.md", EXAMPLE / "README.ko.md"]


def all_docs() -> list[pathlib.Path]:
    docs = [REPO / "README.md", REPO / "README.ko.md", REPO / "CONTRIBUTING.md", *sorted((REPO / "docs").rglob("*.md")),
            *sorted((REPO / "examples").rglob("*.md"))]
    return [path for path in docs if path.exists() and path.name != "PLAN.md" and "superpowers" not in path.parts]


def prose_lines(text: str):
    """Lines outside fenced code blocks, with their line numbers."""
    fenced = False
    for number, line in enumerate(text.splitlines(), 1):
        if line.lstrip().startswith("```"):
            fenced = not fenced
            continue
        if not fenced:
            yield number, line


def managed_conditions(text: str) -> list[str]:
    prose = "\n".join(line for _, line in prose_lines(text))
    prose = re.sub(r"\[([^\]]+)\]\([^)]+\)", r"\1", prose)
    prose = prose.replace("**", "").replace("__", "")
    return MANAGED_CONDITION.findall(prose)


def split_section(text: str, heading: str) -> tuple[str, str]:
    """Return a heading's body and the rest of the page, ending at the next peer or parent heading."""
    lines = list(prose_lines(text))
    start = next((i for i, (_, line) in enumerate(lines) if line == heading), None)
    if start is None:
        return "", text
    level = len(heading.split(" ", 1)[0])
    end = next((i for i in range(start + 1, len(lines))
                if re.match(r"#{1," + str(level) + r"} +", lines[i][1])), len(lines))
    return ("\n".join(line for _, line in lines[start + 1:end]),
            "\n".join(line for _, line in lines[:start] + lines[end:]))


READMES = {"README.md": ("English", "한국어"), "README.ko.md": ("한국어", "English")}
BANNERS = {"README.md": "banner-", "README.ko.md": "banner-ko-"}
KOREAN_FONTS = ('"Apple SD Gothic Neo"', '"Malgun Gothic"', '"Noto Sans KR"')
SVG = "{http://www.w3.org/2000/svg}"


def heading_anchors(text: str) -> set[str]:
    """GitHub's anchors for the headings outside fenced code: lowercase, punctuation dropped, spaces to hyphens."""
    anchors: set[str] = set()
    for _, line in prose_lines(text):
        match = re.match(r"#{1,6} +(.+?) *#*$", line)
        if not match:
            continue
        slug = re.sub(r"[^\w\- ]", "", match.group(1).lower()).replace(" ", "-")
        anchor, n = slug, 0
        while anchor in anchors:
            n += 1
            anchor = f"{slug}-{n}"
        anchors.add(anchor)
    return anchors


def missing_anchors(page: pathlib.Path, text: str | None = None) -> list[str]:
    """Links to #anchors in the same page, or in a README beside it, that no heading there produces."""
    text = read(page) if text is None else text
    missing = []
    for _, line in prose_lines(text):
        for target in LINK.findall(line):
            path, _, anchor = target.partition("#")
            if not anchor or re.match(r"[a-z]+:", target):
                continue
            if path and path not in READMES:
                continue
            other = text if not path else read(page.parent / path)
            if anchor not in heading_anchors(other):
                missing.append(target)
    return missing


class TroubleshootingCodesTest(unittest.TestCase):
    def test_listed_codes_exist(self):
        for page in (REPO / "docs/troubleshooting.md", REPO / "docs/ko/troubleshooting.md"):
            with self.subTest(page=page.name, lang=page.parent.name):
                text = read(page)
                self.assertGreaterEqual(len(codes_in(text)), 20, "the page lists the common refusals")
                missing = [c for c in missing_codes(text, SRC) if c not in RETIRED_CODES]
                self.assertEqual(missing, [], f"{page} names codes that crates/ no longer has")

    def test_renamed_code_fails(self):
        text = read(REPO / "docs/troubleshooting.md")
        code = "OAH_LEASE_CONFLICT"
        self.assertIn(code, codes_in(text))
        copy = make_tmp_dir(self) / "crates"
        shutil.copytree(SRC, copy, ignore=shutil.ignore_patterns("target"))
        for path in copy.rglob("*.rs"):
            original = read(path)
            if code in original:
                path.write_text(original.replace(code, "OAH_LEASE_RENAMED_FOR_TEST"), encoding="utf-8")
        self.assertIn(code, missing_codes(text, copy))

    def test_native_scratch_selector_does_not_hide_unknown_codes(self):
        selector = "OAH_SCRATCH_DIR"
        unknown = "OAH_SCRATCH_DIR_UNKNOWN_REFUSAL"
        empty_src = make_tmp_dir(self) / "empty-crates"
        empty_src.mkdir()
        self.assertEqual(missing_codes(f"{selector} {unknown}", empty_src), [unknown])

        renamed = "OAH_SCRATCH_RENAMED_FOR_TEST"
        scratch = make_tmp_dir(self) / "scratch.rs"
        scratch.write_text(
            f'pub(crate) const OVERRIDE: &str = "{renamed}";\n'
            f'pub(crate) const UNSAFE: &str = "{unknown}";\n'
            f'// The old name was {selector}.\n',
            encoding="utf-8",
        )
        with patch(f"{__name__}.NATIVE_SCRATCH", scratch):
            self.assertEqual(missing_codes(f"{selector} {unknown} {renamed}", empty_src), [selector, unknown])

    def test_troubleshooting_pages_list_the_same_codes(self):
        english = codes_in(read(REPO / "docs/troubleshooting.md"))
        korean = codes_in(read(REPO / "docs/ko/troubleshooting.md"))
        self.assertEqual(sorted(english ^ korean), [])

    def test_codes_in_other_docs_exist(self):
        for page in lane_docs():
            with self.subTest(page=str(page.relative_to(REPO))):
                missing = [code for code in missing_codes(read(page), SRC) if code not in RETIRED_CODES]
                self.assertEqual(missing, [])


class AccuracyTest(unittest.TestCase):
    def test_windows_scratch_guidance_is_linked_in_both_languages(self):
        for directory, heading in (
            ("docs", "Native Windows project tools"),
            ("docs/ko", "Windows 네이티브 프로젝트 도구"),
        ):
            with self.subTest(directory=directory):
                concepts = read(REPO / directory / "concepts.md")
                troubleshooting = read(REPO / directory / "troubleshooting.md")
                scratch, _ = split_section(concepts, f"### {heading}")
                anchor, = heading_anchors(f"### {heading}")
                self.assertIn(f"concepts.md#{anchor}", LINK.findall(troubleshooting))
                for term in ("OAH_SCRATCH_DIR", "--scratch-only", "--scratch-path", "base", "failed_path"):
                    self.assertIn(f"`{term}`", scratch)
                    self.assertIn(term, troubleshooting)

    def test_auto_effort_cap_docs_have_no_stale_claims(self):
        for page in all_docs():
            for number, line in enumerate(read(page).splitlines(), 1):
                with self.subTest(page=str(page.relative_to(REPO)), line=number):
                    self.assertIsNone(STALE_EFFORT_CLAIM.search(line), line)
        self.assertIn("Automatic effort is capped at `high`", read(REPO / "docs/concepts.md"))
        self.assertIn("capped at `high`", read(REPO / "docs/upgrade.md"))

    def test_stale_effort_claim_pattern_catches_retired_claims(self):
        for claim in ("Note: max is rejected for Codex.", "The effort is capped at xhigh.", "xhigh is the highest",
                      "Effort is what the model supports, with no fixed cap."):
            self.assertIsNotNone(STALE_EFFORT_CLAIM.search(claim), claim)
        self.assertIsNone(STALE_EFFORT_CLAIM.search("Automatic effort is capped at `high`."))

    def test_every_page_has_a_korean_twin(self):
        for page in PAGES:
            with self.subTest(page=page):
                self.assertTrue((REPO / "docs" / f"{page}.md").is_file())
                self.assertTrue((REPO / "docs" / "ko" / f"{page}.md").is_file())
        self.assertTrue((EXAMPLE / "README.md").is_file())
        self.assertTrue((EXAMPLE / "README.ko.md").is_file())

    def test_relative_links_resolve(self):
        pages = [REPO / "README.md", REPO / "README.ko.md", *sorted((REPO / "docs").glob("*.md")),
                 *sorted((REPO / "docs/ko").glob("*.md")),
                 EXAMPLE / "README.md", EXAMPLE / "README.ko.md"]
        for page in pages:
            for number, line in prose_lines(read(page)):
                for target in LINK.findall(line):
                    if re.match(r"[a-z]+:", target) or target.startswith("#"):
                        continue
                    path = target.split("#", 1)[0]
                    if path.startswith("../../actions"):
                        continue  # GitHub's own pages for the CI badge
                    with self.subTest(page=str(page.relative_to(REPO)), line=number, target=target):
                        self.assertTrue((page.parent / path).exists(), f"{target} does not exist")
                        if page.name in READMES and path.startswith("docs/assets/desktop-v"):
                            locale = "en" if page.name == "README.md" else "ko"
                            other_locale = "ko" if locale == "en" else "en"
                            self.assertFalse(path.endswith(f"-{other_locale}.jpg"), f"{target} has the wrong locale")

    def test_source_install_guides_select_the_stable_release(self) -> None:
        installer = read(REPO / "install/install.sh")
        repository, = re.findall(r"(?m)^REPOSITORY='([^']+)'$", installer)
        releases = f"{repository}/releases/"
        for docs, heading in (("docs", "## 1. Choose how to install"), ("docs/ko", "## 1. 설치 방법 고르기")):
            for name in ("install-macos.md", "install-windows.md"):
                page = REPO / docs / name
                with self.subTest(page=page.relative_to(REPO)):
                    setup, _ = split_section(read(page), heading)
                    targets = [target for _, line in prose_lines(setup)
                               for target in LINK.findall(line) if target.startswith(releases)]
                    self.assertEqual(targets, [releases + "latest"])

    def test_korean_sentences_do_not_end_with_a_colon(self):
        pages = [REPO / "docs" / "ko" / f"{page}.md" for page in PAGES]
        pages += [REPO / "docs" / "ko" / f"{page}.md" for page in ("skills-and-capabilities", "design-sources")]
        pages += [EXAMPLE / "README.ko.md", REPO / "README.ko.md"]
        for name, text in [(str(p.relative_to(REPO)), read(p)) for p in pages]:
            for number, line in prose_lines(text):
                if line.lstrip().startswith("|"):
                    continue
                with self.subTest(page=name, line=number):
                    self.assertIsNone(HANGUL_COLON.search(line), line)

    def test_public_guided_design_claims_point_to_the_walkthrough(self) -> None:
        topic = re.compile(r"guided design|design conversation|design question|안내형 설계|설계 대화|설계 질문",
                           re.IGNORECASE)
        old_rollout = re.compile(
            r"planned for a later release|guided design is planned[.!]"
            r"|\bnot (?:yet available|available yet)[.!]"
            r"|이후 릴리스에 계획|안내형 설계 대화는 계획 단계|아직 제공하지 않는다",
            re.IGNORECASE,
        )
        for page in all_docs():
            with self.subTest(page=page.relative_to(REPO)):
                prose = "\n".join(line for _, line in prose_lines(read(page)))
                for paragraph in re.split(r"\n\s*\n", prose):
                    paragraph = " ".join(paragraph.replace("**", "").split())
                    if topic.search(paragraph):
                        self.assertNotRegex(paragraph, old_rollout)

        for readme, docs, heading, anchor in (
            ("README.md", REPO / "docs", "### Guided design", "guided-design"),
            ("README.ko.md", REPO / "docs/ko", "### 안내형 설계", "안내형-설계"),
        ):
            guide = docs / "skills-and-capabilities.md"
            readme_path = REPO / readme
            self.assertIn(anchor, heading_anchors(read(guide)))
            for page in (readme_path, EXAMPLE / readme, docs / "how-it-works.md"):
                with self.subTest(page=page.relative_to(REPO)):
                    text = read(page)
                    if page == readme_path:
                        text, _ = split_section(text, heading)
                        relative = guide.relative_to(REPO).as_posix()
                        label = heading.removeprefix("### ")
                        self.assertEqual(text.strip(), f"[{label}]({relative}#{anchor})")
                    self.assertTrue(any(
                        (page.parent / path).resolve() == guide and fragment == anchor
                        for _, line in prose_lines(text) for target in LINK.findall(line)
                        for path, _, fragment in [target.partition("#")]
                    ), "link directly to the guided design walkthrough")

    def test_managed_admission_has_one_linked_owner_per_language(self) -> None:
        pages = {page: read(page) for page in all_docs()}
        outside = pages.copy()
        for name, heading, anchor, summaries in MANAGED_RULES:
            owner = REPO / name
            with self.subTest(owner=name):
                occurrences = [page for page, text in pages.items()
                               for _, line in prose_lines(text) if anchor in heading_anchors(line)]
                self.assertEqual(occurrences, [owner], "the ordinary-work rule needs exactly one owner")
                body, outside[owner] = split_section(pages[owner], heading)
                self.assertIn(anchor, heading_anchors(pages[owner]))
                self.assertEqual(len(managed_conditions(body)), 1,
                                 "state the full admission condition once, inside its owner section")
            locations = []
            for path, title in summaries:
                page = REPO / path
                section = split_section(pages[page], title)[0]
                if page.name == "troubleshooting.md":
                    locations.append((page, section.strip().split("\n\n", 1)[0]))
                    for code in ("OAH_SKILL_DISCOVERY_FAILED", "OAH_SKILL_DISCOVERY"):
                        rows = [line for _, line in prose_lines(section) if line.startswith(f"| `{code}` |")]
                        self.assertEqual(len(rows), 1, f"locate the {code} remedy")
                        locations.append((page, "\n".join(rows)))
                else:
                    locations.append((page, "\n".join(block for block in re.split(r"\n(?=- )", section)
                                                      if "OAH_SKILLS_BUDGET_EXCEEDED" in block)))
            originals = [block for block in re.split(r"\n\s*\n", pages[owner]) if "`skills/originals`" in block]
            self.assertEqual(len(originals), 1, "locate the empty-original-stage paragraph")
            locations.append((owner, "\n\n".join(originals)))
            for page, summary in locations:
                with self.subTest(summary=str(page.relative_to(REPO))):
                    self.assertTrue(any(
                        (page.parent / path if path else page).resolve() == owner.resolve() and fragment == anchor
                        for target in LINK.findall(summary) for path, _, fragment in [target.partition("#")]
                    ), "this summary must link directly to the ordinary-work owner rule")
        for page, text in outside.items():
            with self.subTest(page=str(page.relative_to(REPO))):
                self.assertEqual(managed_conditions(text), [],
                                 "link to the owner instead of copying the full exclusion condition")

    def test_managed_admission_guard_checks_structure_only(self) -> None:
        pages = {page: read(page) for page in all_docs()}
        cases: list[tuple[str, pathlib.Path, str, bool]] = []
        for name, heading, anchor, summaries in MANAGED_RULES:
            owner = REPO / name
            summary = REPO / summaries[0][0]
            body, _ = split_section(pages[owner], heading)
            target = f"{name}#{anchor}"
            self.assertIn(f"]({target})", pages[summary])
            cases.extend((
                ("duplicate-condition-outside", summary, pages[summary] + "\n" + body, False),
                ("condition-in-heading", summary, pages[summary] + f"\n### {managed_conditions(body)[0]}\n", False),
                ("duplicate-condition-inside", owner, pages[owner].replace(body, body + "\n" + body, 1), False),
                ("missing-summary-link", summary, pages[summary].replace(f"]({target})", "]", 1), False),
                ("broken-summary-anchor", summary, pages[summary].replace(f"]({target})", f"]({target}-missing)", 1), False),
                ("broken-summary-path", summary, pages[summary].replace(f"]({target})", f"](missing.md#{anchor})", 1), False),
                ("second-owner-heading", summary, pages[summary] + "\n" + heading.upper() + "!\n", False),
            ))
        for name, sentence in (
            ("README.md", "Bundled skills under `skills/` are shipped unchanged where their licenses allow it, "
             "with their own licenses."),
            ("README.ko.md", "`skills/`의 스킬은 각 라이선스가 허락하는 것만 원본 그대로 싣고 해당 라이선스를 함께 둔다."),
        ):
            page = REPO / name
            cases.append(("unrelated-vendoring", page, pages[page] + "\n" + sentence + "\n", True))
        for label, page, changed, passes in cases:
            with self.subTest(case=label, page=str(page.relative_to(REPO))):
                self.assertNotEqual(changed, pages[page], "the mutation must change the fixture")
                with patch(__name__ + ".read", side_effect=(pages | {page: changed}).__getitem__):
                    result = unittest.TestResult()
                    AccuracyTest("test_managed_admission_has_one_linked_owner_per_language").run(result)
                self.assertEqual(result.errors, [], result.errors)
                self.assertEqual(result.wasSuccessful(), passes, result.failures)

    def test_keys_page_names_the_lookup(self):
        for page in (REPO / "docs/keys.md", REPO / "docs/ko/keys.md"):
            text = read(page)
            for words in ("TYPESAFE_API_KEY", "unused(no key)", "codex login --with-api-key", "oah:<NAME>"):
                with self.subTest(page=str(page.relative_to(REPO)), words=words):
                    self.assertIn(words, text)


class ReadmeLanguageTest(unittest.TestCase):
    def test_download_badges_target_the_current_desktop_installers(self) -> None:
        installer = read(REPO / "install/install.sh")
        repository, = re.findall(r"(?m)^REPOSITORY='([^']+)'$", installer)
        downloads = f"{repository}/releases/download/v{__version__}"
        expected = [
            (f"{downloads}/OAH_{__version__}_aarch64.dmg", "macos"),
            (f"{downloads}/OAH_{__version__}_x64-setup.exe", "windows"),
            (f"{downloads}/OAH_{__version__}_amd64.AppImage", "linux"),
        ]
        for name in READMES:
            with self.subTest(page=name):
                links = re.findall(
                    r'<a\s+href="([^"]+)">\s*<img\s+src="docs/assets/badge-download-(macos|windows|linux)\.png"',
                    read(REPO / name),
                )
                self.assertCountEqual(links, expected)

    def test_switch_row_sits_between_badges_and_title(self):
        for name, (current, other) in READMES.items():
            lines = read(REPO / name).splitlines()
            with self.subTest(page=name):
                title = lines.index("# open-agent-harness (`oah`)")
                badges_end = lines.index("</p>", max(i for i, line in enumerate(lines[:title]) if "badge" in line))
                between = [line for line in lines[badges_end + 1:title] if line.strip()]
                self.assertEqual(len(between), 1, between)
                row = between[0]
                self.assertTrue(row.startswith('<p align="center">') and row.endswith("</p>"), row)
                self.assertIn(f"<strong>{current}</strong>", row)
                self.assertNotIn(f">{current}</a>", row)
                self.assertIn(f'<a href="{"README.ko.md" if name == "README.md" else "README.md"}">{other}</a>', row)
                self.assertEqual(sum(">English<" in line or ">한국어<" in line for line in lines), 1)

    def test_readme_holds_one_language(self):
        english, korean = read(REPO / "README.md"), read(REPO / "README.ko.md")
        self.assertNotIn("## 한국어", english)
        self.assertIsNone(re.search(r"^#+ .*[가-힣]", english, re.MULTILINE))
        self.assertIn("## 이 프로젝트의 목적", korean)
        self.assertNotIn("## Purpose", korean)

    def test_same_file_anchors_resolve(self):
        for name in READMES:
            with self.subTest(page=name):
                self.assertEqual(missing_anchors(REPO / name), [])

    def test_anchor_check_catches_a_broken_anchor(self):
        text = "# Title\n\n## Install it\n\n[ok](#install-it) [bad](#nope) [en](README.md#nope)\n"
        self.assertEqual(missing_anchors(REPO / "README.ko.md", text), ["#nope", "README.md#nope"])
        self.assertEqual(heading_anchors("## v0.3.0: models\n## `oah` 로드맵\n## 개발\n## 개발\n"),
                         {"v030-models", "oah-로드맵", "개발", "개발-1"})


ASSETS = REPO / "docs" / "assets"
CONCEPT_DIAGRAMS = (
    "concepts-loop", "concepts-leases-lifecycle", "concepts-leases-finish",
    "concepts-routing-rules", "concepts-routing-skills", "concepts-impact-freshness",
    "concepts-impact-ranked", "concepts-review", "concepts-landing-local", "concepts-landing-checks",
)
DIAGRAMS = ("banner", "desktop-start", "features", "how-it-works", "how-it-works-v1", "architecture-build", "architecture-land", "loop-start", "loop-review",
            *CONCEPT_DIAGRAMS)
DIAGRAM_PAGES = {
    "README.md": ("banner", "readme-v1.9.0/supervisor-2layer-en", "readme-v1.9.0/search-methods-en", "features", "how-it-works-v1"),
    "README.ko.md": ("banner-ko", "readme-v1.9.0/supervisor-2layer-ko", "readme-v1.9.0/search-methods-ko", "features-ko", "how-it-works-v1-ko"),
    "docs/how-it-works.md": ("how-it-works", "architecture-build", "architecture-land", "loop-start", "loop-review"),
    "docs/ko/how-it-works.md": ("how-it-works-ko", "architecture-build-ko", "architecture-land-ko", "loop-start-ko", "loop-review-ko"),
    "docs/concepts.md": CONCEPT_DIAGRAMS,
    "docs/ko/concepts.md": tuple(f"{stem}-ko" for stem in CONCEPT_DIAGRAMS),
}

# Labels from git show 13b91cc:docs/concepts.md and 13b91cc:docs/ko/concepts.md,
# never from the redraw. Each label pair is EN/KO; literal path globs are retained.
# Mermaid <br/> becomes a newline here (a space in parsed XML attributes); [*] becomes
# the extractor's [start]/[end] pseudostate. Empty edge labels stay empty.
# Split figures repeat shared nodes; every source edge appears once, in source e1…eN order.
CONCEPT_GRAPHS = (
    (
        ("concepts-loop",),
        {
            "P": ("Packet\nintent and scope", "패킷\n의도와 범위"),
            "L": ("Lease\npreflight, start", "리스\npreflight, start"),
            "C": ("Claude\ninitial implementation", "Claude\n1차 구현"),
            "G": ("Gates and wiki\nevidence", "게이트와 위키\n증거"),
            "R": ("Codex\nreview", "Codex\n리뷰"),
            "F": ("Codex\noah fix", "Codex\noah fix"),
            "N": ("oah finish", "oah finish"),
            "D": ("oah land\nafter you confirm", "oah land\n사용자 확인 뒤"),
        },
        (
            ("P>L", "", ""),
            ("L>C", "", ""),
            ("C>G", "", ""),
            ("G>R", "", ""),
            ("R>F", "changes requested", "수정 요청"),
            ("F>G", "", ""),
            ("R>N", "converged", "수렴"),
            ("N>D", "", ""),
        ),
    ),
    (
        ("concepts-leases-lifecycle", "concepts-leases-finish",),
        {
            "Active": ("Active", "활성"),
            "Stale": ("STALE (expired)", "STALE (만료)"),
            "Finished": ("Finished", "끝남"),
            "Released": ("Released", "해제됨"),
            "finish_check": ("finish_check", "finish_check"),
            "__start_1": ("[start]", "[start]"),
            "__end_1": ("[end]", "[end]"),
            "__end_2": ("[end]", "[end]"),
            "__end_3": ("[end]", "[end]"),
        },
        (
            ("__start_1>Active", "oah start, or oah start --packet", "oah start, 또는 oah start --packet"),
            ("Active>finish_check", "oah finish", "oah finish"),
            ("Stale>finish_check", "oah finish", "oah finish"),
            ("finish_check>Finished",
             "return, wiki, gates and scope pass, or allow flags (recorded)",
             "반환, 위키, 게이트, 범위 통과, 또는 허용 옵션(기록됨)"),
            ("finish_check>Active", "refused, lease still active", "거절, 리스는 그대로 활성"),
            ("finish_check>Stale", "refused, lease expired", "거절, 리스는 만료"),
            ("Active>Released", "oah release --reason", "oah release --reason"),
            ("Stale>Released", "oah release --reason", "oah release --reason"),
            ("Active>Stale", "TTL passes, 4 hours by default", "TTL 경과, 기본 4시간"),
            ("Stale>__end_1", "pruned by the next oah start", "다음 oah start가 정리"),
            ("Finished>__end_2", "", ""),
            ("Released>__end_3", "", ""),
            ("Active>Active",
             "oah renew, oah start --packet (raised Revision), oah log",
             "oah renew, oah start --packet(올린 Revision), oah log"),
        ),
    ),
    (
        ("concepts-routing-rules", "concepts-routing-skills",),
        {
            "task": (
                "Task: stage, kind and Scope paths\naxes you give explicitly win",
                "작업: 단계, 종류, Scope 경로\n직접 준 축이 우선",
            ),
            "score": (
                "Fixed rules score four axes\nkind, intensity, reasoning, risk",
                "고정 규칙이 네 축에 점수를 매김\n종류, 작업량, 추론, 위험",
            ),
            "tier": (
                "Tier: low, medium, high or max\nrisk critical = max, migration, security = at least high",
                "tier: low, medium, high, max\n위험 critical은 max, 마이그레이션과 보안은 최소 high",
            ),
            "pick": (
                "Packet stage tier, or oah call --tier\nsource recorded: rules, packet, flag or jev",
                "패킷의 단계별 tier, 또는 oah call --tier\n출처 기록: rules, packet, flag, jev",
            ),
            "model": (
                "Model and effort the CLI supports\nan effort that cannot be observed is recorded as unverified\na lower launch effort fails: OAH_EFFORT_DOWNGRADED",
                "CLI가 지원하는 모델과 추론 강도\n관찰할 수 없는 강도는 미검증으로 기록\n더 낮은 강도로 실행하면 실패: OAH_EFFORT_DOWNGRADED",
            ),
            "skills": ("Deterministic skill list\nwith a reason for each skill", "결정적인 스킬 목록\n스킬마다 이유"),
            "ask": (
                "Not --no-rerank, enabled by you,\nprovider set AND key present?",
                "--no-rerank가 아니고, 직접 켰고,\n제공자 설정과 키가 있는가?",
            ),
            "jev": (
                "TypeSafe Jev provider\nre-orders only, never adds or drops\njudges difficulty from the Intent and Scope paths",
                "TypeSafe Jev 제공자\n순서만 바꾸고 더하거나 빼지 않음\nIntent와 Scope 경로로 난이도 판정",
            ),
            "used": ("rerank=used", "rerank=used"),
            "unused": (
                "rerank=unused(reason)\ndisabled-by-brief, not-enabled, not-configured,\nunknown-provider, no key, no-candidates, error:CODE",
                "rerank=unused(이유)\ndisabled-by-brief, not-enabled, not-configured,\nunknown-provider, no key, no-candidates, error:CODE",
            ),
            "brief": ("Packet plan, brief and run record", "패킷 계획, 브리프, 실행 기록"),
        },
        (
            ("task>score", "", ""),
            ("score>tier", "", ""),
            ("tier>pick", "", ""),
            ("pick>model", "", ""),
            ("model>brief", "", ""),
            ("task>skills", "", ""),
            ("skills>ask", "", ""),
            ("ask>jev", "yes, candidates present", "예, 후보 있음"),
            ("ask>unused", "yes, no candidates", "예, 후보 없음"),
            ("ask>unused", "no", "아니오"),
            ("jev>used", "scoring succeeds", "점수 계산 성공"),
            ("jev>unused", "error, original order kept", "오류, 기존 순서 유지"),
            ("used>brief", "", ""),
            ("unused>brief", "", ""),
            ("jev>pick",
             "its tier at or above difficulty_min_confidence, never below the floor",
             "difficulty_min_confidence 이상일 때 그 tier, 최저 기준 아래로는 내려가지 않음"),
        ),
    ),
    (
        ("concepts-impact-freshness", "concepts-impact-ranked",),
        {
            "change": ("You change a file\nfor example a SQL migration", "파일을 바꿈\n예: SQL 마이그레이션"),
            "fresh": (
                "Worktree map fresh?\nHEAD, index, dirty files, ledgers, config, tool",
                "워크트리 지도가 최신인가?\nHEAD, 인덱스, 수정 파일, 원장, 설정, 도구",
            ),
            "refresh": ("Refresh incrementally when possible\nrebuild otherwise", "가능하면 증분 갱신\n그렇지 않으면 전체 재생성"),
            "stale": ("OAH_IMPACT_STALE\nnever used silently", "OAH_IMPACT_STALE\n몰래 쓰지 않음"),
            "dflt": (
                "Default-branch map\nfetched read-only, --offline or a failed fetch is labelled stale",
                "기본 브랜치 지도\n읽기 전용으로 가져옴, --offline이나 가져오기 실패는 stale로 표시",
            ),
            "pinR": (
                "pin: a gate EXPECT names it, or a gate CHECK\nor workflow, manifest or config command hashes or greps it",
                "pin: 게이트 EXPECT가 이름을 말하거나, 게이트 CHECK\n또는 workflow, manifest, config 명령이 해시하거나 grep함",
            ),
            "execR": ("exec: a gate CHECK or such a command runs it", "exec: 게이트 CHECK나 그런 명령이 실행함"),
            "linkR": (
                "link: its full path is named in code, tests, workflows,\nwiki or a gate CHECK, migrations that define a SQL object",
                "link: 코드, 테스트, workflow, 위키, 게이트 CHECK에\n전체 경로가 나옴, SQL 객체를 정의하는 마이그레이션",
            ),
            "mentionR": (
                "mention: file name or stem match, co-change,\ngraph neighbour",
                "mention: 파일 이름이나 stem 일치, 함께 바뀐 기록,\n그래프 이웃",
            ),
            "rerun": (
                "Exact gates and commands to re-run\nre-run lines with --changed-since",
                "다시 돌릴 정확한 게이트와 명령\n--changed-since일 때 re-run 줄",
            ),
        },
        (
            ("change>fresh", "", ""),
            ("fresh>pinR", "yes", "예"),
            ("fresh>refresh", "no", "아니오"),
            ("refresh>pinR", "", ""),
            ("fresh>stale", "--no-refresh, or inputs keep moving", "--no-refresh, 또는 입력이 계속 바뀜"),
            ("dflt>pinR", "", ""),
            ("pinR>execR", "", ""),
            ("execR>linkR", "", ""),
            ("linkR>mentionR", "", ""),
            ("pinR>rerun", "", ""),
            ("execR>rerun", "", ""),
        ),
    ),
    (
        ("concepts-review",),
        {
            "R": ("oah review\nCodex, read-only snapshot", "oah review\nCodex, 읽기 전용 스냅샷"),
            "V": ("converged", "수렴"),
            "F": ("oah fix\nCodex corrects", "oah fix\nCodex가 고친다"),
            "B": ("you inspect and commit,\nthen oah fix --bind", "사용자가 확인하고 커밋한 뒤\noah fix --bind"),
            "D": ("stops and asks you\nOAH_REVIEW_NEEDS_DECISION", "멈추고 사용자에게 묻는다\nOAH_REVIEW_NEEDS_DECISION"),
        },
        (
            ("R>V", "approve, or only P2/P3", "승인, 또는 P2/P3만"),
            ("R>F", "P0/P1 findings", "P0/P1 지적"),
            ("F>B", "", ""),
            ("B>R", "", ""),
            ("R>D", "repeats a corrected kind,\nor needs a design change", "이미 고친 종류가 다시 나오거나\n설계 변경이 필요"),
        ),
    ),
    (
        ("concepts-landing-local", "concepts-landing-checks",),
        {
            "gcommit": ("git commit", "git commit"),
            "pc": ("pre-commit\nwiki commit check", "pre-commit\n위키 커밋 검사"),
            "post": ("post-commit, post-merge\nrefresh the impact map", "post-commit, post-merge\n영향 지도 갱신"),
            "gpush": ("git push", "git push"),
            "pp": (
                "pre-push\nlease open, active or stale?\ngitleaks installed: scan pushed commits\notherwise warn and allow unscanned push",
                "pre-push\n리스가 남았는가(활성 또는 만료)\ngitleaks가 설치돼 있으면 푸시할 커밋 검사\n없으면 경고 후 검사 없이 푸시 허용",
            ),
            "cc": ("Claude Code Stop and SessionStart hooks", "Claude Code Stop, SessionStart 훅"),
            "pr": ("Pull request to main", "main으로 가는 풀 리퀘스트"),
            "tests": (
                "ci: tests, install, oah --version, privacy scan\nmacOS and Windows, PRs to main except docs/** and *.md, manual run",
                "ci: 테스트, 설치, oah --version, 개인정보 검사\nmacOS, Windows, docs/**와 *.md만 바뀐 PR은 제외, 수동 실행",
            ),
            "secrets": (
                "secrets: gitleaks and privacy scan, full history\nevery pull request and push, manual run",
                "secrets: gitleaks와 개인정보 검사, 전체 기록\n모든 풀 리퀘스트와 푸시, 수동 실행",
            ),
            "land": (
                "oah land --check, exact HEAD\nlease, intent, review, gates, impact,\nrequired-checks, fast-forward, scan, ci",
                "oah land --check, 정확한 HEAD\n리스, 의도, 리뷰, 게이트, 영향,\n필수 검사, fast-forward, 검사, CI",
            ),
            "exc": (
                "Unverified CI blocks: OAH_LAND_CI_UNVERIFIED\nunless --accept-unverified-ci reason, recorded for that head",
                "검증 안 된 CI는 막힘: OAH_LAND_CI_UNVERIFIED\n--accept-unverified-ci 이유로 그 head에 예외를 기록할 때만 통과",
            ),
            "landed": (
                "oah land --merge\nchecks again, you confirm,\nfast-forward push of HEAD",
                "oah land --merge\n다시 확인하고, 사용자가 확인하면\nHEAD를 fast-forward push",
            ),
        },
        (
            ("gcommit>pc", "", ""),
            ("gcommit>post", "", ""),
            ("gpush>pp", "", ""),
            ("pp>secrets", "push", "푸시"),
            ("pp>pr", "", ""),
            ("pr>tests", "", ""),
            ("pr>secrets", "", ""),
            ("tests>land", "gh reads HEAD's check runs", "gh가 HEAD의 check run을 읽음"),
            ("secrets>land", "gh reads HEAD's check runs", "gh가 HEAD의 check run을 읽음"),
            ("land>exc", "", ""),
            ("land>landed", "", ""),
        ),
    ),
)


def svg_resource_errors(text: str) -> list[str]:
    """SVGs must be static, offline figures; fragment references to their own defs are allowed."""
    root = ET.fromstring(text)
    errors = []
    if re.search(r"@import|@font-face", text, re.IGNORECASE):
        errors.append("remote font or stylesheet directive")
    for value in re.findall(r"url\(\s*([^)]*?)\s*\)", text, re.IGNORECASE):
        value = value.strip().strip("\"'").strip()
        if not value.startswith("#") or len(value) == 1:
            errors.append(f"non-fragment CSS reference: {value}")
    for node in root.iter():
        tag = node.tag.rsplit("}", 1)[-1].lower()
        if tag in {"script", "foreignobject", "image", "a"}:
            errors.append(f"active or embedded content: {tag}")
        for key, value in node.attrib.items():
            name = key.rsplit("}", 1)[-1].lower()
            if name.startswith("on") or name == "base":
                errors.append(f"executable attribute or changed base: {key}")
            if name in {"href", "src"} and (not value.startswith("#") or len(value) == 1):
                errors.append(f"non-fragment reference: {value}")
    return errors


class PictureParser(HTMLParser):
    def __init__(self):
        super().__init__()
        self.pictures = []
        self.current = None
        self.outside_images = []
        self.badge_seen = False
        self.banner_before_badges = False
        self.nested = False

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if tag == "picture":
            if self.current is not None:
                self.nested = True
            else:
                self.current = []
                if not self.pictures:
                    self.banner_before_badges = not self.badge_seen
        elif self.current is not None:
            self.current.append((tag, attrs))
        elif tag == "img":
            self.outside_images.append(attrs)
        if "badge-license.svg" in attrs.get("src", ""):
            self.badge_seen = True

    def handle_endtag(self, tag):
        if tag == "picture" and self.current is not None:
            self.pictures.append(self.current)
            self.current = None


class BannerTest(unittest.TestCase):
    """The public image contract, independent of any particular banner layout or animation."""

    def diagram_files(self) -> list[pathlib.Path]:
        return sorted(path for path in ASSETS.glob("*.svg") if not path.name.startswith("badge-"))

    def test_all_diagrams_have_both_themes_and_languages_and_sources(self):
        files = self.diagram_files()
        self.assertTrue(files)
        families = set()
        for path in files:
            match = re.fullmatch(r"(.+?)(?:-ko)?-(light|dark)\.svg", path.name)
            self.assertIsNotNone(match, path.name)
            families.add(match.group(1))
        self.assertTrue(set(DIAGRAMS) <= families)
        for family in families:
            for language in ("", "-ko"):
                for theme in ("light", "dark"):
                    stem = f"{family}{language}-{theme}"
                    with self.subTest(asset=stem):
                        self.assertTrue((ASSETS / f"{stem}.svg").is_file())
                        self.assertTrue((ASSETS / "diagrams" / f"{stem}.html").is_file())

    def test_all_diagrams_are_static_and_self_contained(self):
        for path in self.diagram_files():
            with self.subTest(asset=path.name):
                self.assertEqual(svg_resource_errors(read(path)), [])
                root = ET.parse(path).getroot()
                ids = {node.get("id") for node in root.iter() if node.get("id")}
                for reference in re.findall(r"url\(#([^)]+)\)", read(path)):
                    self.assertIn(reference, ids, "fragment must resolve within this SVG")

    def test_resource_check_rejects_remote_or_active_content(self):
        for fragment in (
            '<script>alert(1)</script>',
            '<style>@import "https://example.invalid/font.css";</style>',
            '<style>@font-face { font-family: remote; }</style>',
            '<style>.node { fill: url("https://example.invalid/a.svg"); }</style>',
            '<use href="https://example.invalid/a.svg#shape"/>',
            '<use xmlns:xlink="http://www.w3.org/1999/xlink" xlink:href="a.svg#shape"/>',
            '<image href="data:image/png;base64,abc"/>',
            '<svg onload="alert(1)"/>',
        ):
            with self.subTest(fragment=fragment):
                self.assertTrue(svg_resource_errors(f'<svg xmlns="http://www.w3.org/2000/svg">{fragment}</svg>'))
        self.assertEqual(svg_resource_errors(
            '<svg xmlns="http://www.w3.org/2000/svg"><use href="#shape"/>'
            '<style>.node { fill: url( "#shape" ); }</style></svg>'), [])

    def test_diagrams_have_accessible_titles_and_descriptions(self):
        for path in self.diagram_files():
            with self.subTest(asset=path.name):
                root = ET.parse(path).getroot()
                self.assertEqual(root.tag, f"{SVG}svg")
                self.assertEqual(root.get("role"), "img")
                self.assertEqual(list(root)[0].tag, f"{SVG}title")
                title, desc = root.find(f"{SVG}title"), root.find(f"{SVG}desc")
                self.assertIsNotNone(title)
                self.assertIsNotNone(desc)
                self.assertTrue(title.text and title.text.strip())
                self.assertTrue(desc.text and desc.text.strip())
                self.assertEqual(title.get("id"), f"{path.stem}-title")
                self.assertEqual(desc.get("id"), f"{path.stem}-desc")
                self.assertEqual(root.get("aria-labelledby", "").split(), [title.get("id"), desc.get("id")])
                ids = [node.get("id") for node in root.iter() if node.get("id")]
                self.assertEqual(len(ids), len(set(ids)))
                viewbox = [float(number) for number in root.get("viewBox", "").split()]
                self.assertEqual(len(viewbox), 4)
                self.assertGreater(viewbox[2], 0)
                self.assertGreater(viewbox[3], 0)

    def test_themes_have_identical_text_and_layout(self):
        for light in self.diagram_files():
            if not light.name.endswith("-light.svg"):
                continue
            with self.subTest(asset=light.name):
                dark = light.with_name(light.name.replace("-light.svg", "-dark.svg"))
                roots = [ET.parse(path).getroot() for path in (light, dark)]
                self.assertEqual(roots[0].get("viewBox"), roots[1].get("viewBox"))
                def content(root):
                    return [(node.tag, "".join(node.itertext()), node.get("x"), node.get("y"))
                            for node in root.iter() if node.tag in {f"{SVG}title", f"{SVG}desc", f"{SVG}text"}]
                self.assertEqual(content(roots[0]), content(roots[1]))
                def geometry(root):
                    return [(node.tag, {k: v for k, v in node.attrib.items()
                                        if k in {"x", "y", "x1", "y1", "x2", "y2", "width", "height", "rx", "d", "points"}})
                            for node in root.iter() if node.tag in {f"{SVG}rect", f"{SVG}line", f"{SVG}path", f"{SVG}polygon"}]
                self.assertEqual(geometry(roots[0]), geometry(roots[1]))

    def test_korean_diagrams_keep_system_fallbacks_before_generic_fonts(self):
        for path in self.diagram_files():
            if "-ko-" not in path.name:
                continue
            with self.subTest(asset=path.name):
                root = ET.parse(path).getroot()
                css = "\n".join(node.text or "" for node in root.findall(f".//{SVG}style"))
                family = re.search(r"font-family:\s*([^;]+);", css)
                self.assertIsNotNone(family)
                stack = family.group(1)
                # The banner retains its separate style. The gallery skin keeps Geist
                # for Latin and extends that stack for Hangul, without downloading fonts.
                first = KOREAN_FONTS[0] if path.name.startswith("banner-") else '"Geist"'
                self.assertTrue(stack.startswith(first), stack)
                positions = [stack.find(font) for font in KOREAN_FONTS]
                self.assertTrue(all(0 <= pos < stack.index("system-ui") for pos in positions), stack)

    def test_redrawn_languages_share_geometry(self):
        geometry_keys = {"x", "y", "x1", "y1", "x2", "y2", "width", "height", "rx",
                         "cx", "cy", "r", "d", "points", "transform"}
        shapes = {f"{SVG}{tag}" for tag in ("rect", "line", "path", "polygon", "circle", "g")}
        for stem in DIAGRAMS:
            if stem == "banner":
                continue
            for theme in ("light", "dark"):
                with self.subTest(stem=stem, theme=theme):
                    roots = [ET.parse(ASSETS / f"{stem}{lang}-{theme}.svg").getroot()
                             for lang in ("", "-ko")]
                    self.assertEqual(roots[0].get("viewBox"), roots[1].get("viewBox"))
                    geometry = [[(n.tag, {k: v for k, v in n.attrib.items() if k in geometry_keys})
                                 for n in root.iter() if n.tag in shapes] for root in roots]
                    self.assertEqual(*geometry)

    def test_whole_harness_and_features_keep_their_content(self):
        for language in ("", "-ko"):
            for theme in ("light", "dark"):
                with self.subTest(language=language, theme=theme):
                    features = ET.parse(ASSETS / f"features{language}-{theme}.svg").getroot()
                    self.assertEqual({n.get("data-node-id") for n in features.iter() if n.get("data-node-id")},
                                     {"lease", "impact", "jev", "loop", "gates", "wiki"})
                    overview = ET.parse(ASSETS / f"how-it-works{language}-{theme}.svg").getroot()
                    self.assertEqual({n.get("data-node-id") for n in overview.iter() if n.get("data-node-id")},
                                     {"request", "prepare", "build", "evidence", "review", "fix", "confirm", "land"})
                    for figure in (features, overview):
                        figure_text = " ".join(" ".join(t.itertext()) for t in figure.findall(f".//{SVG}text"))
                        self.assertIn("권장 선택형" if language else "ecommended, optional judge", figure_text)
                        lease_node = next(n for n in figure.iter()
                                          if n.get("data-node-id") == ("lease" if figure is features else "prepare"))
                        lease_text = " ".join(" ".join(t.itertext()) for t in lease_node.findall(f"{SVG}text"))
                        if language:
                            self.assertIn("바꿀 경로를 예약한다.", lease_text)
                            self.assertIn("겹치는 리스는 거절한다.", lease_text)
                        else:
                            self.assertIn("Reserve paths this task changes; refuse overlapping leases."
                                          if figure is features else
                                          "Lease: reserve changed paths; refuse overlapping leases.", lease_text)
                    visible = " ".join(" ".join(t.itertext()) for t in overview.findall(f".//{SVG}text"))
                    for phrase in ("Claude Code", "Codex CLI", "TypeSafe Jev", "oah init"):
                        self.assertIn(phrase, visible)
                    for phrase in (("프로젝트 문답형 설계", "질문 하나", "Python 소스 CLI") if language
                                   else ("GUIDED DESIGN", "one question", "Python source CLI")):
                        self.assertIn(phrase, visible)

    def test_desktop_start_names_the_first_session_ui_and_matches_its_source(self) -> None:
        text_elements = {f"{SVG}{name}" for name in ("title", "desc", "text")}
        ui = {
            "": ("Agents", "Open Project…", "Team Workflow", "planning, coding, review and fixes", "Rules",
                 "Sync now", "Skill Management", "Plugin Management", "Project Tools", "Project Wiki", "Impact Map", "Jev"),
            "-ko": ("에이전트", "프로젝트 열기…", "팀워크플로우", "설계·구현·리뷰·수정", "규칙", "지금 동기화",
                    "스킬 관리", "플러그인 관리", "프로젝트 도구", "위키", "영향 지도", "Jev"),
        }
        for language in ("", "-ko"):
            for theme in ("light", "dark"):
                name = f"desktop-start{language}-{theme}"
                with self.subTest(asset=name):
                    export = ET.parse(ASSETS / f"{name}.svg").getroot()
                    self.assertEqual(export.get("data-diagram-type"), "Process")
                    self.assertEqual({n.get("data-node-id") for n in export.iter() if n.get("data-node-id")},
                                     {"agents", "open", "roles", "rules", "skills", "tools", "outside"})
                    edges = {(n.get("data-from"), n.get("data-to"), "5,4" in (n.get("stroke-dasharray") or ""))
                             for n in export.iter() if n.get("data-edge-id")}
                    # Setup runs in order; skills and project tools are two entry points used when needed.
                    self.assertEqual(edges, {("agents", "open", False), ("open", "roles", False),
                                             ("roles", "rules", False), ("rules", "skills", True),
                                             ("rules", "tools", True)})
                    lines = [" ".join("".join(t.itertext()).split()) for t in export.findall(f".//{SVG}text")]
                    visible = " ".join(lines)
                    for label in ui[language]:
                        self.assertIn(label, visible)
                    # Narrow enough that 16px names and 12px detail stay readable near 390 CSS px.
                    self.assertLessEqual(float(export.attrib["viewBox"].split()[2]), 560)
                    source = read(ASSETS / "diagrams" / f"{name}.html")
                    match = re.search(r"<svg\b.*?</svg>", source, re.DOTALL)
                    if match is None:
                        self.fail("the editable figure must contain an SVG")
                    editable = ET.fromstring(match.group())
                    self.assertEqual([" ".join("".join(n.itertext()).split()) for n in export.iter() if n.tag in text_elements],
                                     [" ".join("".join(n.itertext()).split()) for n in editable.iter() if n.tag in text_elements])

    def test_guided_design_overviews_match_editable_and_published_text(self) -> None:
        text_elements = {f"{SVG}{name}" for name in ("title", "desc", "text")}
        stems = {stem for stems in DIAGRAM_PAGES.values() for stem in stems if stem.startswith("how-it-works")}
        for stem in sorted(stems):
            if stem.startswith("how-it-works-v1"):
                label, cli = ("프로젝트 문답형 설계", "Pure Rust oah design CLI") if stem.endswith("-ko") else ("PROJECT GUIDED DESIGN", "Pure Rust oah design CLI")
            else:
                label, cli = ("프로젝트 문답형 설계", "Python 소스 CLI") if stem.endswith("-ko") else ("PROJECT GUIDED DESIGN", "Python source CLI")
            for theme in ("light", "dark"):
                name = f"{stem}-{theme}"
                with self.subTest(asset=name):
                    export = ET.parse(ASSETS / f"{name}.svg").getroot()
                    source = read(ASSETS / "diagrams" / f"{name}.html")
                    match = re.search(r"<svg\b.*?</svg>", source, re.DOTALL)
                    if match is None:
                        self.fail("the editable overview must contain an SVG")
                    editable = ET.fromstring(match.group())
                    exported_text = [" ".join("".join(node.itertext()).split())
                                     for node in export.iter() if node.tag in text_elements]
                    self.assertIn(label, exported_text)
                    self.assertIn(cli, " ".join(exported_text))
                    self.assertEqual(exported_text, [" ".join("".join(node.itertext()).split())
                                                     for node in editable.iter() if node.tag in text_elements])

    def assert_concepts_edge_labels(self, root, expected_labels):
        def normalized(text):
            text = " ".join(text.split()).casefold()
            return re.sub(r"^(?:\d+|[a-z])\s*[·.]\s+", "", text)

        # Each inline tag must stand on its own. A key's full condition counts
        # only when its letter also appears in an inline arrow tag.
        texts = root.findall(f"{SVG}text")
        keys = {}
        for key, description in zip(texts, texts[1:]):
            letter = "".join(key.itertext()).strip().casefold()
            if (key.get("class") == "label" and re.fullmatch(r"[a-z]", letter)
                    and description.get("class") == "prose"
                    and key.get("y") == description.get("y")):
                self.assertNotIn(letter, keys)
                keys[letter] = normalized(" ".join(description.itertext()))
        visible = []
        for text in texts:
            if text.get("class") != "arrow-label":
                continue
            value = normalized(" ".join(text.itertext()))
            letter, separator, _ = value.partition(" ")
            visible.append(keys[letter] if separator and letter in keys else value)
        # Count duplicates too: two edges with the same condition need two tags.
        self.assertCountEqual(visible, [normalized(label) for label in expected_labels if label])

    def test_concepts_preserve_the_source_graph_and_visible_labels(self):
        for stems, expected_nodes, expected_edges in CONCEPT_GRAPHS:
            source_edges = {f"e{i}": edge for i, edge in enumerate(expected_edges, 1)}
            english_shapes = {}
            for language_index, language in enumerate(("", "-ko")):
                for theme in ("light", "dark"):
                    nodes, edges = set(), []
                    for stem in stems:
                        path = ASSETS / f"{stem}{language}-{theme}.svg"
                        with self.subTest(asset=path.name):
                            root = ET.parse(path).getroot()
                            drawn_nodes = [n for n in root.iter() if n.get("data-node-id")]
                            drawn_edges = [n for n in root.iter() if n.get("data-edge-id")]
                            self.assertLessEqual(len(drawn_nodes), 9)
                            self.assertLessEqual(len(drawn_edges), 12)
                            self.assertEqual(len({n.get("data-node-id") for n in drawn_nodes}), len(drawn_nodes))
                            nodes.update(n.get("data-node-id") for n in drawn_nodes)
                            edges.extend(e.get("data-edge-id") for e in drawn_edges)
                            shape = (sorted(n.get("data-node-id") for n in drawn_nodes), sorted(
                                (e.get("data-edge-id"), e.get("data-from"), e.get("data-to"), bool(e.get("data-label")))
                                for e in drawn_edges))
                            if language:
                                self.assertEqual(shape, english_shapes[stem, theme])
                            else:
                                english_shapes[stem, theme] = shape
                            for node in drawn_nodes:
                                key = node.get("data-node-id")
                                self.assertIn(key, expected_nodes)
                                label = expected_nodes[key][language_index].replace("\n", " ")
                                self.assertEqual(node.get("data-source-label"), label, key)
                                if key.startswith("__"):
                                    self.assertIsNotNone(node.find(f"{SVG}circle"))
                                    continue  # Mermaid's start/end pseudostates are dots.
                                visible = " ".join(" ".join(t.itertext()) for t in node.findall(f"{SVG}text"))
                                self.assertEqual(visible.split(), label.split(), key)
                            for edge in drawn_edges:
                                self.assertIn(edge.tag, {f"{SVG}line", f"{SVG}path"})
                                self.assertTrue(edge.get("marker-end"))
                                key = edge.get("data-edge-id")
                                self.assertIn(key, source_edges)
                                pair, *labels = source_edges[key]
                                label = labels[language_index].replace("\n", " ")
                                self.assertEqual(f'{edge.get("data-from")}>{edge.get("data-to")}', pair, key)
                                self.assertEqual(edge.get("data-label"), label, key)
                            self.assert_concepts_edge_labels(
                                root, [source_edges[e.get("data-edge-id")][1 + language_index]
                                       for e in drawn_edges])
                    with self.subTest(stems=stems, language=language, theme=theme):
                        self.assertEqual(nodes, set(expected_nodes))
                        self.assertEqual(sorted(edges), sorted(source_edges))

    def test_concepts_reject_each_missing_inline_edge_tag(self):
        for stem in CONCEPT_DIAGRAMS:
            for language in ("", "-ko"):
                for theme in ("light", "dark"):
                    path = ASSETS / f"{stem}{language}-{theme}.svg"
                    root = ET.parse(path).getroot()
                    expected = [e.get("data-label") for e in root.iter() if e.get("data-edge-id")]
                    tags = [t for t in root.findall(f"{SVG}text") if t.get("class") == "arrow-label"]
                    for tag in tags:
                        with self.subTest(asset=path.name, tag="".join(tag.itertext())):
                            index = list(root).index(tag)
                            root.remove(tag)
                            try:
                                # In particular, NO cannot borrow "no" from
                                # "yes, no candidates" or "--no-refresh" in a key.
                                with self.assertRaises(AssertionError):
                                    self.assert_concepts_edge_labels(root, expected)
                            finally:
                                root.insert(index, tag)

    def test_architecture_judgement_and_english_loop_label(self):
        for language in ("", "-ko"):
            for theme in ("light", "dark"):
                path = ASSETS / f"architecture-build{language}-{theme}.svg"
                with self.subTest(asset=path.name):
                    root = ET.parse(path).getroot()
                    labels = " ".join(" ".join(t.itertext()) for t in root.findall(f".//{SVG}text"))
                    self.assertIn("권장 선택형 AI 판정기" if language else "Recommended, optional AI judge", labels)
                    self.assertIn("작업의 난이도를 판정한다" if language else "Judges task difficulty", labels)
                    self.assertIn("Jev가 최저 기준 안에서" if language else "Jev can adjust tier within its floor", labels)
        for theme in ("light", "dark"):
            path = ASSETS / f"loop-review-{theme}.svg"
            with self.subTest(asset=path.name):
                root = ET.parse(path).getroot()
                loop = [t for t in root.findall(f".//{SVG}text") if t.text == "LOOP"]
                self.assertEqual(len(loop), 1)
                self.assertEqual(loop[0].get("class"), "label")
                self.assertRegex(read(path), r"\.label\s*\{\s*font-size:\s*12px;")

    def test_pages_pick_every_diagram_by_theme_with_alt_matching_desc(self):
        for name, stems in DIAGRAM_PAGES.items():
            page = REPO / name
            with self.subTest(page=name):
                parser = PictureParser()
                parser.feed(read(page))
                self.assertIsNone(parser.current, "unclosed picture")
                self.assertFalse(parser.nested)
                if name in READMES:
                    self.assertTrue(parser.badge_seen)
                    self.assertTrue(parser.banner_before_badges)
                    self.assertEqual(len(parser.pictures), len(stems) + 1)
                    self.assert_desktop_start_capture(page, parser.pictures.pop(1))
                self.assertEqual(len(parser.pictures), len(stems))
                for attrs in parser.outside_images:
                    self.assertIn("badge", attrs.get("src", ""), "a diagram bypasses theme selection")
                for picture, stem in zip(parser.pictures, stems):
                    self.assertEqual([tag for tag, _ in picture], ["source", "img"])
                    source, fallback = (attrs for _, attrs in picture)
                    self.assertEqual(source.get("media"), "(prefers-color-scheme: dark)")
                    self.assertEqual((page.parent / source["srcset"]).resolve(), ASSETS / f"{stem}-dark.svg")
                    self.assertEqual((page.parent / fallback["src"]).resolve(), ASSETS / f"{stem}-light.svg")
                    self.assertTrue(fallback.get("alt"))
                    for theme in ("light", "dark"):
                        root = ET.parse(ASSETS / f"{stem}-{theme}.svg").getroot()
                        self.assertEqual(root.findtext(f"{SVG}desc"), fallback["alt"])

    def assert_desktop_start_capture(self, page, picture):
        self.assertEqual([tag for tag, _ in picture], ["source", "img"])
        source, fallback = (attrs for _, attrs in picture)
        locale = "en" if page.name == "README.md" else "ko"
        light = pathlib.Path(fallback["src"])
        self.assertEqual(light.name, f"start-{locale}.jpg")
        self.assertEqual(light.parent.parent, pathlib.Path("docs/assets"))
        self.assertRegex(light.parent.name, r"^desktop-v\d+\.\d+\.\d+$")
        self.assertEqual(source.get("media"), "(prefers-color-scheme: dark)")
        self.assertTrue(fallback.get("alt"))
        dark = light.with_name(f"start-dark-{locale}.jpg")
        self.assertEqual(pathlib.Path(source["srcset"]), dark)
        for image in (light, dark):
            with (page.parent / image).open("rb") as capture:
                self.assertEqual(capture.read(3), b"\xff\xd8\xff")

    def test_readmes_and_new_pages_have_no_mermaid_and_all_anchors_resolve(self):
        names = [*DIAGRAM_PAGES, "docs/commands.md", "docs/ko/commands.md"]
        for name in names:
            page = REPO / name
            self.assertNotRegex(read(page), r"```\s*mermaid")
            for _, line in prose_lines(read(page)):
                for target in LINK.findall(line):
                    path, _, anchor = target.partition("#")
                    if not anchor or re.match(r"[a-z]+:", target):
                        continue
                    other = page.parent / path if path else page
                    with self.subTest(page=name, target=target):
                        self.assertTrue(other.is_file())
                        self.assertIn(anchor, heading_anchors(read(other)))


if __name__ == "__main__":
    unittest.main()
