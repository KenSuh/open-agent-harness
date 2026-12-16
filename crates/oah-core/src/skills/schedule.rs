use crate::fsx::Fingerprint;
use crate::fsx::scratch::create_eval;
use crate::paths::Env;
use crate::proc::{
    self, ProcError,
    resolve::{Resolution, Resolved, Rule, resolve},
    tree::{TreeError, TreeRun, run_tree_until},
};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

const DAY_SECONDS: u32 = 86_400;
const TIMEOUT: Duration = Duration::from_secs(60);
const TOOL_LIMIT: usize = 256 * 1024;

#[cfg(target_os = "macos")]
mod interrupt;
mod status;
#[cfg(test)]
mod tests;

pub use status::{Inspection, OS_WAKEUP_SECONDS};

#[derive(Clone, Copy)]
pub enum Purpose {
    Skills,
    Sources,
}

#[derive(Clone, Copy)]
pub enum Platform {
    MacOs,
    Windows,
    Unsupported(&'static str),
}

impl Platform {
    pub fn host() -> Self {
        match std::env::consts::OS {
            "macos" => Self::MacOs,
            "windows" => Self::Windows,
            name => Self::Unsupported(name),
        }
    }
}

struct PurposeSpec {
    label_prefix: &'static str,
    task_prefix: &'static str,
    args: [&'static str; 3],
    log: [&'static str; 2],
    description: &'static str,
    remove_hint: &'static str,
    manual_hint: &'static str,
}

impl Purpose {
    fn spec(self) -> PurposeSpec {
        match self {
            Self::Skills => PurposeSpec {
                label_prefix: "io.github.open-agent-harness.skills-update",
                task_prefix: "oah-skills-update",
                args: ["skills", "update", "--scheduled"],
                log: ["toolkit", "scheduled-update.log"],
                description: "open-agent-harness: daily skills update check",
                remove_hint: "oah skills schedule remove",
                manual_hint: "run oah skills update yourself from time to time",
            },
            Self::Sources => PurposeSpec {
                label_prefix: "io.github.open-agent-harness.sources-check",
                task_prefix: "oah-sources-check",
                args: ["sources", "check", "--scheduled"],
                log: ["sources", "scheduled-check.log"],
                description: "open-agent-harness: daily design source check",
                remove_hint: "oah sources schedule remove",
                manual_hint: "run oah sources check yourself from time to time",
            },
        }
    }
}

#[derive(Debug)]
pub struct ScheduleError {
    code: &'static str,
    detail: String,
}

impl ScheduleError {
    fn new(code: &'static str, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
        }
    }

    pub fn is_environment_error(&self) -> bool {
        matches!(
            self.code,
            "OAH_SCHEDULE_UNSUPPORTED"
                | "OAH_SCHEDULE_TOOL_MISSING"
                | "OAH_SKILLS_IO"
                | "OAH_SOURCES_IO"
        )
    }

    pub fn for_sources(mut self) -> Self {
        if self.code == "OAH_SKILLS_IO" {
            self.code = "OAH_SOURCES_IO";
        }
        self
    }

    pub fn is_interrupted(&self) -> bool {
        self.code == "OAH_SCHEDULE_INTERRUPTED"
    }

    /// Re-deliver SIGINT after the install returns and restores the prior disposition.
    #[cfg(target_os = "macos")]
    pub fn reraise_interrupt(&self) -> io::Result<()> {
        use rustix::process::{Signal, getpid, kill_process};

        if self.is_interrupted() {
            kill_process(getpid(), Signal::INT)?;
        }
        Ok(())
    }

    fn interrupted() -> Self {
        Self::new("OAH_SCHEDULE_INTERRUPTED", "scheduler install cancelled")
    }
}

impl fmt::Display for ScheduleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.detail)
    }
}

impl std::error::Error for ScheduleError {}

impl From<io::Error> for ScheduleError {
    fn from(error: io::Error) -> Self {
        Self::new(
            "OAH_SKILLS_IO",
            format!("{error}. Check permissions and free disk space, then retry."),
        )
    }
}

