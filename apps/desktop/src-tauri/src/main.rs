// oah-desktop 진입점: 모든 일은 라이브러리의 run 이 맡는다.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(windows)]
mod startup;

fn main() {
    #[cfg(windows)]
    if startup::warn_if_git_too_old() {
        return;
    }

    oah_desktop_lib::run()
}
