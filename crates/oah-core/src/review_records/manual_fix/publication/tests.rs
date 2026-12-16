use super::*;
use std::collections::BTreeMap;
use std::fs;
use std::process::Command;

const PREVIOUS: &[u8] = b"prior index bytes\n";
const CHILD: &str = "OAH_MANUAL_PUBLICATION_FIXTURE";

fn fixture() -> Plan {
    let entries = [
        ("A1-start.json", Kind::AttemptStart),
        ("A1-outcome.json", Kind::AttemptOutcome),
        ("A1-head.json", Kind::AttemptHead),
    ]
    .into_iter()
    .map(|(name, kind)| {
        let bytes = name.as_bytes().to_vec();
        let digest = digest(&bytes);
        let line = json!({"kind": kind, "name": name, "digest": digest});
        Prepared {
            name: name.into(),
            bytes,
            line,
            published: Published { kind, digest },
        }
    })
    .collect();
    Plan { entries }
}

fn snapshot(folder: &Path) -> BTreeMap<String, Vec<u8>> {
    fs::read_dir(folder)
        .unwrap()
        .map(|entry| {
            let file = entry.unwrap();
            (
                file.file_name().into_string().unwrap(),
                fs::read(file.path()).unwrap(),
            )
        })
        .collect()
}

fn assert_installed(folder: &Path, names: &[&str]) {
    assert_eq!(names, ["A1-start.json", "A1-outcome.json", "A1-head.json"]);
    for name in names {
        assert_eq!(fs::read(folder.join(name)).unwrap(), name.as_bytes());
    }
    assert_eq!(fs::read(folder.join(INDEX)).unwrap(), PREVIOUS);
}

#[test]
fn publication_recovery() {
    if std::env::var_os(CHILD).is_none() {
        let (_, module) = module_path!().split_once("::").unwrap();
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("{module}::publication_recovery")])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            child.status.success() && String::from_utf8_lossy(&child.stdout).contains("1 passed"),
            "{}\n{}\n{}",
            child.status,
            String::from_utf8_lossy(&child.stdout),
            String::from_utf8_lossy(&child.stderr)
        );
        return;
    }

    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path();
    let index = folder.join(INDEX);
    fs::write(&index, PREVIOUS).unwrap();
    fs::write(folder.join("existing"), b"existing data").unwrap();
    let before = snapshot(folder);

    let failure = publish(folder, fixture(), PREVIOUS, |names| {
        assert_installed(folder, names);
        interruption::deliver_cancellation();
        Err(Error("OAH_LEASE_CHANGED"))
    });
    assert_eq!(failure.err().unwrap().code(), "OAH_LEASE_CHANGED");
    assert_eq!(snapshot(folder), before);

    let expected = fixture()
        .entries
        .into_iter()
        .fold(PREVIOUS.to_vec(), |mut index, item| {
            index.extend_from_slice(spaced(&item.line).as_bytes());
            index.push(b'\n');
            index
        });
    let records = publish(folder, fixture(), PREVIOUS, |names| {
        assert_installed(folder, names);
        interruption::deliver_cancellation();
        Ok(())
    })
    .unwrap();
    assert_eq!(records.len(), 3);
    assert_eq!(fs::read(&index).unwrap(), expected);
    for (item, record) in fixture().entries.into_iter().zip(records) {
        assert_eq!(
            record.digest,
            digest(&fs::read(folder.join(&item.name)).unwrap())
        );
    }
    assert_eq!(snapshot(folder).len(), before.len() + 3);

    let ambiguous_record = tempfile::tempdir().unwrap();
    let folder = ambiguous_record.path();
    fs::write(folder.join(INDEX), PREVIOUS).unwrap();
    let failure = publish(folder, fixture(), PREVIOUS, |names| {
        assert_installed(folder, names);
        crate::fsx::write_atomic(&folder.join(names[1]), names[1].as_bytes()).unwrap();
        Ok(())
    });
    assert_eq!(failure.err().unwrap().code(), "OAH_STATE_IO");
    assert_eq!(
        snapshot(folder),
        BTreeMap::from([
            (INDEX.into(), PREVIOUS.to_vec()),
            ("A1-outcome.json".into(), b"A1-outcome.json".to_vec()),
        ])
    );

    let ambiguous_index = tempfile::tempdir().unwrap();
    let folder = ambiguous_index.path();
    let index = folder.join(INDEX);
    fs::write(&index, PREVIOUS).unwrap();
    let failure = publish(folder, fixture(), PREVIOUS, |names| {
        assert_installed(folder, names);
        crate::fsx::write_atomic(&index, PREVIOUS).unwrap();
        Ok(())
    });
    assert_eq!(failure.err().unwrap().code(), "OAH_STATE_IO");
    assert_eq!(fs::read(&index).unwrap(), PREVIOUS);
    assert_eq!(snapshot(folder).len(), 4);
}
