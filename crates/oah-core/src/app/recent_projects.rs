use super::{Ctx, open_selected, project_open};
use crate::Error;
use crate::dto::{ProjectDto, RecentProject, RecentProjectReq, display_path};
use crate::fsx::{FileLock, FsxError, FsxErrorKind, RegularOpenError, open_regular, write_atomic};
use crate::paths::{canonical_folder, folder_id, user_state_dir};
use crate::workflow::WorkflowError;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

const LIMIT: usize = 12;
const MAX_BYTES: u64 = 64 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: String,
    folder: PathBuf,
}

fn store(ctx: &Ctx<'_>) -> Result<PathBuf, Error> {
    Ok(user_state_dir(ctx.env)?.join("desktop-recent-projects.json"))
}

fn entries(path: &Path) -> Result<Vec<Entry>, FsxError> {
    let file = match open_regular(path) {
        Ok((file, _)) => file,
        Err(RegularOpenError::Inspect(error)) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(Vec::new());
        }
        Err(RegularOpenError::Inspect(error) | RegularOpenError::Open(error)) => {
            return Err(FsxError::io(
                FsxErrorKind::Io,
                path,
                "cannot read recent projects",
                error,
            ));
        }
    };
    let unreadable = || FsxError::new(FsxErrorKind::Io, path, "invalid recent projects file");
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            FsxError::io(FsxErrorKind::Io, path, "cannot read recent projects", error)
        })?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(unreadable());
    }
    let entries: Vec<Entry> = serde_json::from_slice(&bytes).map_err(|_| unreadable())?;
    if entries.len() > LIMIT
        || entries
            .iter()
            .any(|entry| !entry.folder.is_absolute() || folder_id(&entry.folder) != entry.id)
    {
        return Err(unreadable());
    }
    Ok(entries)
}

pub fn project_recent(ctx: &Ctx<'_>) -> Result<Vec<RecentProject>, Error> {
    Ok(entries(&store(ctx)?)?
        .into_iter()
        .map(|entry| RecentProject {
            id: entry.id,
            root: display_path(ctx.env, &entry.folder),
        })
        .collect())
}

fn remember(ctx: &Ctx<'_>, project: &ProjectDto) -> Result<(), Error> {
    let Some(held) = ctx.session.project_pin() else {
        return Ok(());
    };
    if held.project_id != project.id || held.root.to_str().is_none() {
        return Ok(());
    }
    held.pin?.verify_selection()?;
    let path = store(ctx)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            FsxError::io(
                FsxErrorKind::Io,
                parent,
                "cannot create local state folder",
                error,
            )
        })?;
    }
    let _lock = FileLock::acquire(&path, Default::default())?;
    let mut history = entries(&path)?;
    if !ctx.session.holds_selection(held.selection, &project.id) {
        return Ok(());
    }
    history.retain(|entry| entry.id != project.id);
    history.insert(
        0,
        Entry {
            id: project.id.clone(),
            folder: held.root,
        },
    );
    history.truncate(LIMIT);
    let bytes = serde_json::to_vec(&history)
        .map_err(|_| FsxError::new(FsxErrorKind::Io, &path, "cannot encode recent projects"))?;
    if bytes.len() as u64 <= MAX_BYTES {
        write_atomic(&path, &bytes)?;
    }
    Ok(())
}

pub fn project_open_picked(ctx: &Ctx<'_>, folder: &Path) -> Result<ProjectDto, Error> {
    let project = project_open(ctx, folder)?;
    let _ = remember(ctx, &project);
    Ok(project)
}

pub fn project_open_recent(ctx: &Ctx<'_>, req: RecentProjectReq) -> Result<ProjectDto, Error> {
    let picked = entries(&store(ctx)?)?
        .into_iter()
        .find(|entry| entry.id == req.id)
        .ok_or(WorkflowError::ProjectChanged)?;
    let project = open_entry(ctx, &picked)?;
    let _ = remember(ctx, &project);
    Ok(project)
}

fn open_entry(ctx: &Ctx<'_>, picked: &Entry) -> Result<ProjectDto, Error> {
    if canonical_folder(&picked.folder)? != picked.folder {
        return Err(WorkflowError::ProjectChanged.into());
    }
    open_selected(ctx, &picked.folder, Some(&picked.id))
}

pub fn project_restore_recent(ctx: &Ctx<'_>) -> Result<Option<ProjectDto>, Error> {
    if let Some(picked) = entries(&store(ctx)?)?.first() {
        return open_entry(ctx, picked).map(Some);
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Session;
    use crate::paths::Env;
    use crate::tasks::{CancelToken, NoProgress};

    #[test]
    fn remembers_native_picks_across_launches_and_reopens_only_by_stored_id() {
        let tmp = tempfile::tempdir().unwrap();
        let root = canonical_folder(tmp.path()).unwrap();
        let a = root.join("project a");
        let b = root.join("project b");
        let home = root.join("home");
        for folder in [&a, &b, &home] {
            fs::create_dir(folder).unwrap();
        }
        let env = Env::new(&root)
            .unwrap()
            .with(
                "PATH",
                std::env::var_os("PATH").expect("Git is on the test runner's PATH"),
            )
            .with("OAH_HOME", home.join(".oah"))
            .with("HOME", &home)
            .with("USERPROFILE", &home);
        let cancel = CancelToken::new();
        let original = Session::new(env.clone());
        let ctx = original.ctx(&cancel, &NoProgress);
        assert!(project_recent(&ctx).unwrap().is_empty());
        let first = project_open_picked(&ctx, &a).unwrap();
        let second = project_open_picked(&ctx, &b).unwrap();
        let reloaded = Session::new(env);
        let ctx = reloaded.ctx(&cancel, &NoProgress);
        let ids = |ctx: &Ctx<'_>| {
            project_recent(ctx)
                .unwrap()
                .into_iter()
                .map(|entry| entry.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&ctx), [second.id.clone(), first.id.clone()]);
        assert!(
            project_open_recent(
                &ctx,
                RecentProjectReq {
                    id: a.display().to_string()
                }
            )
            .is_err()
        );
        assert!(reloaded.project().is_none());
        assert_eq!(project_restore_recent(&ctx).unwrap().unwrap().id, second.id);
        assert_eq!(ids(&ctx), [second.id.clone(), first.id.clone()]);
        assert_eq!(
            project_open_recent(
                &ctx,
                RecentProjectReq {
                    id: first.id.clone()
                }
            )
            .unwrap()
            .id,
            first.id
        );
        assert_eq!(ids(&ctx), [first.id, second.id]);
    }
}
