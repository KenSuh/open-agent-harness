use std::env;
use std::ffi::OsString;
use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    let executable = env::current_exe().expect("fixture executable path");
    let args = env::args_os().skip(1).collect::<Vec<_>>();
    let tool = executable.file_stem().and_then(|name| name.to_str());
    match tool {
        Some("git") if args == ["--version"] => println!("git version 2.42.0"),
        Some("git") => return git(&args),
        Some("claude") if args == ["--version"] => println!("2.1.318 (Claude Code)"),
        Some("claude") if args == ["auth", "status"] => {
            let sentinel = env::var("FIXTURE_SENTINEL").expect("fixture sentinel");
            println!(r#"{{"loggedIn": true, "account": "{sentinel}"}}"#);
        }
        Some("codex") if args == ["--version"] => println!("codex-cli 0.163.0"),
        Some("codex") if args == ["login", "status"] => {
            let sentinel = env::var("FIXTURE_SENTINEL").expect("fixture sentinel");
            println!("{sentinel}");
            return if env::var_os("FIXTURE_CODEX_SIGNED_OUT").is_some() {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            };
        }
        Some("node") if args == ["--version"] => println!("v24.6.0"),
        Some("reviewer-fixture") => {
            let marker = env::var_os("FIXTURE_REVIEWER_MARKER").expect("fixture marker path");
            std::fs::write(marker, b"should-not-run\n")
                .expect("mark unexpected reviewer invocation");
            return ExitCode::from(77);
        }
        _ => return ExitCode::from(77),
    }
    ExitCode::SUCCESS
}

fn git(args: &[OsString]) -> ExitCode {
    let query = match args {
        [flag, _, query @ ..] if flag == "-C" => query,
        query => query,
    };
    if query != ["rev-parse", "--show-toplevel"]
        && query != ["rev-parse", "--path-format=absolute", "--git-common-dir"]
        && query != ["symbolic-ref", "--quiet", "--short", "HEAD"]
        && query != ["rev-parse", "--verify", "--quiet", "HEAD"]
    {
        return ExitCode::from(77);
    }
    let git = env::var_os("FIXTURE_GIT").expect("absolute real Git path");
    let mut command = Command::new(git);
    command.args(args);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        panic!("run Git: {}", command.exec());
    }
    #[cfg(windows)]
    {
        let code = command.status().expect("run Git").code();
        std::process::exit(code.unwrap_or(77));
    }
}
