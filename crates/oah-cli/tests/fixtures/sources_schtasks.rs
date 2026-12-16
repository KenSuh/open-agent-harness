use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn main() -> ExitCode {
    let executable = env::current_exe().unwrap();
    let tool = executable.file_stem().unwrap().to_str().unwrap();
    let args: Vec<_> = env::args().skip(1).collect();
    let fixture = |key| env::var(key).unwrap();
    let root = PathBuf::from(fixture("FIXTURE_ROOT"));
    let registration = root.join("registered");
    let name = fixture("FIXTURE_NAME");
    let operation = args.first().map(String::as_str).unwrap_or("");
    match (tool, operation) {
        ("launchctl", "bootout") => {
            assert_eq!(
                args,
                [
                    "bootout",
                    &fixture("FIXTURE_DOMAIN"),
                    &fixture("FIXTURE_PLIST")
                ]
            );
            assert!(Path::new(&args[2]).is_file());
        }
        ("schtasks", "/Query") => {
            assert!(args == ["/Query", "/TN", &name] || args == ["/Query", "/TN", &name, "/XML"]);
        }
        ("schtasks", "/Delete") => assert_eq!(args, ["/Delete", "/TN", &name, "/F"]),
        ("launchctl", "print") => {
            assert_eq!(
                args,
                ["print", &format!("{}/{name}", fixture("FIXTURE_DOMAIN"))]
            );
        }
        ("launchctl" | "schtasks", _) => panic!("unexpected scheduler arguments: {args:?}"),
        _ => {
            fs::write(root.join("scheduled-command-ran"), b"unexpected execution").unwrap();
            return ExitCode::from(99);
        }
    }
    writeln!(
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(root.join("calls"))
            .unwrap(),
        "{}",
        args.join("\0")
    )
    .unwrap();
    if operation == "print" {
        assert!(!registration.exists());
        eprintln!("Could not find service {name}");
        return ExitCode::from(113);
    }
    if operation == "/Query" {
        if registration.exists() {
            assert_eq!(args.len(), 3);
            return ExitCode::SUCCESS;
        }
        eprintln!("ERROR: The system cannot find the file specified.");
        return ExitCode::FAILURE;
    }
    assert!(registration.is_file());
    if let Ok(detail) = env::var("FIXTURE_DENY") {
        eprintln!("{detail}");
        return ExitCode::from(5);
    }
    fs::remove_file(registration).unwrap();
    ExitCode::SUCCESS
}
