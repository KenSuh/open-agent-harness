use super::{Arg, ArgAction, ArgMatches, BigInt, Command, Env, ValueParser, parse_revision};
use oah_core::lease_document::{
    DesignRevisionCommand, DesignRevisionRequest, write_design_revision,
};
use oah_core::paths::Project;
use std::io;

pub(super) const NEW_USAGE: &str =
    "usage: oah design new [-h] --title TITLE --file FILE [--part NAME=FILE]
                      [--reason REASON] [--event EVENT]
                      project design";
pub(super) const NEW_HELP: &str = "
positional arguments:
  project
  design            the design ID, such as booking

options:
  -h, --help        show this help message and exit
  --title TITLE
  --file FILE       the design text, or - for standard input
  --part NAME=FILE  another part, such as request=FILE (the user's own words);
                    repeat for more
  --reason REASON
  --event EVENT\n";
pub(super) const SAVE_USAGE: &str = "usage: oah design save [-h] --expect-revision EXPECT_REVISION
                       --expect-digest EXPECT_DIGEST --reason REASON
                       [--from-wiki] [--file FILE] [--part NAME=FILE]
                       [--drop-part NAME] [--title TITLE] [--event EVENT]
                       project design";
pub(super) const SAVE_HELP: &str = "
positional arguments:
  project
  design

options:
  -h, --help            show this help message and exit
  --expect-revision EXPECT_REVISION
                        the revision you read
  --expect-digest EXPECT_DIGEST
                        that revision's digest
  --reason REASON       why the design changes, in one line
  --from-wiki           take every part from the edited wiki page
  --file FILE           new design text, or - for standard input
  --part NAME=FILE
  --drop-part NAME
  --title TITLE
  --event EVENT\n";
pub(super) const ACCEPT_USAGE: &str =
    "usage: oah design accept [-h] --revision REVISION --digest DIGEST
                         --reason REASON [--event EVENT]
                         project design";
pub(super) const ACCEPT_HELP: &str = "
positional arguments:
  project
  design

options:
  -h, --help           show this help message and exit
  --revision REVISION
  --digest DIGEST
  --reason REASON      who approved it and why, in one line
  --event EVENT\n";

fn option(name: &'static str, value: &'static str) -> Arg {
    Arg::new(name)
        .long(name)
        .value_name(value)
        .allow_negative_numbers(true)
}

fn positional_numbers(action: Command) -> Command {
    action
        .mut_arg("project", |arg| arg.allow_negative_numbers(true))
        .mut_arg("design", |arg| arg.allow_negative_numbers(true))
}

pub(super) fn new(action: Command) -> Command {
    positional_numbers(action)
        .arg(option("title", "TITLE").required(true))
        .arg(option("file", "FILE").required(true))
        .arg(option("part", "NAME=FILE").action(ArgAction::Append))
        .arg(option("reason", "REASON").default_value("Created"))
        .arg(option("event", "EVENT"))
}

pub(super) fn save(action: Command) -> Command {
    positional_numbers(action)
        .arg(
            option("expect-revision", "EXPECT_REVISION")
                .required(true)
                .value_parser(ValueParser::new(parse_revision)),
        )
        .arg(option("expect-digest", "EXPECT_DIGEST").required(true))
        .arg(option("reason", "REASON").required(true))
        .arg(
            Arg::new("from-wiki")
                .long("from-wiki")
                .action(ArgAction::SetTrue),
        )
        .arg(option("file", "FILE"))
        .arg(option("part", "NAME=FILE").action(ArgAction::Append))
        .arg(option("drop-part", "NAME").action(ArgAction::Append))
        .arg(option("title", "TITLE"))
        .arg(option("event", "EVENT"))
}

pub(super) fn accept(action: Command, revision: Arg) -> Command {
    positional_numbers(action)
        .arg(revision.required(true))
        .arg(option("digest", "DIGEST").required(true))
        .arg(option("reason", "REASON").required(true))
        .arg(option("event", "EVENT"))
}

pub(super) fn execute(
    env: &Env,
    project: &Project,
    action: &str,
    args: &ArgMatches,
) -> Result<String, (u8, String)> {
    let get = |name| args.get_one::<String>(name).map(String::as_str);
    let required = |name| get(name).expect("required design argument");
    let values = |name| {
        args.get_many::<String>(name)
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect()
    };
    let number = |name| args.get_one::<BigInt>(name).expect("required revision");
    let command = match action {
        "new" => DesignRevisionCommand::New {
            title: required("title"),
            file: required("file"),
            parts: values("part"),
        },
        "save" => DesignRevisionCommand::Save {
            revision: number("expect-revision"),
            digest: required("expect-digest"),
            from_wiki: args.get_flag("from-wiki"),
            file: get("file"),
            parts: values("part"),
            drop: values("drop-part"),
            title: get("title"),
        },
        "accept" => DesignRevisionCommand::Accept {
            revision: number("revision"),
            digest: required("digest"),
        },
        _ => unreachable!("design revision command"),
    };
    write_design_revision(
        env,
        project,
        DesignRevisionRequest {
            project: required("project"),
            design: required("design"),
            reason: required("reason"),
            event: get("event"),
            command,
        },
        io::stdin().lock(),
    )
    .map_err(|error| (error.exit_code(), error.to_string()))
}
