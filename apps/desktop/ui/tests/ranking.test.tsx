// 한국어: GitHub 오늘의 인기 저장소 순위 테스트 — 열 때 forceRefresh=false 로 한 번 읽기, 하루 주기(코어가 준 시각의 단발 타이머) 자동 읽기, 버튼의 즉시 읽기, 숨김·이탈 시 중지, 실패 시 마지막 목록 유지와 하루 미룸, 정확한 저장소 링크 (가짜 시계·가짜 전송 계층만 사용).
import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { App } from "../src/App";
import { RANKING_FALLBACK_MS, repositoryUrl } from "../src/githubRanking";
import type { GithubTrendingDto, RepositoryDto } from "../src/pluginContract";
import { button, click, flush, mount, unmount } from "./support/dom";
import { createFakeTransport, deferred } from "./support/fakeTransport";

let visibility: DocumentVisibilityState = "visible";

const NOW = Date.UTC(2026, 11, 2, 1, 0, 0);
const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

beforeEach(() => {
  visibility = "visible";
  Object.defineProperty(document, "visibilityState", { configurable: true, get: () => visibility });
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "setInterval", "clearInterval", "Date"] });
  vi.setSystemTime(NOW);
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

/** A live answer read at `at`; core says the next automatic read is due a day after it unless a test says otherwise. */
const live = (repositories: RepositoryDto[], at = NOW, next: number | null = at + DAY): GithubTrendingDto => ({
  status: "live",
  fetched_at_ms: at,
  next_refresh_at_ms: next,
  message: null,
  repositories,
});

const unavailable = (message: string, next: number | null = null): GithubTrendingDto => ({
  status: "unavailable",
  fetched_at_ms: null,
  next_refresh_at_ms: next,
  message,
  repositories: [],
});

const names = () => [...document.querySelectorAll(".ranking-row")].map((node) => node.getAttribute("data-repo"));
const reads = (t: ReturnType<typeof createFakeTransport>) => t.calls.filter((call) => call === "github_trending").length;

async function tick(ms: number) {
  await act(async () => {
    vi.advanceTimersByTime(ms);
  });
  await flush();
}

async function setVisibility(next: DocumentVisibilityState) {
  visibility = next;
  await act(async () => {
    document.dispatchEvent(new Event("visibilitychange"));
  });
  await flush();
}

