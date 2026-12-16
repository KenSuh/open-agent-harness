use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    let executable = env::current_exe().expect("fixture executable path");
    let tool = executable.file_stem().and_then(|name| name.to_str());
    let args = env::args_os().skip(1).collect::<Vec<_>>();
    match tool {
        Some("git") => git(&args),
        Some(tool @ ("claude" | "codex")) => fake_tool(tool, &args),
        _ => ExitCode::from(99),
    }
}

fn git(args: &[OsString]) -> ExitCode {
    let [flag, folder, command @ ..] = args else {
        return ExitCode::from(99);
    };
    if flag != "-C" {
        return ExitCode::from(99);
    }
    let repo = PathBuf::from(env::var_os("FIXTURE_REPO").expect("fixture repo path"));
    let folder = Path::new(folder);
    let cwd = env::current_dir().expect("fixture working directory");
    let folder = if folder == Path::new(".") {
        &cwd
    } else {
        folder
    };
    if folder != repo && folder != repo.join("subdir") {
        eprintln!("fatal: not a git repository");
        return ExitCode::from(128);
    }
    let common = repo.join(".git");
    if command
        == [
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-common-dir",
        ]
    {
        println!("{}\n{}", repo.display(), common.display());
    } else if command == ["rev-parse", "--show-toplevel"] {
        println!("{}", repo.display());
    } else if command == ["rev-parse", "--path-format=absolute", "--git-common-dir"] {
        println!("{}", common.display());
    } else if command == ["symbolic-ref", "--quiet", "--short", "HEAD"] {
        println!("main");
    } else if command == ["rev-parse", "--verify", "--quiet", "HEAD"] {
        return ExitCode::FAILURE;
    } else {
        return ExitCode::from(99);
    }
    ExitCode::SUCCESS
}

fn fake_tool(tool: &str, args: &[OsString]) -> ExitCode {
    let python = env::var_os("FIXTURE_PYTHON").expect("absolute Python path");
    let script = env::var_os("FIXTURE_SCRIPT").expect("fake tool script path");
    let mut command = Command::new(python);
    command
        .args(["-I", "-S", "-B"])
        .arg(script)
        .arg(tool)
        .args(args);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        panic!("run fake {tool}: {}", command.exec());
    }
    #[cfg(windows)]
    {
        let code = command.status().expect("run fake tool").code();
        std::process::exit(code.unwrap_or(99));
    }
}
