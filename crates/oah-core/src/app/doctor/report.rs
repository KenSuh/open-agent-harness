mod advisories;
mod agent_notices;
mod breaker;
mod model_choices;
mod updates;

use super::tools::ToolProbe;
use crate::agents::doctor::{Runtime, ToolStatus, check_tools, exit_code, json_report};
use crate::agents::{Probe, Requirement, Resolution, Resolved, Status, SystemProbe, catalog};
use crate::bridge;
use crate::config::{ConfigError, SourceConfig};
use crate::fsx::scratch::{Leftovers, leftovers};
use crate::fsx::{self, RegularOpenError};
use crate::paths::{self, Env};
use serde::Serialize;
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(10);

fn read_record(path: &Path, limit: u64) -> io::Result<Option<Vec<u8>>> {
    let file = match fsx::open_regular(path) {
        Ok((file, _)) => file,
        Err(RegularOpenError::Inspect(error)) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(None);
        }
        Err(RegularOpenError::Inspect(error) | RegularOpenError::Open(error)) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "record exceeds the read limit",
        ));
    }
    Ok(Some(bytes))
}

fn valid_timestamp(text: &str) -> bool {
    crate::lease_document::lease_expired(text.as_bytes(), text.as_bytes()).is_ok()
}

pub fn doctor_tool_report(env: &Env, json: bool) -> (String, u8) {
    let platform = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        os => os,
    };
    let probe = ToolProbe(SystemProbe::new(env));
    let project = Project::find(&probe);
    let home = paths::user_home(env).ok();
    let rows = check_tools(
        &probe,
        home.as_deref().unwrap_or_else(|| Path::new("")),
        project.as_ref().map(|project| project.root.as_path()),
        Runtime::Native,
        TIMEOUT,
    );
    let exit = exit_code(&rows) as u8;
    let advisories = advisories::Advisories::read(project.as_ref(), home.as_deref());
    let scratch = leftovers(env);
    let bridge = BridgeReport::read(env);
    let report = if json {
        let mut report = json_report(&rows, platform).expect("rows come from the tool catalog");
        advisories.add_json(&mut report);
        report["scratch"] = json!(scratch);
        if let Some(bridge) = bridge {
            report["bridge"] = json!(bridge);
        }
        format!("{report:#}")
    } else {
        let mut report = String::new();
        if let Some(bridge) = bridge {
            bridge.write_text(&mut report);
        }
        write_tools(&mut report, &rows, platform);
        advisories.write_text(&mut report);
        advisories::write_reviewer_pin(&mut report, &probe, project.as_ref());
        if let Some(project) = &project {
            breaker::write_text(&mut report, project);
        }
        advisories.write_model_status(&mut report);
        write_scratch(&mut report, &scratch);
        let failed = rows
            .iter()
            .filter(|row| row.requirement == Requirement::Required && row.status != Status::Ok)
            .count();
        if failed == 0 {
            report.push_str("\nDOCTOR_OK");
        } else {
            write!(report, "\nDOCTOR_MISSING required={failed}").unwrap();
        }
        report
    };
    (report, exit)
}

struct Project {
    root: PathBuf,
    state: Result<PathBuf, &'static str>,
    config: Result<SourceConfig, ConfigError>,
}

impl Project {
    fn find(probe: &ToolProbe<'_>) -> Option<Self> {
        let env = probe.env();
        let cwd = paths::canonical_folder(env.cwd()).unwrap_or_else(|_| env.cwd().to_owned());
        let git = match probe.resolve("git") {
            Resolution::Found(git) => Some(git),
            _ => None,
        };
        let git_root = git
            .as_ref()
            .and_then(|git| git_path(probe, git, &["rev-parse", "--show-toplevel"]));
        let state = match (&git, &git_root) {
            (Some(git), Some(_)) => git_path(
                probe,
                git,
                &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            )
            .map(|common| {
                env.non_empty("OAH_STATE_DIR")
                    .map_or_else(|| common.join("oah"), |override_| env.cwd().join(override_))
            })
            .ok_or("NotARepo"),
            (Some(_), None) => Err("NotARepo"),
            (None, _) => Err("GitMissing"),
        };
        let root = git_root.or_else(|| {
            cwd.ancestors()
                .find(|folder| folder.join(".oah").is_dir() || folder.join(".git").exists())
                .map(Path::to_owned)
        })?;
        let config = SourceConfig::load(&root);
        Some(Self {
            root,
            state,
            config,
        })
    }
}

