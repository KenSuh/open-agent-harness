use super::*;
use crate::net::{RecordingTransport, Response};
use std::sync::Arc;
use tempfile::TempDir;

const FIRST: &str = r#"<article class='Box-row'>
<div><h2 class='f5'>Sorry, something went wrong.</h2><a href='/sponsors/oah'>Sponsor</a></div>
<h2 class='h3'><a class='Link' href='/oah/First_Repo'><span>oah /</span>First_Repo</a></h2>
<p class='col-9'>Build &amp; share <strong>tools</strong>.</p>
<span itemprop='programmingLanguage'>Rust</span><span class='float-sm-right'><svg></svg>1,234 stars today</span>
</article>"#;
const SECOND: &str = r#"<article class='Box-row'><h2><a href='/other/second'>repo</a></h2>
<span class='float-sm-right'>1 star today</span></article>"#;

fn page(rows: &str) -> String {
    format!("<main><h1>Trending</h1><div class='Box'><div>{rows}</div></div></main>")
}

fn session(transport: &Arc<RecordingTransport>, path: &Path) -> Session {
    Session::with_transport(
        Env::new(path)
            .unwrap()
            .with("OAH_HOME", path)
            .with("GITHUB_TOKEN", "fixture-secret"),
        transport.clone(),
    )
}

fn at(session: &Session, force_refresh: bool, now: Instant, wall: SystemTime) -> GitHubTrendingDto {
    refresh(session, GitHubTrendingReq { force_refresh }, || (now, wall))
}

#[test]
fn daily_attempts_survive_restarts_and_a_forced_refresh_recovers_stale_rows() {
    let home = TempDir::new().unwrap();
    let transport = Arc::new(RecordingTransport::new());
    let t = Instant::now();
    let wall = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    let day = Duration::from_secs(86_400);
    let tick = Duration::from_millis(1);
    transport.answer(
        trending::DAILY_URL,
        Response::new(200, page(&format!("{FIRST}{SECOND}"))),
    );
    let live = at(&session(&transport, home.path()), false, t, wall);
    assert_eq!(live.status, TrendingStatus::Live);
    assert_eq!(live.fetched_at_ms, Some(1_800_000_000_000));
    assert_eq!(live.next_refresh_at_ms, Some(1_800_086_400_000));
    assert_eq!(
        live.repositories,
        vec![
            GitHubRepositoryDto {
                rank: 1,
                full_name: "oah/First_Repo".to_owned(),
                description: Some("Build & share tools.".to_owned()),
                language: Some("Rust".to_owned()),
                stars_today: Some(1234)
            },
            GitHubRepositoryDto {
                rank: 2,
                full_name: "other/second".to_owned(),
                description: None,
                language: None,
                stars_today: Some(1)
            },
        ]
    );
    let request = transport.requests().pop().unwrap();
    assert_eq!(request.header_value("authorization"), None);
    assert_eq!(request.header_value("cookie"), None);

    transport.answer(trending::DAILY_URL, Response::new(429, Vec::new()));
    let restarted = session(&transport, home.path());
    assert_eq!(
        at(&restarted, false, t + day - tick, wall + day - tick),
        live
    );
    assert_eq!(transport.requests().len(), 1);
    let stale = at(&restarted, false, t + day, wall + day);
    assert_eq!(stale.status, TrendingStatus::Stale);
    assert_eq!(stale.fetched_at_ms, live.fetched_at_ms);
    assert_eq!(stale.repositories, live.repositories);
    assert_eq!(stale.next_refresh_at_ms, Some(1_800_172_800_000));
    assert!(stale.message.is_some());
    let after_failure = session(&transport, home.path());
    assert_eq!(
        at(&after_failure, false, t + day + tick, wall + day + tick),
        stale
    );
    assert_eq!(transport.requests().len(), 2);

    transport.answer(
        trending::DAILY_URL,
        Response::new(200, page(&format!("{SECOND}{FIRST}"))),
    );
    let updated = at(&after_failure, true, t + day + tick, wall + day + tick);
    assert_eq!(transport.requests().len(), 3);
    assert_eq!(updated.status, TrendingStatus::Live);
    assert_eq!(updated.fetched_at_ms, Some(1_800_086_400_001));
    assert_eq!(updated.next_refresh_at_ms, Some(1_800_172_800_001));
    assert!(updated.message.is_none());
    assert_eq!(
        updated
            .repositories
            .into_iter()
            .map(|row| (row.rank, row.full_name))
            .collect::<Vec<_>>(),
        [
            (1, "other/second".to_owned()),
            (2, "oah/First_Repo".to_owned())
        ]
    );
}