pub struct Entry {
    purpose: Purpose,
    name: String,
    plist: Option<PathBuf>,
    project_root: PathBuf,
    log_path: PathBuf,
    argv: [OsString; 4],
}

impl Entry {
    /// The entry ID is the first ten hex digits of SHA-256 over the resolved project path in UTF-8.
    /// The native executable replaces the former Python interpreter, `-m`, and `oah` arguments.
    pub fn plan(
        purpose: Purpose,
        platform: Platform,
        project_root: &Path,
        home: &Path,
        state_dir: &Path,
        executable: &Path,
    ) -> Result<Self, ScheduleError> {
        let spec = purpose.spec();
        if let Platform::Unsupported(name) = platform {
            return Err(ScheduleError::new(
                "OAH_SCHEDULE_UNSUPPORTED",
                format!("no OS scheduler support on {name}; {}", spec.manual_hint),
            ));
        }
        if !executable.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the oah executable path is not absolute",
            )
            .into());
        }
        let canonical = fs::canonicalize(project_root)?;
        #[cfg(windows)]
        let canonical = windows_entry_id_path(project_root, canonical);
        let digest = Fingerprint::of(path_text(&canonical)?.as_bytes()).to_hex();
        let id = &digest[..10];
        let (name, plist) = match platform {
            Platform::MacOs => {
                let name = format!("{}.{id}", spec.label_prefix);
                let home: PathBuf = home.components().collect();
                let path = home
                    .join("Library")
                    .join("LaunchAgents")
                    .join(format!("{name}.plist"));
                (name, Some(path))
            }
            Platform::Windows => (format!("{}-{id}", spec.task_prefix), None),
            Platform::Unsupported(_) => unreachable!("checked platform"),
        };
        let [command, subcommand, flag] = spec.args;
        let state_dir: PathBuf = state_dir.components().collect();
        let [log_dir, log_file] = spec.log;
        let entry = Self {
            purpose,
            name,
            plist,
            project_root: project_root.components().collect(),
            log_path: state_dir.join(log_dir).join(log_file),
            argv: [
                executable.into(),
                command.into(),
                subcommand.into(),
                flag.into(),
            ],
        };
        path_text(&entry.project_root)?;
        path_text(&entry.log_path)?;
        path_text(executable)?;
        Ok(entry)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn describe(&self) -> String {
        self.describe_with_python(None)
    }

    pub fn describe_with_python(&self, python: Option<&Path>) -> String {
        let where_ = self.plist.as_ref().map_or_else(
            || format!("Task Scheduler task {}", self.name),
            |path| format!("launchd agent {}", path.display()),
        );
        let prefix = python.map(|path| [path.as_os_str(), OsStr::new("-m"), OsStr::new("oah")]);
        let command = prefix
            .into_iter()
            .flatten()
            .chain(
                self.argv[usize::from(python.is_some())..]
                    .iter()
                    .map(OsString::as_os_str),
            )
            .map(|arg| quote_arg(&arg.to_string_lossy()))
            .collect::<Vec<_>>()
            .join(" ");
        format!(
            "{where_}\n  runs daily in {}: {command}\n  output goes to {}\n",
            self.project_root.display(),
            self.log_path.display()
        )
    }

    pub fn install(&self, env: &Env) -> Result<(), ScheduleError> {
        self.install_with(env, &mut invoke(env))
    }

    pub fn remove(&self, env: &Env) -> Result<bool, ScheduleError> {
        self.remove_with(&mut invoke(env))
    }

    pub fn installed(&self, env: &Env) -> Result<bool, ScheduleError> {
        self.installed_with(&mut invoke(env))
    }

    fn install_with(&self, env: &Env, run: &mut Runner<'_>) -> Result<(), ScheduleError> {
        fs::create_dir_all(self.log_path.parent().expect("scheduled log has a parent"))?;
        if let Some(path) = &self.plist {
            let folder = path.parent().expect("LaunchAgents folder");
            fs::create_dir_all(folder)?;
            #[cfg(unix)]
            let _lock = lock_launch_agents(folder)?;
            let desired = self.launchd_plist();
            if self.check_existing_plist(path, &desired)? {
                return Ok(());
            }
            let launchctl = resolve_tool(env, "launchctl")?;
            #[cfg(target_os = "macos")]
            let interrupt = interrupt::Interrupt::install()?;
            #[cfg(target_os = "macos")]
            let cancelled = || {
                interrupt
                    .as_ref()
                    .is_some_and(interrupt::Interrupt::pending)
            };
            #[cfg(not(target_os = "macos"))]
            let cancelled = || false;
            let mut staged = tempfile::NamedTempFile::new_in(folder)?;
            staged.write_all(&desired)?;
            if cancelled() {
                return Err(ScheduleError::interrupted());
            }
            match staged.persist_noclobber(path) {
                Ok(_) => {}
                Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                    if self.check_existing_plist(path, &desired)? {
                        return Ok(());
                    }
                    return Err(error.error.into());
                }
                Err(error) => return Err(error.error.into()),
            }
            let domain = domain();
            let args = |operation: &'static str| {
                [OsStr::new(operation), domain.as_ref(), path.as_os_str()]
            };
            let ready = !cancelled();
            let mut result = if ready {
                run_launchctl(env, &launchctl, &args("bootstrap"), cancelled)
                    .and_then(|output| output.check("launchctl bootstrap"))
            } else {
                Err(ScheduleError::interrupted())
            };
            if cancelled() {
                let mut error = ScheduleError::interrupted();
                // A cancelled bootstrap may have registered the job before its process stopped.
                if ready
                    && let Err(cleanup) = run_launchctl(env, &launchctl, &args("bootout"), || false)
                        .and_then(|output| output.check("launchctl bootout"))
                {
                    error
                        .detail
                        .push_str(&format!("; could not confirm unload: {cleanup}"));
                }
                result = Err(error);
            }
            if let Err(mut error) = result {
                if let Err(cleanup) = fs::remove_file(path)
                    && cleanup.kind() != io::ErrorKind::NotFound
                {
                    error
                        .detail
                        .push_str(&format!("; could not remove {}: {cleanup}", path.display()));
                }
                return Err(error);
            }
            return Ok(());
        }
        let scratch = create_eval(env, "oah-task-").map_err(|error| {
            ScheduleError::new(
                "OAH_SCRATCH_UNSAFE",
                format!(
                    "cannot use the private scratch folder {}: {}; make sure only your account, SYSTEM and Administrators can change that folder and the folders above it and that only your account can use the scratch folder itself, or point LOCALAPPDATA at your own AppData\\Local folder, then retry",
                    error.path().display(),
                    error.detail()
                ),
            )
        })?;
        let xml_path = scratch.environment_path().join("task.xml");
        let start = chrono::Local::now().format("%Y-%m-%dT10:00:00").to_string();
        let xml = self.task_xml(&start);
        #[cfg(windows)]
        let xml = xml.replace('\n', "\r\n");
        let bytes: Vec<u8> = [0xff, 0xfe]
            .into_iter()
            .chain(xml.encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        fs::write(&xml_path, bytes)?;
        run(
            "schtasks",
            &[
                "/Create".as_ref(),
                "/TN".as_ref(),
                self.name.as_ref(),
                "/XML".as_ref(),
                xml_path.as_os_str(),
                "/F".as_ref(),
            ],
        )?
        .check("schtasks /Create")
    }

    fn check_existing_plist(&self, path: &Path, desired: &[u8]) -> Result<bool, ScheduleError> {
        let metadata = match fs::metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        if !metadata.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} is not a regular file", path.display()),
            )
            .into());
        }
        if metadata.len() == desired.len() as u64 {
            let mut contents = Vec::new();
            File::open(path)?
                .take(desired.len() as u64 + 1)
                .read_to_end(&mut contents)?;
            if contents == desired {
                return Ok(true);
            }
        }
        Err(ScheduleError::new(
            "OAH_SCHEDULE_EXISTS",
            format!(
                "a different scheduler plist already exists; run {} before installing again",
                self.purpose.spec().remove_hint
            ),
        ))
    }

    fn remove_with(&self, run: &mut Runner<'_>) -> Result<bool, ScheduleError> {
        if let Some(path) = &self.plist {
            #[cfg(unix)]
            let _lock = match lock_launch_agents(path.parent().expect("LaunchAgents folder")) {
                Ok(lock) => lock,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
                Err(error) => return Err(error.into()),
            };
            if !path.try_exists()? {
                return Ok(false);
            }
            if matches!(self.purpose, Purpose::Sources)
                && !source_plist_has_label(path, &self.name)?
            {
                return Err(ScheduleError::new(
                    "OAH_SCHEDULE_FAILED",
                    format!("cannot verify the launchd label for {}", path.display()),
                ));
            }
            run(
                "launchctl",
                &["bootout".as_ref(), domain().as_ref(), path.as_os_str()],
            )?
            .check("launchctl bootout")?;
            fs::remove_file(path)?;
        } else {
            if !self.installed_with(run)? {
                return Ok(false);
            }
            run(
                "schtasks",
                &[
                    "/Delete".as_ref(),
                    "/TN".as_ref(),
                    self.name.as_ref(),
                    "/F".as_ref(),
                ],
            )?
            .check("schtasks /Delete")?;
        }
        Ok(true)
    }

    fn installed_with(&self, run: &mut Runner<'_>) -> Result<bool, ScheduleError> {
        if let Some(path) = &self.plist {
            return Ok(path.try_exists()?);
        }
        // The skills status in 1.7.14 treats any unsuccessful /Query (including timeout) as absent.
        Ok(run(
            "schtasks",
            &["/Query".as_ref(), "/TN".as_ref(), self.name.as_ref()],
        )?
        .success)
    }

    fn launchd_plist(&self) -> Vec<u8> {
        self.launchd_plist_for(self.argv.iter().map(|arg| arg.to_string_lossy()))
    }

    fn launchd_plist_for<'a>(
        &self,
        argv: impl IntoIterator<Item = std::borrow::Cow<'a, str>>,
    ) -> Vec<u8> {
        let label = &self.name;
        let plist_text = |text: &str| escape(&text.replace("\r\n", "\n").replace('\r', "\n"));
        let arguments = argv
            .into_iter()
            .map(|arg| format!("\t\t<string>{}</string>\n", plist_text(&arg)))
            .collect::<String>();
        let project = plist_text(&self.project_root.to_string_lossy());
        let log = plist_text(&self.log_path.to_string_lossy());
        format!(r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{label}</string>
	<key>ProcessType</key>
	<string>Background</string>
	<key>ProgramArguments</key>
	<array>
{arguments}	</array>
	<key>RunAtLoad</key>
	<false/>
	<key>StandardErrorPath</key>
	<string>{log}</string>
	<key>StandardOutPath</key>
	<string>{log}</string>
	<key>StartInterval</key>
	<integer>{DAY_SECONDS}</integer>
	<key>WorkingDirectory</key>
	<string>{project}</string>
</dict>
</plist>
"#).into_bytes()
    }

    fn task_xml(&self, start: &str) -> String {
        let description = self.purpose.spec().description;
        let enabled = match self.purpose {
            Purpose::Skills => "",
            Purpose::Sources => "<Enabled>true</Enabled>",
        };
        let [program, command, subcommand, flag] = self
            .argv
            .each_ref()
            .map(|arg| escape(&arg.to_string_lossy()));
        let project = escape(&self.project_root.to_string_lossy());
        format!(
            r#"<?xml version="1.0" encoding="UTF-16"?>
<Task xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task" version="1.2"><RegistrationInfo><Description>{description}</Description></RegistrationInfo><Triggers><CalendarTrigger><StartBoundary>{start}</StartBoundary>{enabled}<ScheduleByDay><DaysInterval>1</DaysInterval></ScheduleByDay></CalendarTrigger></Triggers><Principals><Principal id="Author"><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals><Settings><MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy><DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries><StartWhenAvailable>true</StartWhenAvailable><ExecutionTimeLimit>PT1H</ExecutionTimeLimit>{enabled}</Settings><Actions Context="Author"><Exec><Command>{program}</Command><Arguments>{command} {subcommand} {flag}</Arguments><WorkingDirectory>{project}</WorkingDirectory></Exec></Actions></Task>"#
        )
    }
}