fn git_path(probe: &ToolProbe<'_>, git: &Resolved, args: &[&str]) -> Option<PathBuf> {
    let output = probe.run(git, args, TIMEOUT).ok()?;
    let path = paths::native_git_path(output.stdout.trim().as_bytes()).ok()?;
    (output.exit == Some(0) && path.is_absolute()).then_some(path)
}

fn write_tools(output: &mut String, rows: &[ToolStatus], platform: &str) {
    let platform_label = match platform {
        "darwin" => "macOS".to_owned(),
        "win32" => "Windows".to_owned(),
        os => format!("{os}, not a supported OS"),
    };
    let mut cells = vec![["TOOL", "STATUS", "VERSION", "NOTE"]];
    cells.extend(rows.iter().map(|row| {
        let status = match row.status {
            Status::Ok => "ok",
            Status::Missing => "missing",
            Status::TooOld => "too-old",
            Status::NotSignedIn => "not-signed-in",
            Status::SignInUnknown => "sign-in-unknown",
            Status::UnsupportedShim => "unsupported-shim",
            Status::Error => "error",
        };
        let version = row.version.as_deref().filter(|text| !text.is_empty());
        [row.name.as_str(), status, version.unwrap_or("-"), &row.note]
    }));
    let widths = [0, 1, 2].map(|i| {
        cells
            .iter()
            .map(|row| row[i].chars().count())
            .max()
            .unwrap()
    });
    let [tool_width, status_width, version_width] = widths;
    writeln!(output, "oah doctor ({platform_label})").unwrap();
    for [tool, status, version, note] in cells {
        writeln!(
            output,
            "  {tool:<tool_width$}  {status:<status_width$}  {version:<version_width$}  {note}"
        )
        .unwrap();
    }
    let mut fixes = rows
        .iter()
        .filter(|row| matches!(row.status, Status::Missing | Status::TooOld))
        .peekable();
    if fixes.peek().is_none() {
        return;
    }
    output.push_str("\nInstall the missing tools:\n");
    let tools = catalog();
    for row in fixes {
        let guide = tools
            .iter()
            .find(|tool| tool.name == row.name)
            .unwrap()
            .guide(platform);
        let requirement = match row.requirement {
            Requirement::Required => "",
            Requirement::Recommended => " (recommended)",
            Requirement::Optional => " (optional)",
        };
        let mut commands = guide.install.iter();
        let first = commands.next().copied().unwrap_or("see");
        write!(output, "  {}{requirement}: {first}", row.name).unwrap();
        for command in commands {
            write!(output, "   (or: {command})").unwrap();
        }
        writeln!(output, "\n      {}", guide.url).unwrap();
    }
}

fn write_scratch(output: &mut String, scratch: &Leftovers) {
    match scratch {
        Leftovers::Unavailable { base, error, reason, .. } => writeln!(
            output,
            "\nScratch folder: {} cannot be used ({error}: {})",
            printable(base),
            printable(reason)
        ),
        Leftovers::Read { base, count, bytes, unreadable, .. } if *unreadable > 0 => writeln!(
            output,
            "\nScratch folder: {} cannot be fully read\n  known: {count} direct entries, {} of regular files; {unreadable} unreadable paths; totals are unknown; oah deletes nothing here",
            printable(base),
            size(*bytes)
        ),
        Leftovers::Read { base, count: 0, .. } => {
            writeln!(output, "\nScratch folder: {} (no leftovers)", printable(base))
        }
        Leftovers::Read { base, count, bytes, .. } => {
            let plural = if *count == 1 { "" } else { "s" };
            writeln!(
                output,
                "\nScratch folder: {}\n  {count} leftover{plural}, {}, from runs that stopped before cleaning up; oah deletes nothing here, so remove them once no oah command is running",
                printable(base),
                size(*bytes)
            )
        }
    }
    .unwrap();
}

fn size(bytes: u64) -> String {
    match bytes {
        0..=1023 => format!("{bytes} bytes"),
        1024..=1_048_575 => format!("{:.1} KiB", bytes as f64 / 1024.0),
        1_048_576..=1_073_741_823 => format!("{:.1} MiB", bytes as f64 / 1_048_576.0),
        _ => format!("{:.1} GiB", bytes as f64 / 1_073_741_824.0),
    }
}

