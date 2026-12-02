// 한국어: GitHub 스킬 출처 해석 — owner/repo/folder 줄임말과 github.com 저장소·폴더·SKILL.md 링크를 검토할 폴더나 스킬을 찾을 저장소로 바꾸고, 링크가 이름 붙인 브랜치·태그·커밋을 숨기지 않고 그대로 넘긴다.
import type { MessageId } from "./i18n";

/** A skill folder to review: the repository as `owner/repo`, the folder in it, and the branch, tag or commit a link named. */
export interface FolderSource {
  readonly kind: "folder";
  readonly repo: string;
  readonly path: string;
  /** `null` for the default branch. A name is reviewed only when core finds it at the default branch's current commit. */
  readonly ref: string | null;
}

/** A repository to look for skill folders in, at the default branch or at the branch, tag or commit a link named. */
export interface RepositorySource {
  readonly kind: "repository";
  readonly repo: string;
  readonly ref: string | null;
}

export type GitHubSource = FolderSource | RepositorySource;

/**
 * What the box cannot read, as the sentence shown for it. Its places are filled with the shorthand's format
 * (`{format}`), the folder and file link shapes (`{tree}`, `{blob}`) and the link prefix (`{prefix}`).
 */
export const SOURCE_PROBLEMS = {
  shape: "Enter a GitHub skill folder as {format}, or paste a GitHub link to a repository, a folder or a SKILL.md file.",
  link: "OAH reads GitHub links to a repository, a folder ({tree}) or a SKILL.md file ({blob}).",
  https: "Paste the GitHub link as it is, starting with {prefix}.",
  file: "A file link must end in SKILL.md or be a plugin manifest at the repository root. Paste the link of the skill's folder, its SKILL.md or the manifest.",
  root: "SKILL.md is at the repository root. OAH reviews a skill in its own folder.",
} as const satisfies Record<string, MessageId>;

export type SourceProblem = (typeof SOURCE_PROBLEMS)[keyof typeof SOURCE_PROBLEMS];

export type ParsedSource =
  | { readonly ok: true; readonly source: GitHubSource }
  | { readonly ok: false; readonly message: SourceProblem };

/** The root-relative plugin manifests core recognizes; a blob link to one of them names the repository, not a folder. */
const PLUGIN_MANIFESTS: ReadonlySet<string> = new Set([
  ".claude-plugin/plugin.json",
  ".claude-plugin/marketplace.json",
  ".codex-plugin/plugin.json",
  ".agents/plugins/marketplace.json",
  "gemini-extension.json",
  ".github/plugin/plugin.json",
  ".github/plugin/marketplace.json",
  ".cursor-plugin/plugin.json",
  ".cursor-plugin/marketplace.json",
]);

const SCHEME = /^[a-z][a-z\d+.-]*:\/\//i;
const BARE_HOST = /^(?:www\.)?github\.com(?:\/|$)/i;
const FULL_COMMIT = /^[\da-f]{40}$/i;

function problem(kind: keyof typeof SOURCE_PROBLEMS): ParsedSource {
  return { ok: false, message: SOURCE_PROBLEMS[kind] };
}

function found(source: GitHubSource): ParsedSource {
  return { ok: true, source };
}

/**
 * Reads `owner/repo/folder` (the folder may be nested) or an https://github.com link to a repository
 * (`owner/repo`, `.git` allowed), a folder (`/tree/<ref>/<folder>`, or `/tree/<ref>` for the whole repository) or a
 * skill file (`/blob/<ref>/<folder>/SKILL.md`) or a recognized root plugin manifest (the repository is then listed). A `tree` link always names a folder, even one literally named
 * `SKILL.md`; only a `blob` link names the file, whose folder is reviewed. A link's ref is the single path segment
 * after `tree` or `blob`; `HEAD` means the default branch. The query and the fragment of a link are not part of what
 * it names.
 */
export function parseSource(input: string): ParsedSource {
  const text = input.trim();
  if (SCHEME.test(text) || BARE_HOST.test(text)) return parseLink(text);
  const parts = text.split("/");
  if (parts.length < 3 || parts.some((part) => part === "" || /\s/.test(part))) return problem("shape");
  return found({ kind: "folder", repo: parts.slice(0, 2).join("/"), path: parts.slice(2).join("/"), ref: null });
}

function parseLink(text: string): ParsedSource {
  let url: URL;
  try {
    url = new URL(SCHEME.test(text) ? text : `https://${text}`);
  } catch {
    return problem("link");
  }
  const host = url.hostname.toLowerCase();
  if (host !== "github.com" && host !== "www.github.com") return problem("link");
  if (url.protocol !== "https:") return problem("https");
  if (url.username !== "" || url.password !== "" || url.port !== "") return problem("link");
  const trimmed = url.pathname.replace(/^\/+/, "").replace(/\/+$/, "");
  const segments: string[] = [];
  for (const piece of trimmed === "" ? [] : trimmed.split("/")) {
    let segment: string;
    try {
      segment = decodeURIComponent(piece);
    } catch {
      return problem("link");
    }
    // An empty segment, or one that hides a slash, would name a different folder than the link shows.
    if (segment === "" || segment.includes("/")) return problem("link");
    segments.push(segment);
  }
  const [owner, name, kind, ref, ...rest] = segments;
  if (owner === undefined || name === undefined) return problem("link");
  if (segments.length === 2) return found({ kind: "repository", repo: `${owner}/${name.replace(/\.git$/i, "")}`, ref: null });
  if ((kind !== "tree" && kind !== "blob") || ref === undefined) return problem("link");
  const repo = `${owner}/${name}`;
  const named = ref === "HEAD" ? null : ref;
  if (kind === "tree") {
    return found(rest.length > 0 ? { kind: "folder", repo, path: rest.join("/"), ref: named } : { kind: "repository", repo, ref: named });
  }
  if (PLUGIN_MANIFESTS.has(rest.join("/"))) return found({ kind: "repository", repo, ref: named });
  if (rest.at(-1) !== "SKILL.md") return problem("file");
  if (rest.length === 1) return problem("root");
  return found({ kind: "folder", repo, path: rest.slice(0, -1).join("/"), ref: named });
}

/** A full commit ID shortened the way GitHub shows it; any other ref as it is. */
export function shortRef(ref: string): string {
  return FULL_COMMIT.test(ref) ? ref.slice(0, 7) : ref;
}