describe("today's GitHub ranking", () => {
  it("sits after the skill and plugin search panels in reading and tab order, inside the same column", async () => {
    const t = createFakeTransport();
    t.override.githubTrending = async () => live([repo(1, "alpha/one")]);
    await mount(<App transport={t} initialPage="explore" />);
    const ranking = document.querySelector(".discovery-ranking")!;
    for (const panel of document.querySelectorAll(".discovery-panel")) {
      expect(panel.compareDocumentPosition(ranking) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    }
    expect(ranking.parentElement).toBe(document.querySelector(".discovery"));
  });

  it("reads once on opening without forcing, and shows source, last successful refresh, rank and details", async () => {
    const t = createFakeTransport();
    t.override.githubTrending = async () => live([repo(1, "alpha/one"), repo(2, "beta/two", { language: null, stars_today: null })]);
    await mount(<App transport={t} initialPage="explore" />);
    expect(reads(t)).toBe(1);
    expect(t.trendingRequests).toEqual([{ force_refresh: false }]);
    const ranking = document.querySelector(".ranking")!;
    expect(ranking.querySelector("h2")?.textContent).toBe("Today on GitHub");
    expect(ranking.querySelector(".ranking-source")?.textContent).toContain("GitHub Trending");
    expect(ranking.querySelector(".ranking-source")?.textContent).toContain("automatically once a day");
    expect(ranking.querySelector(".ranking-source")?.textContent).toContain("Refresh now updates it immediately");
    expect(ranking.querySelector(".ranking-updated")?.textContent).toMatch(/^Last successful refresh: /);
    expect(names()).toEqual(["alpha/one", "beta/two"]);
    const first = document.querySelector('[data-repo="alpha/one"]')!;
    expect(first.querySelector(".ranking-rank")?.textContent).toBe("#1");
    expect(first.querySelector(".ranking-facts")?.textContent).toBe("Rust · 100 stars today");
    expect(document.querySelector('[data-repo="beta/two"] .ranking-facts')).toBeNull();
  });

  it("makes no call during the old minute window or the day, then reads once at core's deadline and shows the changed order", async () => {
    const t = createFakeTransport();
    let answer = live([repo(1, "alpha/one"), repo(2, "beta/two"), repo(3, "gamma/three")]);
    t.override.githubTrending = async () => answer;
    await mount(<App transport={t} initialPage="explore" />);
    const beta = document.querySelector('[data-repo="beta/two"]');
    answer = live([repo(1, "gamma/three"), repo(2, "beta/two"), repo(3, "delta/four")], NOW + DAY);
    await tick(MINUTE * 5);
    expect(reads(t)).toBe(1);
    await tick(DAY - MINUTE * 5 - 1);
    expect(reads(t)).toBe(1);
    await tick(1);
    expect(reads(t)).toBe(2);
    expect(t.trendingRequests).toEqual([{ force_refresh: false }, { force_refresh: false }]);
    expect(names()).toEqual(["gamma/three", "beta/two", "delta/four"]);
    expect(document.querySelector('[data-repo="gamma/three"] .ranking-rank')?.textContent).toBe("#1");
    expect(document.querySelector('[data-repo="beta/two"]')).toBe(beta);
    // The new deadline is another day away.
    await tick(DAY - 1);
    expect(reads(t)).toBe(2);
    await tick(1);
    expect(reads(t)).toBe(3);
  });

  it("refreshes at once on the button before the limit, forcing the read, and restarts the day from its answer", async () => {
    const t = createFakeTransport();
    let answer = live([repo(1, "alpha/one")]);
    t.override.githubTrending = async () => answer;
    await mount(<App transport={t} initialPage="explore" />);
    await tick(HOUR);
    answer = live([repo(1, "beta/two")], NOW + HOUR, NOW + HOUR + DAY);
    await click(button("Refresh now"));
    expect(reads(t)).toBe(2);
    expect(t.trendingRequests.at(-1)).toEqual({ force_refresh: true });
    expect(names()).toEqual(["beta/two"]);
    // The first deadline (NOW + DAY) no longer fires; the new one does.
    await tick(DAY - HOUR);
    expect(reads(t)).toBe(2);
    await tick(HOUR);
    expect(reads(t)).toBe(3);
    expect(t.trendingRequests.at(-1)).toEqual({ force_refresh: false });
  });

  it("keeps the last successful list on a failure, marks it stale, defers the next automatic read a day, and recovers on retry", async () => {
    const t = createFakeTransport();
    t.override.githubTrending = async () => live([repo(1, "alpha/one")]);
    await mount(<App transport={t} initialPage="explore" />);
    const updated = document.querySelector(".ranking-updated")?.textContent;

    t.override.githubTrending = async () => {
      throw { code: "OAH_GITHUB_UNREACHABLE", message: "GitHub did not answer.", hint: null };
    };
    await tick(DAY);
    expect(reads(t)).toBe(2);
    expect(names()).toEqual(["alpha/one"]);
    expect(document.querySelector("[data-stale]")?.textContent).toContain("Stale");
    expect(document.querySelector(".ranking-status")?.textContent).toContain("GitHub did not answer.");
    expect(document.querySelector(".ranking-updated")?.textContent).toBe(updated);
    // No retry loop: the call failed before core could name a deadline, so the next automatic read is a day away.
    await tick(DAY - 1);
    expect(reads(t)).toBe(2);

    t.override.githubTrending = async () => unavailable("Rate limited.");
    await click(button("Retry"));
    expect(reads(t)).toBe(3);
    expect(t.trendingRequests.at(-1)).toEqual({ force_refresh: true });
    expect(names()).toEqual(["alpha/one"]);
    expect(document.querySelector(".ranking-status")?.textContent).toContain("Rate limited.");

    t.override.githubTrending = async () => live([repo(1, "beta/two")], NOW + DAY * 2);
    await click(button("Retry"));
    expect(names()).toEqual(["beta/two"]);
    expect(document.querySelector("[data-stale]")).toBeNull();
    expect(button("Refresh now").disabled).toBe(false);
  });

  it("waits a day, with no tight timer loop, when the answer names no deadline or one that has already passed", async () => {
    for (const next of [null, NOW - 1, NOW]) {
      const t = createFakeTransport();
      t.override.githubTrending = async () => live([repo(1, "alpha/one")], NOW, next);
      await mount(<App transport={t} initialPage="explore" />);
      await tick(RANKING_FALLBACK_MS - 1);
      expect(reads(t), String(next)).toBe(1);
      await tick(1);
      expect(reads(t), String(next)).toBe(2);
      await unmount();
    }
  });

  it("uses core's stale rows when it has nothing newer on screen, and shows an error with retry when it has no rows at all", async () => {
    const t = createFakeTransport();
    t.override.githubTrending = async () => unavailable("GitHub could not be reached.");
    await mount(<App transport={t} initialPage="explore" />);
    expect(names()).toEqual([]);
    expect(document.querySelector('.ranking [role="alert"]')?.textContent).toContain("GitHub could not be reached.");

    t.override.githubTrending = async () => ({
      status: "stale",
      fetched_at_ms: Date.UTC(2026, 11, 1, 23, 0, 0),
      next_refresh_at_ms: NOW + HOUR,
      message: "Showing the cached list.",
      repositories: [repo(1, "cached/repo")],
    });
    await click(button("Retry"));
    expect(names()).toEqual(["cached/repo"]);
    expect(document.querySelector("[data-stale]")?.textContent).toContain("Showing the cached list.");
    expect(document.querySelector('.ranking [role="alert"]')).toBeNull();
    // Core's own deadline for the stale answer is followed.
    await tick(HOUR - 1);
    expect(reads(t)).toBe(2);
    await tick(1);
    expect(reads(t)).toBe(3);
  });

  it("shows a loading state first and keeps one read at a time", async () => {
    const t = createFakeTransport();
    const pending = deferred<GithubTrendingDto>();
    t.override.githubTrending = () => pending.promise;
    await mount(<App transport={t} initialPage="explore" />);
    expect(document.querySelector(".ranking-updated")?.textContent).toBe("Loading today's ranking…");
    expect(document.querySelector(".ranking")?.getAttribute("aria-busy")).toBe("true");
    expect(button("Refreshing…").disabled).toBe(true);
    await tick(DAY * 2);
    expect(reads(t)).toBe(1);
    await act(async () => pending.resolve(live([])));
    await flush();
    expect(document.querySelector(".ranking .empty")?.textContent).toBe("GitHub listed no repositories for today.");
  });

  it("holds no timer while hidden, reads once on showing after the due time, and stops when the screen is left", async () => {
    const t = createFakeTransport();
    t.override.githubTrending = async () => live([repo(1, "alpha/one")]);
    await mount(<App transport={t} initialPage="explore" />);
    expect(reads(t)).toBe(1);
    const visibleTimers = vi.getTimerCount();
    await setVisibility("hidden");
    // Whatever else the app keeps, the ranking's one timeout is gone while hidden.
    const otherTimers = vi.getTimerCount();
    expect(otherTimers).toBe(visibleTimers - 1);
    await tick(DAY * 3);
    expect(reads(t)).toBe(1);

    await setVisibility("visible");
    expect(reads(t)).toBe(2);
    expect(t.trendingRequests.at(-1)).toEqual({ force_refresh: false });
    // Hidden and shown again before the next deadline: nothing to read.
    await setVisibility("hidden");
    await setVisibility("visible");
    expect(reads(t)).toBe(2);
    await tick(DAY - 1);
    expect(reads(t)).toBe(2);

    await click(button("Skill Management"));
    await tick(DAY * 3);
    expect(reads(t)).toBe(2);
    expect(vi.getTimerCount()).toBeLessThanOrEqual(otherTimers);
  });

  it("reads once on window focus when the wall clock passed a pending deadline during sleep, not before it, and stops listening on unmount", async () => {
    const t = createFakeTransport();
    t.override.githubTrending = async () => live([repo(1, "alpha/one")]);
    await mount(<App transport={t} initialPage="explore" />);
    const focus = async () => {
      await act(async () => {
        window.dispatchEvent(new Event("focus"));
      });
      await flush();
    };
    // Focus before the live deadline reads nothing.
    await focus();
    expect(reads(t)).toBe(1);
    // Sleep: the wall clock jumps past the deadline while the pending timer never fired.
    vi.setSystemTime(NOW + DAY + MINUTE);
    // A hidden view keeps holding off.
    visibility = "hidden";
    await focus();
    expect(reads(t)).toBe(1);
    visibility = "visible";
    // Focus and visibility together make one request while it is running.
    const pending = deferred<GithubTrendingDto>();
    t.override.githubTrending = () => pending.promise;
    await focus();
    await act(async () => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await focus();
    expect(reads(t)).toBe(2);
    expect(t.trendingRequests.at(-1)).toEqual({ force_refresh: false });
    await act(async () => pending.resolve(live([repo(1, "beta/two")], NOW + DAY + MINUTE, NOW + DAY * 2 + MINUTE)));
    await flush();
    expect(names()).toEqual(["beta/two"]);
    // Cleanup: a due deadline plus a focus after unmount makes no request.
    vi.setSystemTime(NOW + DAY * 3);
    await unmount();
    await act(async () => {
      window.dispatchEvent(new Event("focus"));
    });
    expect(reads(t)).toBe(2);
  });

  it("shows the date with the last successful refresh time", async () => {
    const t = createFakeTransport();
    t.override.githubTrending = async () => live([repo(1, "alpha/one")], Date.UTC(2026, 10, 30, 12, 0, 0));
    await mount(<App transport={t} initialPage="explore" />);
    expect(document.querySelector(".ranking-updated")?.textContent).toMatch(/2026/);
  });

  it("reads again, once, when the screen is opened again", async () => {
    const t = createFakeTransport();
    t.override.githubTrending = async () => live([repo(1, "alpha/one")]);
    await mount(<App transport={t} initialPage="explore" />);
    await click(button("Skill Management"));
    await click(button("Find Skills & Plugins"));
    expect(reads(t)).toBe(2);
    expect(t.trendingRequests).toEqual([{ force_refresh: false }, { force_refresh: false }]);
  });

  it("links each row to its exact GitHub repository and opens it through the app", async () => {
    const t = createFakeTransport();
    t.override.githubTrending = async () => live([repo(1, "Owner-1/repo.name_x"), repo(2, "javascript:alert(1)/x"), repo(3, "a/b/c")]);
    await mount(<App transport={t} initialPage="explore" />);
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
