// 한국어: GitHub 오늘의 인기 저장소 순위 — 화면을 열 때 읽고, 보이는 동안 1분마다 다시 읽고, 실패하면 마지막 성공 목록을 오래된 것으로 표시해 둔다. 행을 누르면 검증한 github.com 저장소만 시스템 브라우저로 연다.
import { useEffect, useId, useRef, useState, type ReactNode } from "react";
import type { ErrorDto } from "./contract";
import { placed } from "./explore";
import { CoreText, useI18n, type Locale } from "./i18n";
import type { GithubTrendingDto, RepositoryDto } from "./pluginContract";
import { toErrorDto, type Transport } from "./transport/types";

/** How often the list is read again while the screen is visible. */
export const RANKING_REFRESH_MS = 60_000;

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
 * Reads the ranking when mounted, then every minute while the document is visible. A hidden document stops the
 * timer; showing it again reads at once when a minute has passed. Unmounting stops everything. One read at a time.
 */
export function useGithubRanking(transport: Transport): { ranking: Ranking; refresh: () => void } {
  const [ranking, setRanking] = useState<Ranking>(INITIAL);
  const refreshRef = useRef<() => void>(() => undefined);
  useEffect(() => {
    let alive = true;
    let busy = false;
    let lastAttempt = 0;
    let timer: ReturnType<typeof setInterval> | undefined;
    const run = () => {
      if (!alive || busy) return;
      busy = true;
      lastAttempt = Date.now();
      setRanking((previous) => (previous.loading ? previous : { ...previous, loading: true }));
      transport.githubTrending().then(
        (answer) => {
          busy = false;
          if (alive) setRanking((previous) => settleRanking(previous, answer, Date.now()));
        },
        (error: unknown) => {
          busy = false;
          if (alive) setRanking((previous) => failRanking(previous, toErrorDto(error)));
        },
      );
    };
    const stop = () => {
      if (timer !== undefined) clearInterval(timer);
      timer = undefined;
    };
    const start = () => {
      stop();
      if (document.visibilityState !== "hidden") timer = setInterval(run, RANKING_REFRESH_MS);
    };
    const onVisibility = () => {
      if (document.visibilityState === "hidden") {
        stop();
        return;
      }
      if (Date.now() - lastAttempt >= RANKING_REFRESH_MS) run();
      start();
    };
    refreshRef.current = run;
    run();
    start();
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      alive = false;
      stop();
      document.removeEventListener("visibilitychange", onVisibility);
      refreshRef.current = () => undefined;
    };
  }, [transport]);
  return { ranking, refresh: () => refreshRef.current() };
}

function clock(locale: Locale, at: number): string {
  return new Intl.DateTimeFormat(locale === "ko" ? "ko-KR" : "en-US", { hour: "2-digit", minute: "2-digit", second: "2-digit" }).format(at);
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
        {placed(t, "Source: {source}, today's public repositories, read without an account. Refreshes every minute while this screen is open.", {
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