fn source_plist_has_label(path: &Path, expected: &str) -> io::Result<bool> {
    use crate::fsx::{RegularOpenError, open_regular};
    use roxmltree::{Document, ParsingOptions};

    let (file, _) = open_regular(path).map_err(|error| match error {
        RegularOpenError::Open(error) | RegularOpenError::Inspect(error) => error,
    })?;
    let mut bytes = Vec::new();
    file.take(TOOL_LIMIT as u64 + 1).read_to_end(&mut bytes)?;
    let options = ParsingOptions {
        allow_dtd: true,
        ..ParsingOptions::default()
    };
    let Some(document) = std::str::from_utf8(&bytes)
        .ok()
        .filter(|xml| xml.len() <= TOOL_LIMIT)
        .and_then(|xml| Document::parse_with_options(xml, options).ok())
    else {
        return Ok(false);
    };
    let plist = document.root_element();
    let mut dictionaries = plist.children().filter(|node| node.is_element());
    let Some(dict) = dictionaries.next() else {
        return Ok(false);
    };
    if !plist.has_tag_name("plist") || !dict.has_tag_name("dict") || dictionaries.next().is_some() {
        return Ok(false);
    }
    let mut fields = dict.children().filter(|node| node.is_element());
    let mut matched = false;
    while let Some(key) = fields.next() {
        let Some(value) = fields.next() else {
            return Ok(false);
        };
        if !key.has_tag_name("key") || key.children().count() != 1 {
            return Ok(false);
        }
        if key.text() == Some("Label") {
            if matched
                || !value.has_tag_name("string")
                || value.children().count() != 1
                || value.text() != Some(expected)
            {
                return Ok(false);
            }
            matched = true;
        }
    }
    Ok(matched)
}

