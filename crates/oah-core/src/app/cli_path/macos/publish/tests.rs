use super::*;
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Point {
    Staged,
    Renamed,
    Synced,
}

#[derive(Debug, Clone, Copy)]
enum Change {
    ReplaceStage,
    MoveStage,
    EditStage,
    ReplaceTarget,
    Fail,
}

thread_local! {
    static RACE: std::cell::RefCell<Option<(PathBuf,Point,Change)>> = const {std::cell::RefCell::new(None)};
}

pub(super) fn interleave(temp: &str, point: Point) -> io::Result<()> {
    let Some((home, _, change)) =
        RACE.with_borrow_mut(|race| race.take_if(|(_, when, _)| *when == point))
    else {
        return Ok(());
    };
    let stage = home.join(temp);
    let other = home.join("newer");
    fs::write(&other, b"newer").unwrap();
    match change {
        Change::ReplaceStage => fs::rename(other, stage).unwrap(),
        Change::EditStage => fs::write(stage, b"newer").unwrap(),
        Change::MoveStage => fs::rename(stage, home.join("saved")).unwrap(),
        Change::ReplaceTarget => fs::rename(other, home.join(".zprofile")).unwrap(),
        Change::Fail => return Err(io::ErrorKind::StorageFull.into()),
    }
    Ok(())
}

#[test]
fn stage_and_target_replacements_survive_publish_or_rollback() {
    use Change::{EditStage, Fail, MoveStage, ReplaceStage, ReplaceTarget};
    use Point::{Renamed, Staged, Synced};
    for (existing, point, change) in [
        (false, Renamed, ReplaceTarget),
        (true, Renamed, ReplaceStage),
        (true, Renamed, EditStage),
        (true, Renamed, MoveStage),
        (true, Renamed, ReplaceTarget),
        (true, Staged, ReplaceTarget),
        (true, Staged, ReplaceStage),
        (true, Staged, EditStage),
        (false, Staged, MoveStage),
        (false, Synced, ReplaceTarget),
        (true, Synced, ReplaceTarget),
        (true, Synced, ReplaceStage),
        (true, Renamed, Fail),
        (false, Renamed, Fail),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let dir = File::open(home).unwrap();
        let target = home.join(".zprofile");
        let before = existing.then(|| {
            fs::write(&target, b"old").unwrap();
            let file = File::open(&target).unwrap();
            ProfileFile {
                metadata: file.metadata().unwrap(),
                file,
                bytes: b"old".to_vec(),
            }
        });
        RACE.set(Some((home.into(), point, change)));
        let err = publish_profile(&dir, ".zprofile", before.as_ref()).unwrap_err();
        let stages = fs::read_dir(home)
            .unwrap()
            .map(Result::unwrap)
            .filter(|e| e.file_name().as_encoded_bytes().starts_with(b".oah-path-"))
            .map(|e| fs::read(e.path()).unwrap())
            .collect::<Vec<_>>();
        assert!(RACE.take().is_none());
        assert_ne!(err.kind(), io::ErrorKind::NotFound, "{point:?} {change:?}");
        match change {
            ReplaceTarget => {
                assert_eq!(fs::read(&target).unwrap(), b"newer", "{point:?}");
                if existing && point != Staged {
                    assert_eq!(stages, [b"old"]);
                } else {
                    assert!(stages.is_empty());
                }
            }
            ReplaceStage | EditStage => {
                assert_eq!(stages, [b"newer"], "{point:?}");
                let actual = fs::read_to_string(&target).unwrap();
                if point == Staged {
                    assert_eq!(actual, "old");
                } else {
                    assert!(actual.starts_with("old\n# >>>"));
                }
            }
            MoveStage => {
                assert!(stages.is_empty());
                if existing {
                    assert_eq!(fs::read(home.join("saved")).unwrap(), b"old");
                } else {
                    assert!(!target.exists());
                }
            }
            Fail => {
                assert_eq!(err.kind(), io::ErrorKind::StorageFull);
                if existing {
                    assert_eq!(fs::read(&target).unwrap(), b"old");
                } else {
                    assert!(!target.exists());
                }
                assert!(stages.is_empty());
            }
        }
    }
}
