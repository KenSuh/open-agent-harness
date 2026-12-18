// 하위 명령 모음: doctor·sections·rules·project-tools·skills·status 와 옛 hook 답을 두고, 핵심 오류를 C5 모양(--json 이면 표준 출력의 JSON, 아니면 한 줄)으로 알린다.
pub mod bridge;
pub mod call;
pub mod capabilities;
pub mod check;
pub mod checkin;
pub mod ci;
pub mod context_mode;
pub mod design;
pub mod doctor;
pub mod eval;
pub mod finish;
pub mod fix;
pub mod gates;
pub mod graph;
pub mod hook;
pub mod hooks;
pub mod impact;
pub mod init;
pub mod intent;
pub mod log;
pub mod mcp_serve;
pub mod models;
pub mod packet;
pub mod preflight;
pub mod recommend;

pub mod project_tools;
pub mod release;
pub mod renew;
pub mod review_summary;
pub mod rules;
pub mod sections;
pub mod skills;
pub mod sources;
pub mod start;
pub mod status;
pub mod supervisor;
pub mod update;
pub mod wiki;

use fancy_regex::Regex;
use oah_core::paths::Env;
use oah_core::{Error, ErrorDto};
use serde::Serialize;
use std::process::ExitCode;
use std::sync::LazyLock;

const ROOT_COMMANDS: &str = "bridge, call, wait, worker-run, capabilities, check, ci, design, doctor, eval, fix, \
    gates, graph, hook, hooks, impact, init, intent, land, start, renew, status, finish, release, log, models, \
    packet, preflight, recommend, review, rules, skills, sources, update, wiki";

/// A usage error (v0.4:src/oah/doctor.py:28).
pub const USAGE: u8 = 2;
/// A refusal with a typed `OAH_*` error.
pub const REFUSED: u8 = 1;
/// The environment failed: no answer from upstream, a store OAH cannot use, a file it cannot write (CONTRACTS C5).
pub const ENVIRONMENT: u8 = 69;

fn argparse_option_like(value: &str) -> bool {
    static NEGATIVE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^-\.?\d").expect("negative number prefix"));
    value.starts_with('-')
        && value.len() > 1
        && !value.contains(' ')
        && !NEGATIVE.is_match(value).expect("negative number prefix")
}

/// `{"error": {code, message, hint}}` (CONTRACTS C5).
#[derive(Serialize)]
struct Refusal<'a> {
    error: &'a ErrorDto,
}

/// Reports `error` the C5 way: with `--json` one JSON value on stdout, else `CODE: message` on stderr; exit 1.
pub fn refuse(env: &Env, error: &Error, json: bool) -> ExitCode {
    let (stdout, stderr) = error_text(env, error, json);
    print!("{stdout}");
    eprint!("{stderr}");
    ExitCode::from(REFUSED)
}

/// The C5 report of `error` as (stdout, stderr): with `--json` one JSON value for stdout, else `CODE: message`
/// for stderr.
pub fn error_text(env: &Env, error: &Error, json: bool) -> (String, String) {
    error_dto_text(&error.to_dto(env), json)
}

fn error_dto_text(dto: &ErrorDto, json: bool) -> (String, String) {
    if json {
        match serde_json::to_string_pretty(&Refusal { error: dto }) {
            Ok(text) => (format!("{text}\n"), String::new()),
            Err(_) => (String::new(), format!("{}: {}\n", dto.code, dto.message)),
        }
    } else {
        (
            String::new(),
            format!("{}: {}\n", dto.code, dto.message.replace('\n', " ")),
        )
    }
}

/// An environment for showing an error when the process's own cannot be read: no home, so paths stay whole.
pub fn fallback_env() -> Env {
    Env::new(std::env::temp_dir()).expect("the temporary folder is absolute")
}