#[cfg(unix)]
fn lock_launch_agents(folder: &Path) -> io::Result<File> {
    let directory = File::open(folder)?;
    directory.lock()?;
    Ok(directory)
}

#[cfg(windows)]
fn windows_entry_id_path(root: &Path, canonical: PathBuf) -> PathBuf {
    use crate::fsx::windows_path::windows_long_paths_enabled;
    use std::path::{Component, Prefix};

    if matches!(root.components().next(), Some(Component::Prefix(prefix)) if prefix.kind().is_verbatim())
    {
        return canonical;
    }
    let Some(text) = canonical.to_str() else {
        return canonical;
    };
    let ordinary = match canonical.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::VerbatimDisk(_) => text[4..].to_owned(),
            Prefix::VerbatimUNC(_, _) => format!(r"\\{}", &text[8..]),
            _ => return canonical,
        },
        _ => return canonical,
    };
    if ordinary.encode_utf16().count() < 260 || windows_long_paths_enabled() {
        ordinary.into()
    } else {
        canonical
    }
}

fn path_text(path: &Path) -> Result<&str, io::Error> {
    path.to_str().filter(|text| text.chars().all(|ch| matches!(ch, '\t' | '\r' | '\n' | ' '..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..='\u{10ffff}')))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, format!("{} cannot be represented as a scheduler path", path.display())))
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