fn printable(text: &str) -> String {
    let mut output = String::new();
    for ch in text.chars() {
        match ch {
            '\t' => output.push_str("\\t"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\u{0}'..='\u{1f}' | '\u{7f}'..='\u{9f}' => {
                write!(output, "\\x{:02x}", ch as u32).unwrap();
            }
            '\u{2028}' | '\u{2029}' => write!(output, "\\u{:04x}", ch as u32).unwrap(),
            _ => output.push(ch),
        }
    }
    output
}

const SETUP_STEPS: &[&str] = &[
    "1. Enable remote debugging in chrome://inspect/#remote-debugging.",
    "2. Grant Chrome file access to the host app. On ad-hoc signed builds (or if the Files & Folders toggle resets), add the host app in System Settings > Privacy & Security > Full Disk Access, quit the host completely (Cmd+Q), and reopen it:",
    r#"   open "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles""#,
    "   On Developer ID signed builds, you can allow Google Chrome under Files & Folders instead:",
    r#"   open "x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders""#,
    "3. Use a verified session or run oah bridge workers allow in the project, then oah bridge run agy.",
    "4. Request Chrome access from OAH Desktop and choose Allow for OAH in Chrome. Confirm with oah bridge setup --status --json and bridge_status in the agent.",
];

#[derive(Serialize)]
struct BridgeReport {
    native_cli: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    warning: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    setup_check: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    chrome: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    setup_steps: Option<&'static [&'static str]>,
}

impl BridgeReport {
    fn read(env: &Env) -> Option<Self> {
        let native = paths::cli_bin(env).ok()?;
        if !native.is_file() {
            return None;
        }
        let warning = bridge::path_cli_difference(env).map(|(selected, native)| {
            format!(
                "PATH resolves oah to {}; Desktop Bridge uses {}. The source CLI forwards oah bridge commands to the Desktop CLI.",
                selected.display(),
                native.display()
            )
        });
        let mut report = Self {
            native_cli: native.display().to_string(),
            warning,
            setup_check: None,
            chrome: None,
            setup_steps: None,
        };
        if paths::oah_home(env).is_ok_and(|home| home.join("gemini-bridge.json").is_file()) {
            match bridge::setup(env, bridge::SetupAction::Status) {
                Ok(setup) => {
                    if cfg!(target_os = "macos") && setup.needs_attention() {
                        report.setup_steps = Some(SETUP_STEPS);
                    }
                    let setup = json!(setup);
                    if setup["phase"] != "off" {
                        report.chrome = Some(setup);
                    }
                }
                Err(_) => {
                    report.setup_check =
                        Some("Run oah bridge setup --status --json to check Chrome.")
                }
            }
        }
        (report.warning.is_some() || report.setup_check.is_some() || report.chrome.is_some())
            .then_some(report)
    }

    fn write_text(&self, output: &mut String) {
        output.push_str("Bridge on Gemini\n");
        for line in [self.warning.as_deref(), self.setup_check]
            .into_iter()
            .flatten()
        {
            writeln!(output, "  {}", printable(line)).unwrap();
        }
        if let Some(chrome) = &self.chrome {
            let phase = chrome["phase"].as_str().unwrap_or("unknown");
            writeln!(output, "  Chrome: {phase}").unwrap();
            if let Some(guidance) = chrome["guidance"].as_str() {
                writeln!(output, "  {guidance}").unwrap();
            }
        }
        for step in self.setup_steps.unwrap_or_default() {
            writeln!(output, "  {step}").unwrap();
        }
        output.push('\n');
    }
}

#[cfg(test)]
mod tests {
    use super::SETUP_STEPS;

    #[test]
    fn macos_setup_steps_prioritize_full_disk_access_and_complete_quit() {
        let joined = SETUP_STEPS.join("\n");
        let fda_pos = joined
            .find("Privacy_AllFiles")
            .expect("Full Disk Access command present");
        let faf_pos = joined
            .find("Privacy_FilesAndFolders")
            .expect("Files & Folders command present");
        assert!(fda_pos < faf_pos);
        assert!(joined.contains("Full Disk Access"));
        assert!(joined.contains("Cmd+Q"));
    }
}
