// 데스크톱 셸: 단일 인스턴스, 네이티브 폴더 선택, 명령 등록만 하고 모든 판단은 oah-core 에 맡긴다.
//! The OAH desktop shell (CONTRACTS C1, C7). It registers the single-instance plugin first, keeps the dialog
//! plugin on the Rust side only (the webview has no dialog permission), enforces the native navigation policy for
//! the seven canonical agent install links without adding IPC or capabilities, resolves the bundled CLI path,
//! registers the core operation commands, and starts the agents focus probe on
//! `WindowEvent::Focused(true)` of the main window (§2.5 tier 2). Every decision lives in `oah-core`.

mod bundled;
mod commands;
mod install_links;
mod lifecycle;
mod updates;

use tauri::Manager;

pub const MAIN_WINDOW: &str = "main";

pub fn run() {
    let builder = tauri::Builder::default()
        // The single-instance plugin must be the first plugin registered.
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            focus_main_window(app)
        }));
    #[cfg(target_os = "macos")]
    let builder = builder
        .menu(lifecycle::app_menu)
        .on_menu_event(lifecycle::on_menu_event);
    let app = builder
        .plugin(tauri_plugin_dialog::init())
        .plugin(install_links::plugin())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(lifecycle::Lifecycle::default())
        .manage(updates::PendingUpdate::default())
        .manage(commands::graph::GraphWindows::default())
        .setup(|app| {
            let env = oah_core::paths::Env::from_process()?;
            #[cfg(target_os = "macos")]
            let env = macos_cli_env(env);
            let bundled = bundled::cli_source(&env);
            let shell = commands::Shell::start(env, &bundled);
            shell.restore_recent(app.handle().clone());
            commands::supervisor::ensure_started_on_launch(&shell, app.handle().clone());
            app.manage(shell);
            Ok(())
        })
        .on_page_load(|webview, page| {
            if webview.label() == MAIN_WINDOW
                && page.event() == tauri::webview::PageLoadEvent::Started
            {
                webview.state::<lifecycle::Lifecycle>().page_started();
            }
        })
        .on_window_event(|window, event| {
            if window.label() == MAIN_WINDOW {
                match event {
                    tauri::WindowEvent::Focused(true) => {
                        commands::probe_on_focus(window.app_handle())
                    }
                    tauri::WindowEvent::CloseRequested { api, .. } => {
                        let app = window.app_handle();
                        if lifecycle::request_close(app) {
                            api.prevent_close();
                        } else if commands::graph::has_window(app) {
                            api.prevent_close();
                            app.exit(0);
                        }
                    }
                    _ => {}
                }
            }
        })
        .invoke_handler(commands::graph::guard(tauri::generate_handler![
            commands::app_info,
            commands::retry_cli_setup,
            commands::cli_path::cli_path_status,
            commands::cli_path::cli_path_install,
            lifecycle::app_lifecycle_ready,
            lifecycle::app_lifecycle_ack_close,
            lifecycle::app_lifecycle_writing,
            lifecycle::app_close,
            lifecycle::app_restart,
            updates::check_app_update,
            updates::install_app_update,
            commands::project_open_dialog,
            commands::project_recent,
            commands::project_open_recent,
            commands::project_current,
            commands::graph::graph_open,
            commands::graph::graph_read,
            commands::graph::graph_note,
            commands::start_refresh,
            commands::task_cancel,
            commands::tasks_list,
            commands::settings_get,
            commands::settings_set,
            commands::bridge::bridge_get,
            commands::bridge::bridge_set,
            commands::bridge::bridge_setup,
            commands::bridge::bridge_open_macos_settings,
            commands::bridge::bridge_worker_access,
            commands::agents_list,
            commands::start_agents_probe,
            commands::agent_maintenance,
            commands::sections_show,
            commands::stages_set,
            commands::preset_apply,
            commands::workflow_status,
            commands::rules_check,
            commands::rules_sync,
            commands::project_tools_status,
            commands::project_tools_plan,
            commands::project_tools_apply,
            commands::wiki::project_wiki_overview,
            commands::wiki::project_wiki_plan,
            commands::wiki::start_project_wiki_apply,
            commands::wiki::project_wiki_search,
            commands::wiki::project_wiki_note,
            commands::wiki::project_wiki_import,
            commands::wiki::start_project_wiki_import,
            commands::impact_map::start_impact_map,
            commands::impact_map::project_impact_query,
            commands::optional_tools::project_activity,
            commands::optional_tools::project_release_lease,
            commands::optional_tools::project_jev_action,
            commands::optional_tools::device_jev_action,
            commands::optional_tools::start_wiki_index,
            commands::start_review,
            commands::start_skill_discovery,
            commands::discovery::plugins_installed,
            commands::discovery::plugins_discover,
            commands::discovery::plugin_apply,
            commands::discovery::github_trending,
            commands::discovery::open_github_repository,
            commands::skill_destinations,
            commands::starter_skills_status,
            commands::install_starter_skills,
            commands::apply_user_skill,
            commands::skills_installed,
            commands::skill_plugin_meta_list,
            commands::skill_plugin_meta_set_labels,
            commands::skill_plugin_meta_record_usage,
            commands::inspect_installed_skill,
            commands::register_skill_source,
            commands::remove_installed_skill,
            commands::apply_project_skill,
            commands::supervisor::supervisor_status,
            commands::supervisor::supervisor_events,
            commands::supervisor::supervisor_inspect_worker,
            commands::supervisor::supervisor_kill_worker,
            commands::supervisor::supervisor_ack_alert,
            commands::supervisor::supervisor_start,
            commands::supervisor::supervisor_stop,
        ]))
        .build(tauri::generate_context!())
        .expect("the OAH desktop app could not start");
    app.run(|handle, event| {
        if let tauri::RunEvent::ExitRequested {
            api, code: None, ..
        } = event
            && lifecycle::request_quit(handle)
        {
            api.prevent_exit();
        }
    });
}

#[cfg(target_os = "macos")]
fn macos_cli_env(env: oah_core::paths::Env) -> oah_core::paths::Env {
    use std::path::PathBuf;

    let mut search: Vec<_> = env
        .var("PATH")
        .into_iter()
        .flat_map(std::env::split_paths)
        .collect();
    let user_folders = oah_core::paths::user_home(&env)
        .into_iter()
        .flat_map(|home| [home.join(".local/bin"), home.join(".opencode/bin")]);
    let shared_folders = [
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ];
    for folder in user_folders.chain(shared_folders) {
        if !search.contains(&folder) {
            search.push(folder);
        }
    }
    match std::env::join_paths(search) {
        Ok(path) => env.with("PATH", path),
        Err(_) => env,
    }
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn macos_cli_env_keeps_existing_search_order_and_adds_standard_install_paths() {
    use oah_core::paths::Env;
    use std::ffi::OsStr;

    let env = Env::new("/")
        .unwrap()
        .with("HOME", "/oah-example-home")
        .with("PATH", "/opt/homebrew/bin:/usr/bin:/bin");
    assert_eq!(
        macos_cli_env(env).var("PATH"),
        Some(OsStr::new(
            "/opt/homebrew/bin:/usr/bin:/bin:/oah-example-home/.local/bin:/oah-example-home/.opencode/bin:/usr/local/bin"
        )),
    );
}

/// A second launch hands over to the first instance, which brings its window to the front.
fn focus_main_window<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    if let Some(window) = app.get_webview_window(MAIN_WINDOW) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}
