use crate::agents::{Os, Probe, Resolution, Resolved, RunError, RunOutput, SystemProbe};
use crate::paths::Env;
use crate::proc::tree::{TreeError, TreeRun, run_tree};
use crate::tasks::CancelToken;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::Path;
use std::time::Duration;

pub(super) struct ToolProbe<'a>(pub SystemProbe<'a>);

impl Probe for ToolProbe<'_> {
    fn env(&self) -> &Env {
        self.0.env()
    }

    fn os(&self) -> Os {
        self.0.os()
    }

    fn resolve(&self, command: &str) -> Resolution {
        self.0.resolve(command)
    }

    fn resolve_in(&self, command: &str, folder: &Path) -> Resolution {
        self.0.resolve_in(command, folder)
    }

    fn exists(&self, path: &Path) -> bool {
        self.0.exists(path)
    }

    fn run(
        &self,
        program: &Resolved,
        args: &[&str],
        deadline: Duration,
    ) -> Result<RunOutput, RunError> {
        let (exe, fixed) = program
            .argv
            .split_first()
            .ok_or_else(|| RunError::Launch("missing program".into()))?;
        let exe = Path::new(exe);
        #[cfg(unix)]
        check_executable(exe)?;
        let args: Vec<_> = fixed
            .iter()
            .map(OsString::as_os_str)
            .chain(args.iter().map(OsStr::new))
            .collect();
        let env: Vec<_> = self
            .env()
            .vars()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        let run = TreeRun {
            program: exe,
            args: &args,
            env: &env,
            cwd: self.env().cwd(),
            deadline,
            stdout_limit: 256 * 1024,
            stderr_limit: 256 * 1024,
            grace: Duration::from_secs(1),
        };
        let output = run_tree(&run, &CancelToken::new()).map_err(|error| match error {
            TreeError::Timeout => RunError::TimedOut,
            TreeError::Spawn(error) => launch_error(error, exe),
            TreeError::Wait(error) => RunError::Launch(error.to_string()),
            TreeError::TooLarge => RunError::Launch("tool output exceeded the limit".into()),
            TreeError::Cancelled | TreeError::NotAbsolute => {
                RunError::Launch("tool unavailable".into())
            }
        })?;
        let exit = output.status.code();
        #[cfg(unix)]
        let exit = {
            use std::os::unix::process::ExitStatusExt;
            exit.or_else(|| output.status.signal().map(|signal| -signal))
        };
        Ok(RunOutput {
            exit,
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }
}

fn launch_error(error: io::Error, exe: &Path) -> RunError {
    let text = error.to_string();
    let Some(code) = error.raw_os_error() else {
        return RunError::Launch(text);
    };
    let detail = text
        .strip_suffix(&format!(" (os error {code})"))
        .unwrap_or(&text);
    if cfg!(windows) {
        let detail = detail.trim_end_matches(|c: char| c <= ' ' || c == '.');
        RunError::Launch(format!("[WinError {code}] {detail}"))
    } else {
        RunError::Launch(format!("[Errno {code}] {detail}: {}", quoted_filename(exe)))
    }
}

fn quoted_filename(path: &Path) -> String {
    use unicode_general_category::{GeneralCategory as Category, get_general_category};

    let bytes = path.as_os_str().as_encoded_bytes();
    let quote = if bytes.contains(&b'\'') && !bytes.contains(&b'"') {
        '"'
    } else {
        '\''
    };
    let mut text = String::with_capacity(bytes.len() + 2);
    text.push(quote);
    for chunk in bytes.utf8_chunks() {
        for ch in chunk.valid().chars() {
            match ch {
                '\n' => text.push_str("\\n"),
                '\r' => text.push_str("\\r"),
                '\t' => text.push_str("\\t"),
                ch if ch == quote || ch == '\\' => {
                    text.push('\\');
                    text.push(ch);
                }
                ch if ch != ' '
                    && matches!(
                        get_general_category(ch),
                        Category::Control
                            | Category::Format
                            | Category::Unassigned
                            | Category::PrivateUse
                            | Category::SpaceSeparator
                            | Category::LineSeparator
                            | Category::ParagraphSeparator
                    ) =>
                {
                    let code = u32::from(ch);
                    let escaped = match code {
                        0..=0xff => format!("\\x{code:02x}"),
                        0x100..=0xffff => format!("\\u{code:04x}"),
                        _ => format!("\\U{code:08x}"),
                    };
                    text.push_str(&escaped);
                }
                ch => text.push(ch),
            }
        }
        for byte in chunk.invalid() {
            text.push_str(&format!("\\udc{byte:02x}"));
        }
    }
    text.push(quote);
    text
}

#[cfg(unix)]
fn check_executable(path: &Path) -> Result<(), RunError> {
    use std::io::Read;
    // execvp can pass an unrecognized executable to /bin/sh. Python reports ENOEXEC instead.
    let mut header = [0; 4];
    let complete = match std::fs::File::open(path).and_then(|mut file| file.read_exact(&mut header))
    {
        Ok(()) => true,
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => return Ok(()),
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => false,
        Err(error) => return Err(launch_error(error, path)),
    };
    let valid = complete
        && (header.starts_with(b"#!")
            || header == *b"\x7fELF"
            || matches!(
                u32::from_be_bytes(header),
                0xfeedface
                    | 0xfeedfacf
                    | 0xcefaedfe
                    | 0xcffaedfe
                    | 0xcafebabe
                    | 0xcafebabf
                    | 0xbebafeca
                    | 0xbfbafeca
            ));
    if !valid {
        return Err(launch_error(rustix::io::Errno::NOEXEC.into(), path));
    }
    Ok(())
}