// Match subprocess.list2cmdline for the plan display, including the backslashes before quotes.
fn quote_arg(arg: &str) -> String {
    let quoted = arg.is_empty() || arg.contains([' ', '\t']);
    let mut out = String::new();
    if quoted {
        out.push('"');
    }
    let mut slashes = 0;
    for ch in arg.chars() {
        if ch == '\\' {
            slashes += 1;
            continue;
        }
        out.extend(std::iter::repeat_n(
            '\\',
            if ch == '"' { 2 * slashes + 1 } else { slashes },
        ));
        slashes = 0;
        out.push(ch);
    }
    out.extend(std::iter::repeat_n(
        '\\',
        if quoted { 2 * slashes } else { slashes },
    ));
    if quoted {
        out.push('"');
    }
    out
}

fn domain() -> String {
    #[cfg(unix)]
    {
        format!("gui/{}", rustix::process::getuid().as_raw())
    }
    #[cfg(windows)]
    {
        "gui".into()
    }
}

struct ToolOutput {
    success: bool,
    detail: String,
}

impl ToolOutput {
    fn from_process(output: proc::Output) -> Self {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Self {
            success: output.status.success(),
            detail: if stderr.trim().is_empty() {
                String::from_utf8_lossy(&output.stdout).into_owned()
            } else {
                stderr.into_owned()
            },
        }
    }

