// 한국어: GitHub 오늘의 인기 저장소 순위 — 화면을 열 때 읽고(코어 캐시가 하루 한 번만 실제 요청), 보이는 동안 코어가 알려 준 시각에 한 번만 자동으로 다시 읽으며, 버튼은 즉시 새로 읽는다. 실패하면 마지막 성공 목록을 오래된 것으로 표시해 두고, 행을 누르면 검증한 github.com 저장소만 시스템 브라우저로 연다.
import { useEffect, useId, useRef, useState, type ReactNode } from "react";
import type { ErrorDto } from "./contract";
import { placed } from "./explore";
import { CoreText, useI18n, type Locale } from "./i18n";
import type { GithubTrendingDto, RepositoryDto } from "./pluginContract";
import { toErrorDto, type Transport } from "./transport/types";

/** How long the next automatic read waits when core gave no usable deadline or the call failed before core answered. */
export const RANKING_FALLBACK_MS = 24 * 60 * 60 * 1000;

/** The longest delay a timer accepts; a farther deadline is armed again when this one fires. */
const MAX_TIMEOUT_MS = 2 ** 31 - 1;

const OWNER = /^[A-Za-z\d](?:[A-Za-z\d]|-(?=[A-Za-z\d])){0,38}$/;
const NAME = /^[A-Za-z\d._-]{1,100}$/;

/** The exact https://github.com address of `owner/name`, or `null` when the text is not a valid repository name. */
export function repositoryUrl(fullName: string): string | null {
  const parts = fullName.split("/");
  if (parts.length !== 2) return null;
  const [owner, name] = parts as [string, string];
  if (!OWNER.test(owner) || !NAME.test(name) || name === "." || name === "..") return null;
  return `https://github.com/${owner}/${name}`;
}

export interface Ranking {
  /** The rows on screen: the newest successful read's, kept through later failures. `null` before any. */
  readonly repositories: readonly RepositoryDto[] | null;
  /** When the rows on screen were read from GitHub. */
  readonly fetchedAt: number | null;
  /** The rows on screen are not from the latest attempt, which failed. */
  readonly stale: boolean;
  /** Why the latest attempt failed; `null` after a successful one. */
  readonly problem: ErrorDto | null;
  readonly loading: boolean;
}

const INITIAL: Ranking = { repositories: null, fetchedAt: null, stale: false, problem: null, loading: true };

/** A failed answer from core carries only a sentence; no code is made up for it. */
const NO_ROWS: ErrorDto = { code: "", message: "GitHub's ranking could not be read.", hint: null };

/** The next state after one answer: newer rows replace older ones, and a failure never removes rows. */
export function settleRanking(previous: Ranking, answer: GithubTrendingDto, now: number): Ranking {
  if (answer.status === "live") {
    return { repositories: answer.repositories, fetchedAt: answer.fetched_at_ms ?? now, stale: false, problem: null, loading: false };
  }
  const problem: ErrorDto = answer.message ? { ...NO_ROWS, message: answer.message } : NO_ROWS;
  const offered = answer.status === "stale" && answer.repositories.length > 0 ? answer : null;
  const newer = offered !== null && (previous.fetchedAt === null || (offered.fetched_at_ms ?? 0) > previous.fetchedAt);
  const repositories = newer ? offered.repositories : previous.repositories;
  const fetchedAt = newer ? offered.fetched_at_ms : previous.fetchedAt;
  return { repositories, fetchedAt, stale: repositories !== null, problem, loading: false };
}

function failRanking(previous: Ranking, error: ErrorDto): Ranking {
  return { ...previous, stale: previous.repositories !== null, problem: error, loading: false };
}

/**
 * Reads the ranking when mounted (core's cache answers without a request unless a day has passed), then once at the
 * deadline core returns while the document is visible: one timeout at a time, no polling. A hidden document or an
 * unmounted screen holds no timer; showing the document or focusing the window reads once if the deadline has passed (a sleeping Mac pauses the timer). A failed call, or
 * an answer without a future deadline, defers the next automatic read by a day. Only the button forces a fresh read.
 * One read at a time.
 */
export function useGithubRanking(transport: Transport): { ranking: Ranking; refresh: () => void } {
  const [ranking, setRanking] = useState<Ranking>(INITIAL);
  const refreshRef = useRef<() => void>(() => undefined);
  useEffect(() => {
    let alive = true;
    let busy = false;
    /** When the next automatic read is due; `null` while a read is running or before the first answer. */
    let deadline: number | null = null;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const stop = () => {
      if (timer !== undefined) clearTimeout(timer);
      timer = undefined;
    };
    const arm = () => {
      stop();
      if (!alive || busy || deadline === null || document.visibilityState === "hidden") return;
      timer = setTimeout(due, Math.min(Math.max(0, deadline - Date.now()), MAX_TIMEOUT_MS));
    };
    const due = () => {
      timer = undefined;
      if (deadline !== null && Date.now() < deadline) arm();
      else run(false);
    };
    const finish = (next: number | null | undefined) => {
      busy = false;
      const now = Date.now();
      deadline = typeof next === "number" && next > now ? next : now + RANKING_FALLBACK_MS;
      arm();
    };
    const run = (force: boolean) => {
      if (!alive || busy) return;
      busy = true;
      stop();
      setRanking((previous) => (previous.loading ? previous : { ...previous, loading: true }));
      transport.githubTrending({ force_refresh: force }).then(
        (answer) => {
          if (!alive) return;
          finish(answer.next_refresh_at_ms);
          setRanking((previous) => settleRanking(previous, answer, Date.now()));
        },
        (error: unknown) => {
          if (!alive) return;
          finish(null);
          setRanking((previous) => failRanking(previous, toErrorDto(error)));
        },
      );
    };
    // Visibility and window focus both mean "the user is back": a Mac that slept leaves the timer paused past its deadline.
    const onReturn = () => {
      if (document.visibilityState === "hidden") {
        stop();
        return;
      }
      if (deadline !== null && Date.now() >= deadline) run(false);
      else arm();
    };
    refreshRef.current = () => run(true);
    run(false);
    document.addEventListener("visibilitychange", onReturn);
    window.addEventListener("focus", onReturn);
    return () => {
      alive = false;
      stop();
      document.removeEventListener("visibilitychange", onReturn);
      window.removeEventListener("focus", onReturn);
      refreshRef.current = () => undefined;
    };
  }, [transport]);
  return { ranking, refresh: () => refreshRef.current() };
}

