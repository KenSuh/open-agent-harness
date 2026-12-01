use super::*;
use std::ffi::OsStr;
use windows_sys::Win32::System::Console::GetConsoleWindow;

#[test]
fn background_probe_captures_output_without_a_console_window() {
    const CHILD: &str = "OAH_TEST_BACKGROUND_PROBE_CHILD";
    if std::env::var_os(CHILD).as_deref() == Some(OsStr::new("1")) {
        // SAFETY: The Windows API takes no arguments and the returned handle is only checked for null.
        let console = unsafe { GetConsoleWindow() };
        assert!(console.is_null(), "the probe opened a console window");
        println!("probe output");
        eprintln!("probe diagnostic");
        return;
    }

    let env = Env::from_process().unwrap().with(CHILD, "1");
    let program = std::env::current_exe().unwrap();
    let (_, module) = module_path!().split_once("::").unwrap();
    let name = format!("{module}::background_probe_captures_output_without_a_console_window");
    let output = run(
        &env,
        &Run {
            program: &program,
            args: &["--exact", &name, "--nocapture"],
            deadline: Duration::from_secs(10),
            limit: 8192,
        },
    )
    .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(stdout.contains("probe output"), "{stdout}");
    assert!(stderr.contains("probe diagnostic"), "{stderr}");
}
