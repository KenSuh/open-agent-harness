use oah_core::graph::{Action, Error, Graph};
use oah_core::intent::python_repr;
use oah_core::paths::Env;
use std::ffi::OsString;
use std::io::{self, Write};
use std::time::Duration;

const ROOT_USAGE: &str = "usage: oah [-h] [--version] <command> ...";
const GRAPH_USAGE: &str = "usage: oah graph [-h] <graph command> ...";
const REPORT_USAGE: &str = "usage: oah graph report [-h]";
const ACTIONS: [Action; 4] = [Action::Update, Action::Query, Action::Path, Action::Explain];
const GRAPH_HELP: &str = "\n\
positional arguments:\n  \
<graph command>\n    \
update         re-extract code and update the graph (default path: the\n                   \
repository root)\n    \
query          answer a question from the graph: oah graph query\n                   \
\"<question>\"\n    \
path           shortest path between two nodes: oah graph path \"A\" \"B\"\n    \
explain        explain a node and its neighbours: oah graph explain \"X\"\n    \
report         print graphify-out/GRAPH_REPORT.md\n\n\
options:\n  \
-h, --help       show this help message and exit\n";
const REPORT_HELP: &str = "\noptions:\n  -h, --help  show this help message and exit\n";

pub fn command() -> clap::Command {
    clap::Command::new("graph")
        .about("Use the graphify knowledge graph when graphify is installed")
        .subcommands(ACTIONS.map(|action| clap::Command::new(action.name())))
        .subcommand(clap::Command::new("report"))
}

pub fn dispatch(args: &[OsString]) -> Option<i32> {
    if args.iter().map(OsString::as_os_str).eq(["help", "graph"]) {
        return Some(render(Stop::GraphHelp));
    }
    match args {
        [command, extra @ ..] if command == "graph" => Some(run(extra, None)),
        [separator, command, extra @ ..] if separator == "--" && command == "graph" => {
            Some(run(extra, None))
        }
        _ => None,
    }
}

enum Request<'a> {
    Forward(Action, &'a [OsString]),
    Report,
}

enum Stop {
    GraphHelp,
    ReportHelp,
    GraphError(String),
    ReportError(String),
    Unrecognized(String),
}

enum HelpFlag<'a> {
    Requested,
    ExplicitValue(&'a str),
    Other,
}

fn help_flag(arg: &str) -> HelpFlag<'_> {
    let (name, value) = arg
        .split_once('=')
        .map_or((arg, None), |(name, value)| (name, Some(value)));
    match value {
        Some(value) if name == "-h" || (name.len() > 2 && "--help".starts_with(name)) => {
            HelpFlag::ExplicitValue(value)
        }
        _ if arg.starts_with("-h") || (arg.len() > 2 && "--help".starts_with(arg)) => {
            HelpFlag::Requested
        }
        _ => HelpFlag::Other,
    }
}

fn parse(args: &[OsString]) -> Result<Request<'_>, Stop> {
    let mut unknown = Vec::new();
    let mut separated = false;
    for (index, word) in args.iter().enumerate() {
        let word = word.to_string_lossy();
        if !separated {
            match help_flag(&word) {
                HelpFlag::Requested => return Err(Stop::GraphHelp),
                HelpFlag::ExplicitValue(value) => return Err(Stop::GraphError(help_value(value))),
                HelpFlag::Other if word == "--" => {
                    separated = true;
                    continue;
                }
                HelpFlag::Other if looks_like_option(&word) => {
                    unknown.push(word);
                    continue;
                }
                HelpFlag::Other => {}
            }
        }
        let tail = &args[index + 1..];
        if let Some(action) = ACTIONS.into_iter().find(|a| a.name() == word) {
            return if unknown.is_empty() {
                Ok(Request::Forward(action, tail))
            } else {
                Err(Stop::Unrecognized(unknown.join(" ")))
            };
        }
        if word != "report" {
            let choices = [ACTIONS.map(Action::name).as_slice(), &["report"]].concat();
            return Err(Stop::GraphError(format!(
                "argument <graph command>: invalid choice: {} (choose from {})",
                python_repr(&word),
                choices.join(", "),
            )));
        }
        for flag in tail.iter().take_while(|arg| *arg != "--") {
            match help_flag(&flag.to_string_lossy()) {
                HelpFlag::Requested => return Err(Stop::ReportHelp),
                HelpFlag::ExplicitValue(value) => return Err(Stop::ReportError(help_value(value))),
                HelpFlag::Other => {}
            }
        }
        unknown.extend(tail.iter().map(|arg| arg.to_string_lossy()));
        return if unknown.is_empty() {
            Ok(Request::Report)
        } else {
            Err(Stop::Unrecognized(unknown.join(" ")))
        };
    }
    Err(Stop::GraphError(
        "the following arguments are required: <graph command>".to_owned(),
    ))
}

