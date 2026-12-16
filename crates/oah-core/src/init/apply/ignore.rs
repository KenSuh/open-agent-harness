use std::{collections::BTreeSet, fs, path::Path, time::Duration};

use crate::{
    fsx::links::{self, Entry},
    paths::{Env, find_git},
    proc::{self, Run},
};

use super::super::{gitignore_sources, plan_files::resolved_path};

const INDEX_UNVERIFIED: &str = "OAH_INIT_IGNORE_UNVERIFIED: the index could not be checked. Check repository permissions, then run oah init again";
const WALK_UNVERIFIED: &str = "OAH_INIT_IGNORE_UNVERIFIED: ignore protection could not be checked. Check directory permissions, then run oah init again";

pub(super) fn problems(env: &Env, root: &Path, unlazy_copy: bool) -> Vec<String> {
    match verify(env, root, unlazy_copy) {
        Ok(problems) => problems,
        Err(detail) => vec![detail.into()],
    }
}

fn verify(env: &Env, root: &Path, unlazy_copy: bool) -> Result<Vec<String>, &'static str> {
    let git = find_git(env).map_err(|_| INDEX_UNVERIFIED)?;
    let run = |args: &[&str]| {
        let args: Vec<_> = ["-c", "core.fsmonitor=false"]
            .into_iter()
            .chain(args.iter().copied())
            .collect();
        proc::run_args_in(
            env,
            &git,
            &args,
            Duration::from_secs(30),
            16 << 20,
            Some(root),
            None,
        )
    };
    let index = run(&["ls-files", "--stage", "-z"]).map_err(|_| INDEX_UNVERIFIED)?;
    let others = run(&["ls-files", "--others", "-z"]).map_err(|_| INDEX_UNVERIFIED)?;
    let case = run(&["config", "--type=bool", "--get", "core.ignorecase"])
        .map_err(|_| INDEX_UNVERIFIED)?;
    if !index.status.success()
        || !others.status.success()
        || !matches!(case.status.code(), Some(0 | 1))
    {
        return Err(INDEX_UNVERIFIED);
    }
    let gitlinks: BTreeSet<_> = std::str::from_utf8(&index.stdout)
        .map_err(|_| INDEX_UNVERIFIED)?
        .split('\0')
        .filter(|row| row.starts_with("160000 "))
        .filter_map(|row| row.split_once('\t').map(|(_, path)| path))
        .collect();
    let ignorecase = case.stdout.starts_with(b"true");
    let patterns: Vec<_> = gitignore_sources(unlazy_copy)
        .flat_map(str::lines)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect();
    let mut probes: Vec<_> = patterns
        .iter()
        .map(|pattern| {
            let sample = pattern.replace("**/", "").replace('*', "oah-init-probe");
            let probe = if pattern.ends_with('/') {
                format!("{sample}oah-init-probe")
            } else {
                sample
            };
            BTreeSet::from([probe])
        })
        .collect();
    let mut dirs = vec![String::new()];
    while let Some(dir) = dirs.pop() {
        if gitlinks.contains(dir.as_str()) {
            continue;
        }
        let mut names = Vec::new();
        for child in fs::read_dir(root.join(&dir)).map_err(|_| WALK_UNVERIFIED)? {
            let child = child.map_err(|_| WALK_UNVERIFIED)?;
            let name = child
                .file_name()
                .into_string()
                .map_err(|_| WALK_UNVERIFIED)?;
            if name != ".git" && matches!(links::inspect(&child.path()), Ok(Entry::Directory)) {
                dirs.push(join(&dir, &name));
            }
            names.push(name);
        }
        add_probes(&patterns, &mut probes, &dir, &names, ignorecase);
    }

    let mut resolved = Vec::new();
    let mut input = Vec::new();
    for paths in probes {
        let mut group = Vec::new();
        for path in paths {
            let target = ignore_path(root, path);
            if let Some(target) = &target {
                input.extend_from_slice(target.as_bytes());
                input.push(0);
            }
            group.push(target);
        }
        resolved.push(group);
    }
    let request = Run {
        program: &git,
        args: &[
            "-c",
            "core.fsmonitor=false",
            "check-ignore",
            "--no-index",
            "-z",
            "--stdin",
        ],
        deadline: Duration::from_secs(30),
        limit: 128 << 10,
    };
    let checked = proc::run_buffered_input(env, &request, root, input)
        .ok()
        .filter(|output| matches!(output.status.code(), Some(0 | 1)));
    let protected = checked.as_ref().map(|output| {
        output
            .stdout
            .split(|&byte| byte == 0)
            .collect::<BTreeSet<_>>()
    });
    Ok(patterns.into_iter().zip(resolved).filter_map(|(pattern, paths)| {
        paths.iter().any(|target| target.as_ref().is_none_or(|target| {
            protected.as_ref().map_or_else(
                || !run(&["check-ignore", "--no-index", "-q", "--", target]).is_ok_and(|output| output.status.success()),
                |paths| !paths.contains(target.as_bytes()),
            )
        }))
            .then(|| format!("OAH_INIT_IGNORE_UNPROTECTED: required pattern {pattern} does not protect every checked path. Fix overriding negations in the root or nested .gitignore files, then run oah init again"))
    }).collect())
}

fn ignore_path(root: &Path, path: String) -> Option<String> {
    let mut parent = root.to_path_buf();
    let mut parts = path.split('/').peekable();
    while let Some(part) = parts.next() {
        if parts.peek().is_none() {
            break;
        }
        parent.push(part);
        if matches!(
            links::inspect(&parent),
            Ok(Entry::Symlink { .. } | Entry::Junction { .. })
        ) {
            return resolved_path(root, &path).ok();
        }
    }
    Some(path)
}

fn add_probes(
    patterns: &[&str],
    probes: &mut [BTreeSet<String>],
    dir: &str,
    names: &[String],
    ignorecase: bool,
) {
    let fold = |value: &str| {
        if ignorecase {
            value.to_ascii_lowercase()
        } else {
            value.to_owned()
        }
    };
    let folded_dir = fold(dir);
    for (&pattern, probes) in patterns.iter().zip(probes) {
        let (parent, leaf) = pattern
            .trim_end_matches('/')
            .rsplit_once('/')
            .unwrap_or(("", pattern));
        let dir_matches = if let Some(suffix) = parent.strip_prefix("**/") {
            folded_dir.rsplit('/').next() == Some(suffix)
        } else if let Some(prefix) = parent.strip_suffix("/*") {
            folded_dir
                .rsplit_once('/')
                .is_some_and(|(found, _)| found == prefix)
        } else {
            folded_dir == parent
        };
        if !parent.is_empty() && !dir_matches {
            continue;
        }
        let with_probe = |name: &str| {
            let relative = join(dir, name);
            if pattern.ends_with('/') {
                format!("{relative}/oah-init-probe")
            } else {
                relative
            }
        };
        probes.insert(with_probe(&leaf.replace('*', "oah-init-probe")));
        for name in names {
            let folded = fold(name);
            let matches = leaf
                .split_once('*')
                .map_or(folded == fold(leaf), |(prefix, suffix)| {
                    folded
                        .strip_prefix(prefix)
                        .is_some_and(|rest| rest.ends_with(suffix))
                });
            if matches {
                probes.insert(with_probe(name));
            }
        }
    }
}

fn join(dir: &str, leaf: &str) -> String {
    if dir.is_empty() {
        leaf.into()
    } else {
        format!("{dir}/{leaf}")
    }
}