#[test]
fn elapsed_wall_time_expires_the_cache_when_monotonic_time_pauses_during_sleep() {
    let home = TempDir::new().unwrap();
    let transport = Arc::new(RecordingTransport::new());
    let same_session = session(&transport, home.path());
    let t = Instant::now();
    let wall = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    let hour = Duration::from_secs(3600);
    let day = Duration::from_secs(86_400);
    transport.answer(trending::DAILY_URL, Response::new(200, page(FIRST)));
    let original = at(&same_session, false, t, wall);
    assert_eq!(original.status, TrendingStatus::Live);
    transport.answer(trending::DAILY_URL, Response::new(200, page(SECOND)));

    let before = at(
        &same_session,
        false,
        t + hour,
        wall + day - Duration::from_millis(1),
    );
    assert_eq!(before.repositories, original.repositories);
    assert_eq!(transport.requests().len(), 1);

    let wake = wall + day + hour;
    let refreshed = at(&same_session, false, t + hour, wake);
    assert_eq!(transport.requests().len(), 2);
    assert_eq!(refreshed.fetched_at_ms, unix_ms(wake));
    assert_eq!(refreshed.repositories[0].full_name, "other/second");
    assert_eq!(refreshed.next_refresh_at_ms, unix_ms(wake + day));
    assert_eq!(before.next_refresh_at_ms, original.next_refresh_at_ms);
    assert_eq!(at(&same_session, false, t + hour, wake), refreshed);
    assert_eq!(transport.requests().len(), 2);
}

#[test]
fn a_wall_clock_rollback_cannot_extend_the_monotonic_cooldown() {
    let home = TempDir::new().unwrap();
    let transport = Arc::new(RecordingTransport::new());
    let t = Instant::now();
    let wall = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    let day = Duration::from_secs(86_400);
    let hour = Duration::from_secs(3600);
    transport.answer(trending::DAILY_URL, Response::new(200, page(FIRST)));
    let live = at(&session(&transport, home.path()), false, t, wall);

    let restarted = session(&transport, home.path());
    let rolled_back = at(&restarted, false, t + hour, wall - 2 * day);
    assert_eq!(rolled_back.fetched_at_ms, live.fetched_at_ms);
    assert_eq!(rolled_back.next_refresh_at_ms, unix_ms(wall - day));
    let before_expiry = at(
        &restarted,
        false,
        t + hour + day - Duration::from_millis(1),
        wall - day - Duration::from_millis(1),
    );
    assert_eq!(before_expiry.next_refresh_at_ms, unix_ms(wall - day));
    assert_eq!(transport.requests().len(), 1);

    let expired = at(&restarted, false, t + hour + day, wall - day);
    assert_eq!(expired.fetched_at_ms, unix_ms(wall - day));
    assert_eq!(transport.requests().len(), 2);
}

#[test]
fn invalid_and_oversized_cache_files_fall_back_to_fresh_data() {
    let home = TempDir::new().unwrap();
    let transport = Arc::new(RecordingTransport::new());
    let state = home.path().join("state");
    fs::create_dir(&state).unwrap();
    let path = state.join(CACHE_FILE);
    fs::write(&path, b"{").unwrap();
    transport.answer(trending::DAILY_URL, Response::new(200, page(FIRST)));
    let original = github_trending(
        &session(&transport, home.path()),
        GitHubTrendingReq::default(),
    );
    assert_eq!(original.status, TrendingStatus::Live);

    let mut valid_with_padding = fs::read(&path).unwrap();
    valid_with_padding.resize(usize::try_from(CACHE_LIMIT).unwrap() + 1, b' ');
    fs::write(path, valid_with_padding).unwrap();
    transport.answer(trending::DAILY_URL, Response::new(200, page(SECOND)));
    let fresh = github_trending(
        &session(&transport, home.path()),
        GitHubTrendingReq::default(),
    );
    assert_eq!(fresh.status, TrendingStatus::Live);
    assert_eq!(fresh.repositories[0].full_name, "other/second");
    assert_eq!(transport.requests().len(), 2);
}

#[test]
fn unavailable_state_directory_preserves_the_in_memory_throttle() {
    let home = TempDir::new().unwrap();
    fs::write(home.path().join("state"), b"occupied").unwrap();
    let transport = Arc::new(RecordingTransport::new());
    let session = session(&transport, home.path());
    let t = Instant::now();
    let wall = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    transport.answer(trending::DAILY_URL, Response::new(200, page(FIRST)));

    let live = at(&session, false, t, wall);
    assert_eq!(live.status, TrendingStatus::Live);
    assert_eq!(at(&session, false, t, wall), live);
    assert_eq!(transport.requests().len(), 1);
}

#[test]
fn unrelated_or_changed_markup_does_not_create_a_live_ranking() {
    for content in [
        page("<div>Please sign in</div>"),
        page(&FIRST.replace("/oah/First_Repo", "//elsewhere.example/repo")),
        page(&format!(
            "{FIRST}{}",
            FIRST.replace("First_Repo", "first_repo")
        )),
    ] {
        let home = TempDir::new().unwrap();
        let transport = Arc::new(RecordingTransport::new());
        transport.answer(trending::DAILY_URL, Response::new(200, content));
        let t = Instant::now();
        let wall = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let output = at(&session(&transport, home.path()), false, t, wall);
        assert_eq!(output.status, TrendingStatus::Unavailable);
        assert_eq!(output.fetched_at_ms, None);
        assert_eq!(output.next_refresh_at_ms, Some(1_800_086_400_000));
        assert!(output.repositories.is_empty());
        let reopened = at(&session(&transport, home.path()), false, t, wall);
        assert_eq!(reopened, output);
        assert_eq!(transport.requests().len(), 1);
    }
}