fn looks_like_option(arg: &str) -> bool {
    arg.strip_prefix('-').is_some_and(|rest| {
        let numeric = rest.strip_prefix('.').unwrap_or(rest);
        !rest.is_empty() && !numeric.starts_with(|ch: char| ch.is_ascii_digit())
    }) && !arg.contains(' ')
}

fn help_value(value: &str) -> String {
    format!(
        "argument -h/--help: ignored explicit argument {}",
        python_repr(value)
    )
}

fn render(stop: Stop) -> i32 {
    let (usage, command, message) = match stop {
        Stop::GraphHelp => return emit_stdout(format!("{GRAPH_USAGE}\n{GRAPH_HELP}").as_bytes()),
        Stop::ReportHelp => {
            return emit_stdout(format!("{REPORT_USAGE}\n{REPORT_HELP}").as_bytes());
        }
        Stop::GraphError(message) => (GRAPH_USAGE, " graph", message),
        Stop::ReportError(message) => (REPORT_USAGE, " graph report", message),
        Stop::Unrecognized(args) => (ROOT_USAGE, "", format!("unrecognized arguments: {args}")),
    };
    emit_stderr(format!("{usage}\noah{command}: error: {message}\n").as_bytes());
    i32::from(super::USAGE)
}

fn run(args: &[OsString], short_budget: Option<Duration>) -> i32 {
    let request = match parse(args) {
        Ok(request) => request,
        Err(stop) => return render(stop),
    };
    let result = Env::from_process().map_err(Error::Paths).and_then(|env| {
        let graph = Graph::open(&env)?;
        match request {
            Request::Report => Ok(emit_stdout(&graph.report()?)),
            Request::Forward(action, tail) => {
                let result = graph.run(action, tail, short_budget.unwrap_or_else(|| action.deadline()))?;
                let output_exit = emit_stdout(&result.stdout);
                emit_stderr(&result.stderr);
                if let Some(exit) = result.exit {
                    return Ok(if output_exit == 0 { exit } else { output_exit });
                }
                emit_stderr(format!(
                    "OAH_GRAPH_TIMEOUT: graphify {} did not finish in time and was stopped; retry, or run graphify directly for very large repositories\n",
                    action.name()
                ).as_bytes());
                Ok(i32::from(super::ENVIRONMENT))
            }
        }
    });
    result.unwrap_or_else(|error| {
        emit_stderr(format!("{error}\n").as_bytes());
        error.exit_code()
    })
}

fn emit(stream: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    let text = String::from_utf8_lossy(bytes);
    if cfg!(windows) {
        stream.write_all(text.replace('\n', "\r\n").as_bytes())?;
    } else {
        stream.write_all(text.as_bytes())?;
    }
    stream.flush()
}

fn emit_stdout(bytes: &[u8]) -> i32 {
    match emit(&mut io::stdout().lock(), bytes) {
        Ok(()) => 0,
        Err(error) => {
            emit_stderr(format!("OAH_GRAPH_OUTPUT: {error}\n").as_bytes());
            1
        }
    }
}

fn emit_stderr(bytes: &[u8]) {
    if emit(&mut io::stderr().lock(), bytes).is_err() {
        std::process::exit(1);
    }
}

#[cfg(test)]
#[test]
fn graph_with_test_deadline() {
    if std::env::var_os("OAH_GRAPH_ORACLE_TIMEOUT").is_some() {
        std::process::exit(run(
            &["query".into(), "timeout".into()],
            Some(Duration::from_secs(1)),
        ));
    }
}
