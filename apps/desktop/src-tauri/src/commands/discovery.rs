use super::Shell;
use oah_core::ErrorDto;
use oah_core::app::{self, Session};
use oah_core::dto::{
    Empty, GitHubTrendingDto, GitHubTrendingReq, OpenGitHubRepositoryReq, PluginApplyDto,
    PluginApplyReq, PluginListDto, PluginsDiscoverReq, PluginsInstalledReq,
};
use oah_core::net::trending::GitHubRepositoryName;
use std::sync::Arc;
use tauri::State;

async fn run<R: Send + 'static>(
    shell: State<'_, Shell>,
    operation: impl FnOnce(&Session) -> R + Send + 'static,
) -> Result<R, ErrorDto> {
    let session = Arc::clone(&shell.session);
    tauri::async_runtime::spawn_blocking(move || operation(&session))
        .await
        .map_err(|_| ErrorDto {
            code: "OAH_DISCOVERY_INTERRUPTED".to_owned(),
            message: "The discovery or plugin operation stopped before reporting its result."
                .to_owned(),
            hint: Some("Refresh to check the current state.".to_owned()),
        })
}

#[tauri::command]
pub async fn plugins_installed(
    req: PluginsInstalledReq,
    shell: State<'_, Shell>,
) -> Result<PluginListDto, ErrorDto> {
    run(shell, move |session| app::plugins_installed(session, req)).await
}

#[tauri::command]
pub async fn plugins_discover(
    req: PluginsDiscoverReq,
    shell: State<'_, Shell>,
) -> Result<PluginListDto, ErrorDto> {
    run(shell, move |session| app::plugins_discover(session, req)).await
}

#[tauri::command]
pub async fn plugin_apply(
    req: PluginApplyReq,
    shell: State<'_, Shell>,
) -> Result<PluginApplyDto, ErrorDto> {
    run(shell, move |session| app::plugin_apply(session, req)).await
}

#[tauri::command]
pub async fn github_trending(
    req: GitHubTrendingReq,
    shell: State<'_, Shell>,
) -> Result<GitHubTrendingDto, ErrorDto> {
    run(shell, move |session| app::github_trending(session, req)).await
}

#[tauri::command]
pub async fn open_github_repository(req: OpenGitHubRepositoryReq) -> Result<Empty, ErrorDto> {
    tauri::async_runtime::spawn_blocking(move || open_repository(req))
        .await
        .map_err(|_| open_failed())?
}

fn open_repository(req: OpenGitHubRepositoryReq) -> Result<Empty, ErrorDto> {
    let name = GitHubRepositoryName::parse(&req.full_name).ok_or_else(|| ErrorDto {
        code: "OAH_GITHUB_REPOSITORY_NAME".to_owned(),
        message: "Enter a GitHub repository as owner/name.".to_owned(),
        hint: None,
    })?;
    crate::install_links::open_github_repository(name).map_err(|_| open_failed())?;
    Ok(Empty {})
}

fn open_failed() -> ErrorDto {
    ErrorDto {
        code: "OAH_GITHUB_REPOSITORY_OPEN".to_owned(),
        message: "The GitHub repository could not be sent to the system browser.".to_owned(),
        hint: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn trending_ipc_defaults_to_cached_and_accepts_explicit_refresh() {
        use oah_core::net::{RecordingTransport, Response};
        use oah_core::paths::Env;
        use serde_json::{Value, json};

        let transport = Arc::new(RecordingTransport::new());
        let url = "https://github.com/trending?since=daily";
        transport.answer(url, Response::new(429, Vec::new()));
        let env = Env::new(std::env::temp_dir()).unwrap();
        let app = tauri::test::mock_builder()
            .invoke_handler(tauri::generate_handler![github_trending])
            .manage(Shell {
                session: Arc::new(Session::with_transport(env, transport.clone())),
            })
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let view = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        let invoke = |req| {
            tauri::test::get_ipc_response(
                &view,
                tauri::webview::InvokeRequest {
                    cmd: "github_trending".to_owned(),
                    callback: tauri::ipc::CallbackFn(0),
                    error: tauri::ipc::CallbackFn(1),
                    url: if cfg!(windows) {
                        "http://tauri.localhost"
                    } else {
                        "tauri://localhost"
                    }
                    .parse()
                    .unwrap(),
                    body: tauri::ipc::InvokeBody::Json(json!({ "req": req })),
                    headers: Default::default(),
                    invoke_key: tauri::test::INVOKE_KEY.to_owned(),
                },
            )
            .unwrap()
            .deserialize::<Value>()
            .unwrap()
        };

        let unavailable = invoke(json!({}));
        assert_eq!(unavailable["status"], "unavailable");
        assert!(unavailable["next_refresh_at_ms"].is_number());
        transport.answer(
            url,
            Response::new(200, "<main><div class='Box'><article class='Box-row'><h2><a href='/oah/core'>core</a></h2></article></div></main>"),
        );
        let cached = invoke(json!({}));
        assert_eq!(cached["status"], "unavailable");
        assert_eq!(transport.requests().len(), 1);
        let refreshed = invoke(json!({ "force_refresh": true }));
        assert_eq!(refreshed["repositories"][0]["full_name"], "oah/core");
        assert_eq!(refreshed["status"], "live");
        assert_eq!(transport.requests().len(), 2);
    }

    #[test]
    fn untrusted_repository_values_are_refused_before_any_browser_handoff() {
        for input in [
            "https://github.com/owner/repo",
            "owner/repo?next=elsewhere",
            "owner/../repo",
            "owner/repo#readme",
            "owner/repo\0",
            "owner/repo%2Fsettings",
            "//github.com/repo",
        ] {
            let error = open_repository(OpenGitHubRepositoryReq {
                full_name: input.to_owned(),
            })
            .unwrap_err();
            assert_eq!(error.code, "OAH_GITHUB_REPOSITORY_NAME", "{input:?}");
        }
    }
}
