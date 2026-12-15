#[path = "../src/project_tools/wiki_state_acquisition.rs"]
mod wiki_state_acquisition;

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
#[test]
fn unverified_platform_is_unavailable() {
    let file = tempfile::tempfile().unwrap();
    assert_eq!(
        wiki_state_acquisition::acquire(&file, "0123456789abcdef"),
        Err(std::io::ErrorKind::Unsupported)
    );
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
use oah_core::paths;
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[path = "../src/project_tools/wiki_active_generation.rs"]
mod wiki_active_generation;
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[path = "../src/project_tools/wiki_state_decode.rs"]
mod wiki_state_decode;

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod tests {
    use std::fs::{self, File, Permissions};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::os::unix::net::UnixListener;
    use std::path::{Path, PathBuf};

    use sha2::{Digest, Sha256};
    use tempfile::{TempDir, tempdir};

    use super::wiki_active_generation::select_records;
    use super::wiki_state_acquisition::{Error, MANIFEST_LIMIT, RECORD_LIMIT, State, acquire};
    use super::wiki_state_decode::decode_state_record;

    const CURRENT: &[u8] = br#"{"schema":1,"generation":"g-A_1","model":{},"manifest_digest":"d"}"#;
    const PENDING: &[u8] = br#"{"schema":1,"generation":"g-B","fingerprint":"f"}"#;
    const GENERATION: &str = "generations/g-A_1";
    const MANIFEST: &str = "generations/g-A_1/manifest.json";

    fn private(path: &Path) {
        fs::create_dir(path).unwrap();
        fs::set_permissions(path, Permissions::from_mode(0o700)).unwrap();
    }

    fn write(path: &Path, bytes: &[u8]) {
        fs::write(path, bytes).unwrap();
        fs::set_permissions(path, Permissions::from_mode(0o644)).unwrap();
    }

    struct Fixture {
        dir: TempDir,
        state: PathBuf,
        root: File,
        index_id: String,
        index: PathBuf,
    }

    impl Fixture {
        fn empty() -> Self {
            let dir = tempdir().unwrap();
            let state = dir.path().join("state");
            private(&state);
            let root = File::open(&state).unwrap();
            #[cfg(target_os = "linux")]
            let worktree = dir.path().join(std::ffi::OsStr::from_bytes(b"tree-\xff"));
            #[cfg(target_os = "macos")]
            let worktree = dir.path().join("tree-프로젝트");
            private(&worktree);
            let canonical = worktree.canonicalize().unwrap();
            let index_id = super::paths::folder_id(&canonical);
            let digest = Sha256::digest(canonical.as_os_str().as_bytes());
            let id = u64::from_be_bytes(digest[..8].try_into().unwrap());
            let index = state.join("wiki-index").join(format!("{id:016x}"));
            Self {
                dir,
                state,
                root,
                index_id,
                index,
            }
        }

        fn populated() -> Self {
            let fixture = Self::empty();
            let index = &fixture.index;
            private(index.parent().unwrap());
            private(index);
            private(&index.join("generations"));
            private(&index.join(GENERATION));
            write(&index.join("current.json"), CURRENT);
            write(&index.join("pending.json"), PENDING);
            write(&index.join(MANIFEST), b"manifest bytes");
            fixture
        }

        fn inspect(&self) -> Result<State, Error> {
            acquire(&self.root, &self.index_id)?.handoff()
        }

        fn paths(&self) -> Vec<PathBuf> {
            let mut paths = vec![
                self.state.clone(),
                self.state.join("wiki-index"),
                self.index.clone(),
            ];
            paths.extend(
                [
                    "generations",
                    GENERATION,
                    "current.json",
                    "pending.json",
                    MANIFEST,
                ]
                .map(|name| self.index.join(name)),
            );
            paths
        }
    }

    fn inventory(root: &Path) -> Vec<(PathBuf, u64, u32, Vec<u8>)> {
        let mut entries = Vec::new();
        for item in fs::read_dir(root).unwrap() {
            let path = item.unwrap().path();
            let meta = path.symlink_metadata().unwrap();
            if meta.is_dir() {
                entries.extend(inventory(&path));
            }
            let bytes = if meta.is_file() {
                fs::read(&path).unwrap()
            } else {
                vec![]
            };
            entries.push((path, meta.ino(), meta.mode(), bytes));
        }
        entries.sort();
        entries
    }

    #[test]
    fn precomputed_native_ids_select_distinct_indexes_and_only_the_current_generation() {
        let f = Fixture::populated();
        let other = f.dir.path().join("other");
        private(&other);
        let other_id = super::paths::folder_id(&other.canonicalize().unwrap());
        let other_index = f.state.join("wiki-index").join(&other_id);
        private(&other_index);
        let other_pending = br#"{"schema":1,"generation":"g-Other","fingerprint":"other"}"#;
        write(&other_index.join("pending.json"), other_pending);
        symlink(&other, f.index.join("generations/g-B")).unwrap();
        let before = inventory(&f.state);
        let other_state = acquire(&f.root, &other_id).unwrap().handoff().unwrap();
        assert_eq!(
            other_state.pending.as_deref(),
            Some(other_pending.as_slice())
        );
        assert!(other_state.current.is_none() && other_state.generation.is_none());
        let state = f.inspect().unwrap();
        assert_eq!(state.current.as_deref(), Some(CURRENT));
        assert_eq!(state.pending.as_deref(), Some(PENDING));
        let active = decode_state_record(state.current.as_ref().unwrap(), RECORD_LIMIT).unwrap();
        let pending = decode_state_record(state.pending.as_ref().unwrap(), RECORD_LIMIT).unwrap();
        let records = select_records(Some(&active), Some(&pending), |name| name == "g-A_1");
        assert_eq!(records.active_view().unwrap()["manifest_digest"], "d");
        assert_eq!(records.pending_view().unwrap()["generation"], "g-B");
        let generation = state.generation.unwrap();
        assert_eq!(generation.manifest, b"manifest bytes");
        let held = generation.directory.metadata().unwrap();
        let named = fs::metadata(f.index.join(GENERATION)).unwrap();
        assert_eq!((held.dev(), held.ino()), (named.dev(), named.ino()));
        assert_eq!(inventory(&f.state), before);
    }

    #[test]
    fn malformed_index_ids_are_refused_before_index_lookup() {
        let f = Fixture::empty();
        for id in [
            "",
            "0123456789abcde",
            "0123456789abcdef0",
            "0123456789abcdeF",
            "0123456789abcdeg",
            "0123456789abcde-",
            "0123456789abcdé",
        ] {
            assert_eq!(acquire(&f.root, id).err(), Some(Error::Refused), "{id:?}");
        }
    }

    #[test]
    fn missing_tree_empty_index_and_pending_only_are_distinct_and_create_nothing() {
        let f = Fixture::empty();
        for missing in [f.state.join("wiki-index"), f.index.clone()] {
            let before = inventory(&f.state);
            assert_eq!(f.inspect().err(), Some(Error::Missing));
            assert_eq!(inventory(&f.state), before);
            private(&missing);
        }
        let before = inventory(&f.state);
        let state = f.inspect().unwrap();
        assert!(state.current.is_none() && state.pending.is_none() && state.generation.is_none());
        assert_eq!(inventory(&f.state), before);
        write(&f.index.join("pending.json"), b"");
        let state = f.inspect().unwrap();
        assert_eq!(state.pending, Some(vec![]));
        assert!(state.current.is_none() && state.generation.is_none());
        assert!(!f.index.join("generations").exists());
    }

    #[test]
    fn active_without_pending_accepts_owner_only_records_and_an_empty_manifest() {
        let f = Fixture::populated();
        fs::remove_file(f.index.join("pending.json")).unwrap();
        write(&f.index.join(MANIFEST), b"");
        for name in ["current.json", MANIFEST] {
            fs::set_permissions(f.index.join(name), Permissions::from_mode(0o600)).unwrap();
        }
        let before = inventory(&f.state);
        let state = f.inspect().unwrap();
        assert_eq!(state.current.as_deref(), Some(CURRENT));
        assert!(state.pending.is_none());
        assert!(state.generation.unwrap().manifest.is_empty());
        assert_eq!(inventory(&f.state), before);
    }

    #[test]
    fn missing_selected_components_are_never_created() {
        for name in ["generations", GENERATION, MANIFEST] {
            let f = Fixture::populated();
            fs::rename(f.index.join(name), f.dir.path().join("away")).unwrap();
            let before = inventory(&f.state);
            assert_eq!(f.inspect().err(), Some(Error::Missing));
            assert_eq!(inventory(&f.state), before);
        }
    }

    #[test]
    fn malformed_current_is_refused_before_generation_lookup() {
        let f = Fixture::populated();
        fs::rename(f.index.join("generations"), f.dir.path().join("away")).unwrap();
        let current = f.index.join("current.json");
        for bytes in [
            b"".as_slice(),
            b"\xff",
            b"{",
            b"[]",
            br#"{"schema":1,"generation":"g-A_1"}"#,
        ] {
            write(&current, bytes);
            assert_eq!(f.inspect().err(), Some(Error::Refused));
        }
        for name in [
            "g-",
            "../g-x",
            "g-/x",
            "g-x.y",
            "g-x-y",
            "g-한",
            &format!("g-{}", "x".repeat(41)),
        ] {
            let record =
                serde_json::json!({"schema":1,"generation":name,"model":{},"manifest_digest":"d"});
            write(&current, record.to_string().as_bytes());
            assert_eq!(f.inspect().err(), Some(Error::Refused), "{name}");
        }
    }

    #[test]
    fn only_current_controls_lookup_and_other_bytes_stay_opaque() {
        let f = Fixture::populated();
        let name = format!("g-{}", "Z_09".repeat(10));
        fs::rename(
            f.index.join(GENERATION),
            f.index.join("generations").join(&name),
        )
        .unwrap();
        let record =
            serde_json::json!({"schema":1,"generation":name,"model":{},"manifest_digest":"d"});
        write(&f.index.join("current.json"), record.to_string().as_bytes());
        write(&f.index.join("pending.json"), b"\xffbroken");
        write(
            &f.index.join("generations").join(name).join("manifest.json"),
            b"\xff",
        );
        let state = f.inspect().unwrap();
        assert_eq!(state.pending.unwrap(), b"\xffbroken");
        assert_eq!(state.generation.unwrap().manifest, b"\xff");
    }

    #[test]
    fn each_byte_limit_is_inclusive() {
        for (name, limit) in [
            ("current.json", RECORD_LIMIT),
            ("pending.json", RECORD_LIMIT),
            (MANIFEST, MANIFEST_LIMIT),
        ] {
            let f = Fixture::populated();
            let path = f.index.join(name);
            let mut bytes = fs::read(&path).unwrap();
            bytes.resize(limit, b' ');
            write(&path, &bytes);
            let state = f.inspect().unwrap();
            let received = match name {
                "current.json" => state.current.unwrap(),
                "pending.json" => state.pending.unwrap(),
                _ => state.generation.unwrap().manifest,
            };
            assert_eq!(received.len(), limit);
            File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_len(limit as u64 + 1)
                .unwrap();
            assert_eq!(f.inspect().err(), Some(Error::TooLarge), "{name}");
        }
    }

    #[test]
    fn rejects_incompatible_permissions_down_the_entire_chain_without_repair() {
        let f = Fixture::populated();
        for path in f.paths() {
            let original = fs::metadata(&path).unwrap().permissions();
            let mode = if path.is_dir() { 0o750 } else { 0o664 };
            fs::set_permissions(&path, Permissions::from_mode(mode)).unwrap();
            assert_eq!(f.inspect().err(), Some(Error::Refused), "{path:?}");
            assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, mode);
            fs::set_permissions(path, original).unwrap();
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn refuses_a_directory_with_a_default_acl_and_private_mode() {
        use rustix::fs::{XattrFlags, fsetxattr};

        let f = Fixture::populated();
        assert!(f.inspect().is_ok());
        let directory = File::open(&f.index).unwrap();
        // Linux POSIX ACL xattr v2 with owner rwx, group none and other none.
        let acl = [
            2, 0, 0, 0, // version
            1, 0, 7, 0, 255, 255, 255, 255, // ACL_USER_OBJ
            4, 0, 0, 0, 255, 255, 255, 255, // ACL_GROUP_OBJ
            32, 0, 0, 0, 255, 255, 255, 255, // ACL_OTHER
        ];
        fsetxattr(
            &directory,
            "system.posix_acl_default",
            &acl,
            XattrFlags::CREATE,
        )
        .unwrap();
        assert_eq!(directory.metadata().unwrap().mode() & 0o7777, 0o700);
        assert_eq!(f.inspect().err(), Some(Error::Refused));
    }

    #[test]
    fn all_named_components_refuse_links_even_to_an_otherwise_valid_target() {
        let f = Fixture::populated();
        let moved = f.dir.path().join("moved");
        for path in f.paths().into_iter().skip(1) {
            fs::rename(&path, &moved).unwrap();
            symlink(&moved, &path).unwrap();
            assert_eq!(f.inspect().err(), Some(Error::Refused), "{path:?}");
            fs::remove_file(&path).unwrap();
            fs::rename(&moved, &path).unwrap();
        }
    }

    #[test]
    fn refuses_shared_and_non_regular_leaf_files() {
        let f = Fixture::populated();
        for name in ["current.json", "pending.json", MANIFEST] {
            let link = f.dir.path().join("hardlink");
            fs::hard_link(f.index.join(name), &link).unwrap();
            assert_eq!(f.inspect().err(), Some(Error::Refused));
            fs::remove_file(link).unwrap();
        }
        let path = f.index.join("pending.json");
        fs::remove_file(&path).unwrap();
        private(&path);
        assert_eq!(f.inspect().err(), Some(Error::Refused));
        fs::remove_dir(&path).unwrap();
        let short = tempfile::tempdir_in("/tmp").unwrap();
        symlink(&f.index, short.path().join("i")).unwrap();
        let _socket = UnixListener::bind(short.path().join("i/pending.json")).unwrap();
        assert_eq!(f.inspect().err(), Some(Error::Refused));
    }

    #[test]
    fn the_supplied_state_handle_survives_a_root_path_replacement() {
        let f = Fixture::populated();
        fs::rename(&f.state, f.dir.path().join("held")).unwrap();
        private(&f.state);
        assert_eq!(f.inspect().unwrap().current.as_deref(), Some(CURRENT));
        assert_eq!(fs::read_dir(&f.state).unwrap().count(), 0);
        assert_eq!(
            acquire(&File::open(&f.state).unwrap(), &f.index_id).err(),
            Some(Error::Missing)
        );
    }

    #[test]
    fn replacement_at_any_named_level_invalidates_handoff() {
        let f = Fixture::populated();
        let moved = f.dir.path().join("moved");
        for path in f.paths().into_iter().skip(1) {
            let held = acquire(&f.root, &f.index_id).unwrap();
            fs::rename(&path, &moved).unwrap();
            if moved.is_dir() {
                private(&path);
            } else {
                write(&path, &fs::read(&moved).unwrap());
            }
            assert_eq!(held.handoff().err(), Some(Error::Changed), "{path:?}");
            if path.is_dir() {
                fs::remove_dir(&path).unwrap();
            } else {
                fs::remove_file(&path).unwrap();
            }
            fs::rename(&moved, &path).unwrap();
        }
    }

    #[test]
    fn manifest_contents_and_directory_permissions_are_checked_at_handoff() {
        let f = Fixture::populated();
        let held = acquire(&f.root, &f.index_id).unwrap();
        write(&f.index.join(MANIFEST), b"updated manifest");
        assert_eq!(held.handoff().err(), Some(Error::Changed));
        let held = acquire(&f.root, &f.index_id).unwrap();
        fs::set_permissions(f.index.join(GENERATION), Permissions::from_mode(0o755)).unwrap();
        assert_eq!(held.handoff().err(), Some(Error::Changed));
    }

    #[test]
    fn same_inode_update_removal_and_new_record_invalidate_handoff() {
        let f = Fixture::populated();
        let current = f.index.join("current.json");
        let held = acquire(&f.root, &f.index_id).unwrap();
        write(&current, b"{}");
        assert_eq!(held.handoff().err(), Some(Error::Changed));
        write(&current, CURRENT);
        let held = acquire(&f.root, &f.index_id).unwrap();
        fs::remove_file(&current).unwrap();
        assert_eq!(held.handoff().err(), Some(Error::Changed));
        let held = acquire(&f.root, &f.index_id).unwrap();
        write(&current, CURRENT);
        assert_eq!(held.handoff().err(), Some(Error::Changed));
    }

    #[test]
    fn rejects_a_non_directory_state_handle() {
        let f = Fixture::populated();
        let invalid = File::open(f.index.join("current.json")).unwrap();
        assert_eq!(acquire(&invalid, &f.index_id).err(), Some(Error::Refused));
    }
}
