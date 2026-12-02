use super::*;
use crate::net::{RecordingTransport, Response};
use crate::paths::Env;
use std::sync::Arc;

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

fn session(transport: &Arc<RecordingTransport>) -> Session {
    let path = std::env::temp_dir();
    Session::with_transport(
        Env::new(path)
            .unwrap()
            .with("GITHUB_TOKEN", "fixture-secret"),
        transport.clone(),
    )
}

#[test]
fn trending_tracks_upstream_order_and_retains_the_last_success_on_failure() {
    let transport = Arc::new(RecordingTransport::new());
    let session = session(&transport);
    let t = Instant::now();
    transport.answer(
        trending::DAILY_URL,
        Response::new(200, page(&format!("{FIRST}{SECOND}"))),
    );
    let live = refresh_at(&session, t);
    assert_eq!(live.status, TrendingStatus::Live);
    assert!(live.fetched_at_ms.is_some());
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
    assert_eq!(refresh_at(&session, t + Duration::from_secs(1)), live);
    assert_eq!(transport.requests().len(), 1);
    let stale = refresh_at(&session, t + MIN_INTERVAL);
    assert_eq!(stale.status, TrendingStatus::Stale);
    assert_eq!(stale.fetched_at_ms, live.fetched_at_ms);
    assert_eq!(stale.repositories, live.repositories);
    assert!(stale.message.is_some());

    transport.answer(
        trending::DAILY_URL,
        Response::new(200, page(&format!("{SECOND}{FIRST}"))),
    );
    let updated = refresh_at(&session, t + 2 * MIN_INTERVAL);
    assert_eq!(updated.status, TrendingStatus::Live);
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
fn unrelated_or_changed_markup_does_not_create_a_live_ranking() {
    for content in [
        page("<div>Please sign in</div>"),
        page(&FIRST.replace("/oah/First_Repo", "//elsewhere.example/repo")),
        page(&format!(
            "{FIRST}{}",
            FIRST.replace("First_Repo", "first_repo")
        )),
    ] {
        let transport = Arc::new(RecordingTransport::new());
        transport.answer(trending::DAILY_URL, Response::new(200, content));
        let output = github_trending(&session(&transport));
        assert_eq!(output.status, TrendingStatus::Unavailable);
        assert_eq!(output.fetched_at_ms, None);
        assert!(output.repositories.is_empty());
    }
}
