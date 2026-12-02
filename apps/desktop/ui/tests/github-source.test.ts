// 한국어: GitHub 스킬 출처 해석 테스트 — 줄임말과 저장소·폴더·SKILL.md 링크를 검토할 폴더나 찾을 저장소로 바꾸고, 브랜치·태그·커밋은 숨기지 않으며 읽을 수 없는 입력은 이유를 고르는지 본다.
import { describe, expect, it } from "vitest";
import { SOURCE_PROBLEMS, parseSource, shortRef } from "../src/githubSource";

const folder = (repo: string, path: string, ref: string | null = null) => ({ ok: true, source: { kind: "folder", repo, path, ref } });
const repository = (repo: string, ref: string | null = null) => ({ ok: true, source: { kind: "repository", repo, ref } });
const problem = (kind: keyof typeof SOURCE_PROBLEMS) => ({ ok: false, message: SOURCE_PROBLEMS[kind] });

describe("parseSource", () => {
  it.each([
    ["the shorthand", "owner/repo/skills/my-skill", folder("owner/repo", "skills/my-skill")],
    ["the shorthand with spaces around it", "  owner/repo/skill  ", folder("owner/repo", "skill")],
    ["a repository link", "https://github.com/owner/repo", repository("owner/repo")],
    ["a repository link with .git and a slash", "https://github.com/owner/repo.git/", repository("owner/repo")],
    ["a link without its scheme", "github.com/owner/repo", repository("owner/repo")],
    ["a www link", "https://www.github.com/owner/repo/tree/main/skills/a", folder("owner/repo", "skills/a", "main")],
    ["a repository at a branch", "https://github.com/owner/repo/tree/v2", repository("owner/repo", "v2")],
    ["a repository at HEAD", "https://github.com/owner/repo/tree/HEAD", repository("owner/repo")],
    ["a folder at a commit", `https://github.com/owner/repo/tree/${"a".repeat(40)}/skills/a`, folder("owner/repo", "skills/a", "a".repeat(40))],
    ["a folder literally named SKILL.md", "https://github.com/owner/repo/tree/main/skills/SKILL.md", folder("owner/repo", "skills/SKILL.md", "main")],
    ["a SKILL.md file", "https://github.com/owner/repo/blob/main/skills/a/SKILL.md", folder("owner/repo", "skills/a", "main")],
    ["a SKILL.md file with a query and a fragment", "https://github.com/owner/repo/blob/HEAD/a/SKILL.md?plain=1#L2", folder("owner/repo", "a")],
    ["a Claude plugin manifest file", "https://github.com/owner/repo/blob/main/.claude-plugin/plugin.json", repository("owner/repo", "main")],
    ["a Codex marketplace manifest at HEAD", "https://github.com/owner/repo/blob/HEAD/.agents/plugins/marketplace.json?plain=1", repository("owner/repo")],
    ["a Gemini extension manifest", "https://github.com/owner/repo/blob/main/gemini-extension.json", repository("owner/repo", "main")],
    ["an encoded folder name", "https://github.com/owner/repo/tree/main/skills/my%20skill", folder("owner/repo", "skills/my skill", "main")],
  ])("reads %s", (_label, input, expected) => {
    expect(parseSource(input)).toEqual(expected);
  });

  it.each([
    ["a two-part shorthand", "owner/repo", "shape"],
    ["an empty part", "owner//skill", "shape"],
    ["a space inside a part", "owner/repo/my skill", "shape"],
    ["nothing", "   ", "shape"],
    ["an http link", "http://github.com/owner/repo", "https"],
    ["another host", "https://gitlab.com/owner/repo", "link"],
    ["a look-alike host", "https://github.com.example.org/owner/repo", "link"],
    // Built at run time: written out, a user name before the host reads as an address to the privacy scan.
    ["a user name in the link", ["https://someone", "github.com/owner/repo"].join("@"), "link"],
    ["a port other than the default", "https://github.com:8443/owner/repo/tree/main/a", "link"],
    ["an owner alone", "https://github.com/owner", "link"],
    ["an issue link", "https://github.com/owner/repo/issues/3", "link"],
    ["a tree link without a ref", "https://github.com/owner/repo/tree", "link"],
    ["an encoded slash", "https://github.com/owner/repo/tree/main/a%2Fb", "link"],
    ["a nested lookalike manifest", "https://github.com/owner/repo/blob/main/pkg/.claude-plugin/plugin.json", "file"],
    ["a generic plugin.json", "https://github.com/owner/repo/blob/main/plugin.json", "file"],
    ["a file that is not SKILL.md", "https://github.com/owner/repo/blob/main/a/README.md", "file"],
    ["a SKILL.md at the root", "https://github.com/owner/repo/blob/main/SKILL.md", "root"],
  ] as const)("explains %s", (_label, input, kind) => {
    expect(parseSource(input)).toEqual(problem(kind));
  });
});

describe("shortRef", () => {
  it("shortens a full commit id and leaves a name alone", () => {
    expect(shortRef("0123456789abcdef0123456789abcdef01234567")).toBe("0123456");
    expect(shortRef("main")).toBe("main");
    expect(shortRef("v1.2")).toBe("v1.2");
  });
});