function clock(locale: Locale, at: number): string {
  return new Intl.DateTimeFormat(locale === "ko" ? "ko-KR" : "en-US", { dateStyle: "medium", timeStyle: "medium" }).format(at);
}

function RankingRow({ repository, onOpen }: { repository: RepositoryDto; onOpen: (fullName: string) => void }) {
  const { t, locale } = useI18n();
  const detailsId = useId();
  const url = repositoryUrl(repository.full_name);
  const [owner, name] = repository.full_name.split("/");
  const facts: ReactNode[] = [];
  if (repository.language) facts.push(<span key="language" translate="no">{repository.language}</span>);
  if (repository.stars_today !== null) {
    facts.push(<span key="stars">{placed(t, "{count} stars today", { count: repository.stars_today.toLocaleString(locale === "ko" ? "ko-KR" : "en-US") })}</span>);
  }
  return (
    <li className="ranking-row" data-repo={repository.full_name}>
      <span className="ranking-rank">{t("#{rank}", { rank: repository.rank })}</span>
      <div className="ranking-body">
        {url ? (
          <a
            className="ranking-link"
            href={url}
            aria-describedby={detailsId}
            onClick={(event) => {
              event.preventDefault();
              onOpen(repository.full_name);
            }}
            // A middle click would open the address inside the app window; the system browser is the only way out.
            onAuxClick={(event) => event.preventDefault()}
          >
            <span translate="no">{owner}/</span>
            <strong translate="no">{name}</strong>
          </a>
        ) : (
          <span className="ranking-invalid">
            <span translate="no">{repository.full_name}</span> <span className="muted">{t("(not a GitHub repository name; no link)")}</span>
          </span>
        )}
        <div id={detailsId}>
          {repository.description ? <p className="ranking-description" translate="no">{repository.description}</p> : null}
          {facts.length > 0 ? <p className="ranking-facts muted">{facts.flatMap((fact, index) => (index === 0 ? [fact] : [" · ", fact]))}</p> : null}
        </div>
      </div>
    </li>
  );
}

/** Today's GitHub ranking: source, last successful refresh, a stale mark, retry, and rows that open their repository. */
export function GithubRanking({ transport }: { transport: Transport }) {
  const { t, locale } = useI18n();
  const headingId = useId();
  const { ranking, refresh } = useGithubRanking(transport);
  const [openProblem, setOpenProblem] = useState<{ repo: string; error: ErrorDto } | null>(null);
  const { repositories, fetchedAt, stale, problem, loading } = ranking;
  const open = (fullName: string) => {
    setOpenProblem(null);
    transport.openGithubRepository({ full_name: fullName }).catch((error: unknown) => setOpenProblem({ repo: fullName, error: toErrorDto(error) }));
  };
  const failed = problem !== null;
  return (
    <section className="ranking" aria-labelledby={headingId} aria-busy={loading}>
      <div className="ranking-head">
        <h2 id={headingId}>{t("Today on GitHub")}</h2>
        <button type="button" className="ranking-refresh" onClick={refresh} disabled={loading}>
          {loading ? t("Refreshing…") : failed ? t("Retry") : t("Refresh now")}
        </button>
      </div>
      <p className="muted ranking-source">
        {placed(t, "Source: {source}, today's public repositories, read without an account. Refreshes automatically once a day, and Refresh now updates it immediately.", {
          source: "GitHub Trending",
        })}
      </p>
      <p className="ranking-updated">
        {fetchedAt !== null
          ? placed(t, "Last successful refresh: {time}", { time: clock(locale, fetchedAt) })
          : loading
            ? t("Loading today's ranking…")
            : t("No successful refresh yet.")}
      </p>
      <div className="ranking-status" role="status" aria-live="polite">
        {stale && problem ? (
          <p className="ranking-stale" data-stale="">
            <strong>{t("Stale")}</strong> {t("The latest refresh failed. Showing the last successful list.")}{" "}
            <span className="muted">
              <CoreText text={problem.message} />
            </span>
          </p>
        ) : null}
      </div>
      {repositories === null && problem && !loading ? (
        <div className="error-box" role="alert">
          {problem.code ? <strong translate="no">{problem.code}</strong> : null}
          <p>
            <CoreText text={problem.message} />
          </p>
        </div>
      ) : null}
      {repositories !== null && repositories.length === 0 ? <p className="empty">{t("GitHub listed no repositories for today.")}</p> : null}
      {repositories !== null && repositories.length > 0 ? (
        <ol className="ranking-list" aria-labelledby={headingId} data-stale={stale ? "" : undefined}>
          {repositories.map((repository) => (
            <RankingRow key={repository.full_name} repository={repository} onOpen={open} />
          ))}
        </ol>
      ) : null}
      {openProblem ? (
        <div className="error-box" role="alert">
          <p>{placed(t, "Could not open {repo}.", { repo: openProblem.repo })}</p>
          <p>
            <strong translate="no">{openProblem.error.code}</strong> <CoreText text={openProblem.error.message} />
          </p>
        </div>
      ) : null}
    </section>
  );
}
