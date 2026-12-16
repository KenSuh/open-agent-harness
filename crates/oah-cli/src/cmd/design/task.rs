use std::ffi::OsString;
use std::io;
use std::process::ExitCode;

use oah_core::{
    gates::binding::{read_task_gate_history, restore_task_gate_history},
    lease_document::{read_task_design, read_task_design_run},
    paths::{Env, Project},
};

mod arguments;

pub(super) use arguments::{Route, parse};

const USAGE: &str = "usage: oah design task [-h] [--json] [--check] [--run RUN]
                       [--evidence-plan EVIDENCE_PLAN] [--blob BLOB]
                       [--offset OFFSET] [--length LENGTH]
                       [--transport-cleanup] [--expect-origin EXPECT_ORIGIN]
                       [--expect-record EXPECT_RECORD]
                       [--expect-task-basis EXPECT_TASK_BASIS]
                       [--settle {failed,aborted}] [--retain] [--gate-history]
                       [--page PAGE] [--restore-gate-history PAGE]
                       [--expect-current EXPECT_CURRENT]
                       task";
const HELP: &str = "
positional arguments:
  task

options:
  -h, --help            show this help message and exit
  --json                print the state and the design text as JSON
  --check               exit 1 unless the task's design permits work
  --run RUN             one run of the task: its design transport origin,
                        history and the actions it is eligible for (reads
                        only, unless --transport-cleanup)
  --evidence-plan EVIDENCE_PLAN
                        with --run: the run's read plan (its manifest sha256
                        hex)
  --blob BLOB           with --run and --evidence-plan: print one exact chunk
                        of this DATA file as ReadChunkV1 JSON (reads only)
  --offset OFFSET       the chunk's byte offset (default 0)
  --length LENGTH       the chunk's byte length (at most 32768)
  --transport-cleanup   with --run: remove the run's exact unchanged design
                        data, or with --retain record it as retained; needs
                        the exact --expect-* values a --run readout prints
  --expect-origin EXPECT_ORIGIN
                        the origin sha256 the readout printed
  --expect-record EXPECT_RECORD
                        the latest record SEQUENCE:DIGEST the readout printed
  --expect-task-basis EXPECT_TASK_BASIS
                        the task basis digest the readout printed
  --settle {failed,aborted}
                        how a run without a recorded exit is settled (needs a
                        qualified changed-boot profile)
  --retain              acknowledge the data as retained instead of removing
                        it
  --gate-history        the task's gate evidence history: the live recent
                        page, or one archive page (reads only)
  --page PAGE           with --gate-history: an archive page's sha256 hex
  --restore-gate-history PAGE
                        rebuild a lost or damaged live gate binding file from
                        this exact archive page
  --expect-current EXPECT_CURRENT
                        with --restore-gate-history: the live file's sha256
                        hex now, or 'absent'\n";

pub(super) fn dispatch(args: &[OsString], direct_help: bool) -> Option<ExitCode> {
    let code = match parse(args, direct_help) {
        Route::Legacy => return None,
        Route::Help => {
            super::emit(io::stdout(), &format!("{USAGE}\n{HELP}"));
            ExitCode::SUCCESS
        }
        Route::Usage(error) => super::argument_error(USAGE, "oah design task", &error),
        Route::Unknown(values) => super::argument_error(
            super::ROOT_USAGE,
            "oah",
            &format!("unrecognized arguments: {}", values.join(" ")),
        ),
        Route::Read { name, json, check } => {
            with_project(|env, project| read_task_design(env, project, &name, json, check))
        }
        Route::Run { name, run, json } => with_project(|env, project| {
            read_task_design_run(env, project, &name, &run, json).map(|text| (0, text))
        }),
        #[cfg(any(target_os = "macos", windows))]
        Route::Blob {
            name,
            run,
            manifest,
            blob,
            bounds: [offset, length],
        } => {
            #[cfg(target_os = "macos")]
            let code = with_project(|_, project| {
                oah_core::lease_document::read_task_design_blob(
                    project,
                    &name,
                    &run,
                    manifest.as_deref(),
                    &blob,
                    offset.unwrap_or_default(),
                    length,
                )
                .map(|text| (0, text))
            });
            #[cfg(windows)]
            let code = {
                use oah_core::lease_document::WindowsDesignBlobRoot;

                let root = Env::from_process()
                    .map_err(|error| (69, error.to_string()))
                    .and_then(|env| WindowsDesignBlobRoot::open(&env, &super::git_project(&env)?));
                let result = match root {
                    Ok(Some(root)) => oah_core::lease_document::read_task_design_blob(
                        &root,
                        &name,
                        &run,
                        manifest.as_deref(),
                        &blob,
                        offset.unwrap_or_default(),
                        length,
                    )
                    .map(|text| (0, text)),
                    Ok(None) => return crate::source_compat::handoff(),
                    Err(error) => Err(error),
                };
                emit_result(result)
            };
            code
        }
        Route::History { name, page, json } => with_project(|_, project| {
            read_task_gate_history(project, &name, page.as_deref(), json).map(|text| (0, text))
        }),
        Route::Restore {
            name,
            page,
            expect_current,
        } => with_project(|env, project| {
            restore_task_gate_history(env, project, &name, &page, expect_current.as_deref())
                .map(|text| (0, text))
        }),
    };
    Some(code)
}

fn with_project(
    run: impl FnOnce(&Env, &Project) -> Result<(u8, String), (u8, String)>,
) -> ExitCode {
    let result = Env::from_process()
        .map_err(|error| (69, error.to_string()))
        .and_then(|env| run(&env, &super::git_project(&env)?));
    emit_result(result)
}

fn emit_result(result: Result<(u8, String), (u8, String)>) -> ExitCode {
    match result {
        Ok((code, output)) => {
            super::emit(io::stdout(), &output);
            ExitCode::from(code)
        }
        Err((code, error)) => {
            super::emit(io::stderr(), &format!("{error}\n"));
            ExitCode::from(code)
        }
    }
}
