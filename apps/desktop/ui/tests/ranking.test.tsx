// 한국어: GitHub 오늘의 인기 저장소 순위 테스트 — 열 때 읽기, 1분 주기 새로 고침과 순서 변경, 실패 시 마지막 목록 유지와 다시 시도, 숨김·이탈 시 중지, 정확한 저장소 링크 (가짜 전송 계층만 사용).
import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { App } from "../src/App";
import { RANKING_REFRESH_MS, repositoryUrl } from "../src/githubRanking";
import type { GithubTrendingDto, RepositoryDto } from "../src/pluginContract";
import { button, click, flush, mount, unmount } from "./support/dom";
import { createFakeTransport, deferred } from "./support/fakeTransport";

let visibility: DocumentVisibilityState = "visible";

beforeEach(() => {
  visibility = "visible";
  Object.defineProperty(document, "visibilityState", { configurable: true, get: () => visibility });
  vi.useFakeTimers({ toFake: ["setInterval", "clearInterval", "Date"] });
});

afterEach(async () => {
  await unmount();
  vi.useRealTimers();
});

const repo = (rank: number, full_name: string, extra: Partial<RepositoryDto> = {}): RepositoryDto => ({
  rank,
  full_name,
  description: `About ${full_name}`,
  language: "Rust",
  stars_today: 100 * rank,
  ...extra,
});

const live = (repositories: RepositoryDto[], at = Date.UTC(2026, 11, 2, 1, 0, 0)): GithubTrendingDto => ({
  status: "live",
  fetched_at_ms: at,
  message: null,
  repositories,
});

const names = () => [...document.querySelectorAll(".ranking-row")].map((node) => node.getAttribute("data-repo"));
const reads = (t: ReturnType<typeof createFakeTransport>) => t.calls.filter((call) => call === "github_trending").length;

async function tick(ms: number) {
  await act(async () => {
    vi.advanceTimersByTime(ms);
  });
  await flush();
}

