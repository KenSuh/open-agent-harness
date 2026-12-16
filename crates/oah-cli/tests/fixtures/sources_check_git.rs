use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::process::{Command, ExitCode};

fn main() -> io::Result<ExitCode> {
    let exe = std::env::current_exe()?;
    let tools = exe.parent().ok_or(io::ErrorKind::NotFound)?;
    let git = fs::read_to_string(tools.join("real-git"))?;
    let mut args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let upstream = tools.join("upstream").into_os_string();
    if args.ends_with(&[
        "remote".into(),
        "add".into(),
        "origin".into(),
        "https://github.com/fixture/upstream".into(),
    ]) {
        let url = args.len() - 1;
        args[url] = upstream.clone();
    }
    if let Some(action) = args
        .iter()
        .position(|arg| arg == "ls-remote" || arg == "fetch")
    {
        let endpoint = args[action..]
            .iter()
            .position(|arg| arg == "--" || arg == "origin")
            .map(|offset| action + offset)
            .ok_or(io::ErrorKind::InvalidInput)?;
        let url = if args[endpoint] == "--" {
            endpoint + 1
        } else {
            endpoint
        };
        assert!(args[url] == "https://github.com/fixture/upstream" || args[url] == "origin");
        let mut trace = OpenOptions::new()
            .create(true)
            .append(true)
            .open(tools.join("calls"))?;
        let reference = args
            .get(url + 1)
            .and_then(|arg| arg.to_str())
            .unwrap_or("tags");
        writeln!(trace, "{} {reference}", args[action].to_string_lossy())?;
        let incoming = tools.join("incoming-registry.json");
        if args[action] == "ls-remote" && incoming.is_file() {
            let target = fs::read_to_string(tools.join("registry-path"))?;
            fs::rename(incoming, Path::new(target.trim_end()))?;
        }
        if args[action] == "ls-remote" && args.iter().any(|arg| arg == "--tags") {
            return Ok(ExitCode::SUCCESS);
        }
        args[url] = upstream;
    }
    let status = Command::new(Path::new(git.trim_end()))
        .env("GIT_ALLOW_PROTOCOL", "file")
        .args(args)
        .status()?;
    Ok(ExitCode::from(
        status
            .code()
            .and_then(|code| u8::try_from(code).ok())
            .unwrap_or(1),
    ))
}