    fn timed_out() -> Self {
        Self {
            success: false,
            detail: String::new(),
        }
    }

    fn check(self, operation: &str) -> Result<(), ScheduleError> {
        if self.success {
            return Ok(());
        }
        Err(ScheduleError::new(
            "OAH_SCHEDULE_FAILED",
            format!(
                "{operation} failed: {}; check the OS scheduler permissions and retry",
                self.detail.trim().chars().take(300).collect::<String>()
            ),
        ))
    }
}

type Runner<'a> = dyn FnMut(&str, &[&OsStr]) -> Result<ToolOutput, ScheduleError> + 'a;

fn invoke(env: &Env) -> impl FnMut(&str, &[&OsStr]) -> Result<ToolOutput, ScheduleError> + '_ {
    |tool: &str, args: &[&OsStr]| {
        let found = resolve_tool(env, tool)?;
        let (program, args) = tool_argv(&found, args);
        match proc::run_args(env, program, &args, TIMEOUT, TOOL_LIMIT) {
            Ok(output) => Ok(ToolOutput::from_process(output)),
            Err(ProcError::Timeout) => Ok(ToolOutput::timed_out()),
            Err(ProcError::Spawn(error) | ProcError::Wait(error)) => Err(error.into()),
            Err(error) => Err(io::Error::other(error.to_string()).into()),
        }
    }
}

fn resolve_tool(env: &Env, tool: &str) -> Result<Resolved, ScheduleError> {
    match resolve(env, tool, Rule::host()) {
        Resolution::Found(found) => Ok(found),
        Resolution::Missing => Err(ScheduleError::new(
            "OAH_SCHEDULE_TOOL_MISSING",
            format!("{tool} was not found; the OS scheduler is unavailable"),
        )),
        Resolution::UnsupportedShim { path, reason } => Err(ScheduleError::new(
            "OAH_SCHEDULE_TOOL_MISSING",
            format!(
                "OAH_UNSUPPORTED_BATCH_SHIM: {}: {reason}. {}",
                path.display(),
                crate::error::hint_for("OAH_UNSUPPORTED_BATCH_SHIM").unwrap_or_default()
            ),
        )),
    }
}

fn tool_argv<'a>(found: &'a Resolved, args: &[&'a OsStr]) -> (&'a Path, Vec<&'a OsStr>) {
    let (program, prefix) = found.argv.split_first().expect("resolved program");
    let args = prefix
        .iter()
        .map(OsString::as_os_str)
        .chain(args.iter().copied())
        .collect();
    (Path::new(program), args)
}

fn run_launchctl(
    env: &Env,
    found: &Resolved,
    args: &[&OsStr],
    cancelled: impl Fn() -> bool,
) -> Result<ToolOutput, ScheduleError> {
    let (program, args) = tool_argv(found, args);
    let vars = env
        .vars()
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect::<Vec<_>>();
    let run = TreeRun {
        program,
        args: &args,
        env: &vars,
        cwd: env.cwd(),
        deadline: TIMEOUT,
        stdout_limit: TOOL_LIMIT,
        stderr_limit: TOOL_LIMIT,
        grace: Duration::from_millis(100),
    };
    match run_tree_until(&run, cancelled) {
        Ok(output) => Ok(ToolOutput::from_process(output)),
        Err(TreeError::Cancelled) => Err(ScheduleError::interrupted()),
        Err(TreeError::Timeout) => Ok(ToolOutput::timed_out()),
        Err(TreeError::Spawn(error) | TreeError::Wait(error)) => Err(error.into()),
        Err(TreeError::NotAbsolute) => {
            Err(io::Error::other("the program path is not absolute").into())
        }
        Err(TreeError::TooLarge) => Err(io::Error::other("it printed more than expected").into()),
    }
}