describe("today's GitHub ranking", () => {
  it("sits after the skill and plugin search panels in reading and tab order, inside the same column", async () => {
    const t = createFakeTransport();
    t.override.githubTrending = async () => live([repo(1, "alpha/one")]);
    await mount(<App transport={t} />);
    const ranking = document.querySelector(".discovery-ranking")!;
    for (const panel of document.querySelectorAll(".discovery-panel")) {
      expect(panel.compareDocumentPosition(ranking) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    }
    expect(ranking.parentElement).toBe(document.querySelector(".discovery"));
  });

  it("reads on opening and shows source, last successful refresh, rank and details", async () => {
    const t = createFakeTransport();
    t.override.githubTrending = async () => live([repo(1, "alpha/one"), repo(2, "beta/two", { language: null, stars_today: null })]);
    await mount(<App transport={t} />);
    expect(reads(t)).toBe(1);
    const ranking = document.querySelector(".ranking")!;
    expect(ranking.querySelector("h2")?.textContent).toBe("Today on GitHub");
    expect(ranking.querySelector(".ranking-source")?.textContent).toContain("GitHub Trending");
    expect(ranking.querySelector(".ranking-updated")?.textContent).toMatch(/^Last successful refresh: /);
    expect(names()).toEqual(["alpha/one", "beta/two"]);
    const first = document.querySelector('[data-repo="alpha/one"]')!;
    expect(first.querySelector(".ranking-rank")?.textContent).toBe("#1");
    expect(first.querySelector(".ranking-facts")?.textContent).toBe("Rust · 100 stars today");
    expect(document.querySelector('[data-repo="beta/two"] .ranking-facts')).toBeNull();
  });

  it("shows a changed upstream order after the next minute, keeping each row's element", async () => {
    const t = createFakeTransport();
    let answer = live([repo(1, "alpha/one"), repo(2, "beta/two"), repo(3, "gamma/three")]);
    t.override.githubTrending = async () => answer;
    await mount(<App transport={t} />);
    const beta = document.querySelector('[data-repo="beta/two"]');
    answer = live([repo(1, "gamma/three"), repo(2, "beta/two"), repo(3, "delta/four")], Date.UTC(2026, 11, 2, 1, 1, 0));
    await tick(RANKING_REFRESH_MS - 1);
    expect(reads(t)).toBe(1);
    await tick(1);
    expect(reads(t)).toBe(2);
    expect(names()).toEqual(["gamma/three", "beta/two", "delta/four"]);
    expect(document.querySelector('[data-repo="gamma/three"] .ranking-rank')?.textContent).toBe("#1");
    expect(document.querySelector('[data-repo="beta/two"]')).toBe(beta);
  });

  it("keeps the last successful list on a failure, marks it stale, and recovers on retry", async () => {
    const t = createFakeTransport();
    t.override.githubTrending = async () => live([repo(1, "alpha/one")]);
    await mount(<App transport={t} />);
    const updated = document.querySelector(".ranking-updated")?.textContent;

    t.override.githubTrending = async () => {
      throw { code: "OAH_GITHUB_UNREACHABLE", message: "GitHub did not answer.", hint: null };
    };
    await tick(RANKING_REFRESH_MS);
    expect(names()).toEqual(["alpha/one"]);
    expect(document.querySelector("[data-stale]")?.textContent).toContain("Stale");
    expect(document.querySelector(".ranking-status")?.textContent).toContain("GitHub did not answer.");
    expect(document.querySelector(".ranking-updated")?.textContent).toBe(updated);

    t.override.githubTrending = async () => ({ status: "unavailable", fetched_at_ms: null, message: "Rate limited.", repositories: [] });
    await tick(RANKING_REFRESH_MS);
    expect(names()).toEqual(["alpha/one"]);
    expect(document.querySelector(".ranking-status")?.textContent).toContain("Rate limited.");

    t.override.githubTrending = async () => live([repo(1, "beta/two")], Date.UTC(2026, 11, 2, 1, 5, 0));
    await click(button("Retry"));
    expect(names()).toEqual(["beta/two"]);
    expect(document.querySelector("[data-stale]")).toBeNull();
    expect(button("Refresh now").disabled).toBe(false);
  });

  it("uses core's stale rows when it has nothing newer on screen, and shows an error with retry when it has no rows at all", async () => {
    const t = createFakeTransport();
    t.override.githubTrending = async () => ({ status: "unavailable", fetched_at_ms: null, message: "GitHub could not be reached.", repositories: [] });
    await mount(<App transport={t} />);
    expect(names()).toEqual([]);
    expect(document.querySelector('.ranking [role="alert"]')?.textContent).toContain("GitHub could not be reached.");

    t.override.githubTrending = async () => ({
      status: "stale",
      fetched_at_ms: Date.UTC(2026, 11, 1, 23, 0, 0),
      message: "Showing the cached list.",
      repositories: [repo(1, "cached/repo")],
    });
    await click(button("Retry"));
    expect(names()).toEqual(["cached/repo"]);
    expect(document.querySelector("[data-stale]")?.textContent).toContain("Showing the cached list.");
    expect(document.querySelector('.ranking [role="alert"]')).toBeNull();
  });

  it("shows a loading state first and keeps one read at a time", async () => {
    const t = createFakeTransport();
    const pending = deferred<GithubTrendingDto>();
    t.override.githubTrending = () => pending.promise;
    await mount(<App transport={t} />);
    expect(document.querySelector(".ranking-updated")?.textContent).toBe("Loading today's ranking…");
    expect(document.querySelector(".ranking")?.getAttribute("aria-busy")).toBe("true");
    await tick(RANKING_REFRESH_MS);
    expect(reads(t)).toBe(1);
    await act(async () => pending.resolve(live([])));
    await flush();
    expect(document.querySelector(".ranking .empty")?.textContent).toBe("GitHub listed no repositories for today.");
  });

  it("stops while the window is hidden, reads again on showing once a minute has passed, and stops when the screen is left", async () => {
    const t = createFakeTransport();
    t.override.githubTrending = async () => live([repo(1, "alpha/one")]);
    await mount(<App transport={t} />);
    expect(reads(t)).toBe(1);
    visibility = "hidden";
    await act(async () => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await tick(RANKING_REFRESH_MS * 3);
    expect(reads(t)).toBe(1);

    visibility = "visible";
    await act(async () => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await flush();
    expect(reads(t)).toBe(2);
    await tick(RANKING_REFRESH_MS);
    expect(reads(t)).toBe(3);

    await click(button("Skill Management"));
    await tick(RANKING_REFRESH_MS * 2);
    expect(reads(t)).toBe(3);
  });

  it("links each row to its exact GitHub repository and opens it through the app", async () => {
    const t = createFakeTransport();
    t.override.githubTrending = async () => live([repo(1, "Owner-1/repo.name_x"), repo(2, "javascript:alert(1)/x"), repo(3, "a/b/c")]);
    await mount(<App transport={t} />);
    const link = document.querySelector<HTMLAnchorElement>('[data-repo="Owner-1/repo.name_x"] a.ranking-link')!;
    expect(link.getAttribute("href")).toBe("https://github.com/Owner-1/repo.name_x");
    expect(link.textContent).toBe("Owner-1/repo.name_x");
    expect(document.getElementById(link.getAttribute("aria-describedby")!)?.textContent).toContain("About Owner-1/repo.name_x");
    await click(link);
    expect(t.openedRepositories).toEqual(["Owner-1/repo.name_x"]);
    expect(document.querySelector('[data-repo="javascript:alert(1)/x"] a')).toBeNull();
    expect(document.querySelector('[data-repo="a/b/c"] a')).toBeNull();

    t.override.openGithubRepository = async () => {
      throw { code: "OAH_OPEN_REFUSED", message: "Only GitHub repositories open.", hint: null };
    };
    await click(link);
    expect(document.querySelector('.ranking [role="alert"]')?.textContent).toContain("Could not open Owner-1/repo.name_x.");
  });

  it("accepts only owner/name repository names", () => {
    expect(repositoryUrl("octo-org/hello.world")).toBe("https://github.com/octo-org/hello.world");
    for (const bad of ["", "owner", "owner/", "/name", "-owner/name", "owner-/name", "own--er/name", "owner/..", "owner/a b", "a/b/c", "owner/na#me", "o".repeat(40) + "/x"]) {
      expect(repositoryUrl(bad), bad).toBeNull();
    }
  });
});
