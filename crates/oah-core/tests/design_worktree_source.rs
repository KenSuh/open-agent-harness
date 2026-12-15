use oah_core::Coded;
use oah_core::design_records::{
    RecordSource, WorktreeError, WorktreeReader, load_design, load_project,
};
use oah_core::fsx::Fingerprint;
use oah_core::fsx::links::{NativeLinker, SystemLinker};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::{self, File, Metadata};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

const WIKI: &str = "notes/handbook";
const PAGES: &str = "notes/handbook/designs";
const PAGE: &str = "notes/handbook/designs/acme/acme--booking.md";
const REGISTRY: &str = ".oah/designs";
const PROJECT: &str = ".oah/designs/acme/project.json";
const POINTER: &str = ".oah/designs/acme/booking/design.json";
const REVISION: &str = ".oah/designs/acme/booking/revisions/r3/revision.json";
const ACCEPTANCE: &str = ".oah/designs/acme/booking/acceptances/a7.json";
const REVISIONS: &str = ".oah/designs/acme/booking/revisions";
const ACCEPTANCES: &str = ".oah/designs/acme/booking/acceptances";
const RECORD_AT_LIMIT: &str = ".oah/designs/record-at-limit";
const RECORD_OVERSIZE: &str = ".oah/designs/record-oversize";
const PAGE_AT_LIMIT: &str = "notes/handbook/designs/page-at-limit.md";
const PAGE_OVERSIZE: &str = "notes/handbook/designs/page-oversize.md";

fn write(root: &Path, rel: &str, bytes: &[u8]) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn write_json(root: &Path, rel: &str, object: &Value) {
    let mut bytes = serde_json::to_vec_pretty(object).unwrap();
    bytes.push(b'\n');
    write(root, rel, &bytes);
}

fn directory_alias(target: &Path, name: &Path) {
    SystemLinker.link(target, name, target).unwrap();
}

fn populate(root: &Path) {
    let records: BTreeMap<String, Value> =
        serde_json::from_str(include_str!("design_records_replay/booking.json")).unwrap();
    for (rel, object) in &records {
        write_json(root, rel, object);
    }
    let mut incomplete = records[POINTER].clone();
    incomplete["design"] = json!("incomplete");
    write_json(
        root,
        ".oah/designs/acme/incomplete/design.json",
        &incomplete,
    );
    fs::create_dir_all(root.join(".oah/designs/acme/incomplete/revisions/r10")).unwrap();
    fs::create_dir_all(root.join(format!("{REVISIONS}/r21"))).unwrap();
    fs::create_dir_all(root.join(".oah/designs/empty")).unwrap();
    fs::hard_link(
        root.join(PROJECT),
        root.join(".oah/designs/project-copy.json"),
    )
    .unwrap();
    write(
        root,
        ".oah/config.toml",
        b"[wiki]\ndir = 'notes/handbook'\n",
    );
    write(root, ".oah/designs/README.md", b"Registry\n");
    write(root, PAGE, "# Booking\r\n예약\r\n".as_bytes());
    let inside = root.join(".oah/designs/acme");
    directory_alias(&inside, &root.join(".oah/designs/internal-link"));
    let outside = root.with_file_name("other-worktree");
    write(&outside, "outside.md", b"another worktree\n");
    directory_alias(&outside, &root.join(PAGES).join("external-link"));
}

fn write_limits(root: &Path) {
    for (rel, size) in [
        (RECORD_AT_LIMIT, 4 * 1024 * 1024),
        (RECORD_OVERSIZE, 4 * 1024 * 1024 + 1),
        (PAGE_AT_LIMIT, 32 * 1024 * 1024),
        (PAGE_OVERSIZE, 32 * 1024 * 1024 + 1),
    ] {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        File::create(path).unwrap().set_len(size).unwrap();
    }
}

fn path_error(error: WorktreeError, message: &str) {
    assert_eq!(
        (error.code(), error.exit_code()),
        ("OAH_DESIGN_PATH_INVALID", 69)
    );
    assert!(error.message().contains(message), "{error}");
}

#[derive(Debug, PartialEq, Eq)]
enum Entry {
    File(u64, SystemTime, Fingerprint),
    Directory,
    Link(PathBuf),
}

fn linked(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    metadata.is_symlink()
}

fn inventory(root: &Path) -> BTreeMap<PathBuf, Entry> {
    let mut found = BTreeMap::new();
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let metadata = path.symlink_metadata().unwrap();
            let entry = if linked(&metadata) {
                Entry::Link(path.read_link().unwrap())
            } else if metadata.is_dir() {
                folders.push(path.clone());
                Entry::Directory
            } else {
                assert!(metadata.is_file());
                Entry::File(
                    metadata.len(),
                    metadata.modified().unwrap(),
                    Fingerprint::of(&fs::read(&path).unwrap()),
                )
            };
            found.insert(path.strip_prefix(root).unwrap().to_owned(), entry);
        }
    }
    found
}

#[test]
fn regular_records_and_sorted_names_feed_the_verified_store() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("worktree");
    populate(&root);
    let before = inventory(dir.path());
    let reader = WorktreeReader::new(&root, Some(WIKI)).unwrap();
    let project = load_project(&reader, "acme").unwrap();
    let design = load_design(&reader, &project, "booking").unwrap();
    assert_eq!(project.record_bytes, fs::read(root.join(PROJECT)).unwrap());
    assert_eq!(design.pointer_bytes, fs::read(root.join(POINTER)).unwrap());
    assert_eq!(design.current().revision.to_string(), "10");
    assert_eq!(design.accepted().unwrap().revision.to_string(), "3");
    assert_eq!(
        reader.list_dir(REVISIONS).unwrap(),
        ["r1", "r10", "r21", "r3"]
    );
    assert_eq!(
        reader.list_dir(ACCEPTANCES).unwrap(),
        ["a2.json", "a7.json"]
    );
    assert_eq!(
        reader.read_page(PAGE).unwrap().unwrap(),
        "# Booking\r\n예약\r\n".as_bytes()
    );
    assert_eq!(inventory(dir.path()), before);
}

#[test]
fn missing_empty_and_non_directory_entries_keep_their_distinctions() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("worktree");
    let reader = WorktreeReader::new(&root, Some(WIKI)).unwrap();
    assert_eq!(reader.read(PROJECT).unwrap(), None);
    assert_eq!(reader.list_names(REGISTRY).unwrap(), None);
    populate(&root);
    for name in [
        ".oah/designs/absent",
        PROJECT,
        ".oah/designs/README.md/child",
    ] {
        assert_eq!(reader.list_names(name).unwrap(), None);
        assert!(reader.list_dir(name).unwrap().is_empty());
    }
    assert_eq!(
        reader.list_names(".oah/designs/empty").unwrap(),
        Some(vec![])
    );
    assert_eq!(reader.read(".oah/designs/README.md/child").unwrap(), None);
    assert_eq!(
        reader
            .read_page("notes/handbook/designs/absent.md")
            .unwrap(),
        None
    );
    let project = load_project(&reader, "acme").unwrap();
    assert_eq!(
        load_project(&reader, "missing").unwrap_err().code(),
        "OAH_DESIGN_NOT_FOUND"
    );
    assert_eq!(
        load_design(&reader, &project, "missing")
            .unwrap_err()
            .code(),
        "OAH_DESIGN_NOT_FOUND"
    );
    assert_eq!(
        load_design(&reader, &project, "incomplete")
            .unwrap_err()
            .code(),
        "OAH_DESIGN_CORRUPT"
    );
}

#[test]
fn the_record_limit_does_not_replace_the_page_limit() {
    let dir = tempfile::tempdir().unwrap();
    write_limits(dir.path());
    let reader = WorktreeReader::new(dir.path(), Some(WIKI)).unwrap();
    assert_eq!(
        reader.read(RECORD_AT_LIMIT).unwrap().unwrap().len(),
        4 * 1024 * 1024
    );
    path_error(
        reader.read(RECORD_OVERSIZE).unwrap_err(),
        "over the 4194304-byte limit",
    );
    path_error(
        reader.read(PAGE_AT_LIMIT).unwrap_err(),
        "over the 4194304-byte limit",
    );
    assert_eq!(
        reader.read_page(PAGE_AT_LIMIT).unwrap().unwrap().len(),
        32 * 1024 * 1024
    );
    path_error(
        reader.read_page(PAGE_OVERSIZE).unwrap_err(),
        "over the 33554432-byte limit",
    );
    path_error(
        reader.read_page(RECORD_AT_LIMIT).unwrap_err(),
        &format!("{RECORD_AT_LIMIT} is not below {PAGES}"),
    );
}

#[test]
fn path_guards_refuse_links_and_allow_internal_aliases_above_the_guard() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("worktree");
    populate(&root);
    directory_alias(&root.join("notes/handbook"), &root.join("wiki-alias"));
    let reader = WorktreeReader::new(&root, Some(WIKI)).unwrap();
    let aliased = WorktreeReader::new(&root, Some("wiki-alias")).unwrap();
    let unconfigured = WorktreeReader::new(&root, None).unwrap();
    assert_eq!(
        aliased
            .read_page("wiki-alias/designs/acme/acme--booking.md")
            .unwrap(),
        reader.read_page(PAGE).unwrap()
    );
    assert_eq!(
        reader.read(".oah//designs/./acme/project.json").unwrap(),
        reader.read(PROJECT).unwrap()
    );
    path_error(
        reader.read(".oah/designs/../config.toml").unwrap_err(),
        "is not below .oah/designs",
    );
    path_error(
        reader.read(".oah/designs-other/project.json").unwrap_err(),
        "is not a design path",
    );
    path_error(
        reader.list_names("/.oah/designs").unwrap_err(),
        "is not a design path",
    );
    path_error(unconfigured.read(PAGE).unwrap_err(), "is not a design path");
    path_error(
        unconfigured.read_page(PAGE).unwrap_err(),
        "is not a design path",
    );
    path_error(reader.read(REGISTRY).unwrap_err(), "is not a regular file");
    path_error(
        reader.list_names(".oah/designs/internal-link").unwrap_err(),
        "is a link or junction",
    );
    path_error(
        reader
            .read_page("notes/handbook/designs/external-link/outside.md")
            .unwrap_err(),
        "resolves outside the repository",
    );
}

#[cfg(unix)]
#[test]
fn dangling_links_and_special_files_are_refused_without_opening_them() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("worktree");
    fs::create_dir_all(root.join(REGISTRY)).unwrap();
    let reader = WorktreeReader::new(&root, None).unwrap();
    symlink("missing", root.join(".oah/designs/dangling")).unwrap();
    symlink(dir.path().join("missing"), root.join(".oah/designs/escape")).unwrap();
    let status = Command::new("mkfifo")
        .arg(root.join(".oah/designs/fifo"))
        .status()
        .unwrap();
    assert!(status.success());
    path_error(
        reader.read(".oah/designs/dangling").unwrap_err(),
        "is a link or junction",
    );
    path_error(
        reader.read(".oah/designs/escape").unwrap_err(),
        "resolves outside the repository",
    );
    path_error(
        reader.read(".oah/designs/fifo").unwrap_err(),
        "is not a regular file",
    );
    assert_eq!(reader.list_names(".oah/designs/fifo").unwrap(), None);

    let other = dir.path().join("another-worktree");
    fs::create_dir(&other).unwrap();
    symlink(dir.path().join("missing"), other.join(".oah")).unwrap();
    let reader = WorktreeReader::new(other, None).unwrap();
    path_error(
        reader.read(PROJECT).unwrap_err(),
        "resolves outside the repository",
    );
}

#[cfg(windows)]
#[test]
fn windows_path_syntax_and_sharing_refusals() {
    use std::os::windows::fs::OpenOptionsExt;

    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), PROJECT, b"held by another handle");
    let reader = WorktreeReader::new(dir.path(), Some(WIKI)).unwrap();
    path_error(
        reader
            .read(".oah/designs/acme/project.json:stream")
            .unwrap_err(),
        "is not below",
    );
    path_error(
        reader.read(".oah/designs/acme\\project.json").unwrap_err(),
        "is not below",
    );

    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(dir.path().join(PROJECT))
        .unwrap();
    path_error(reader.read(PROJECT).unwrap_err(), "cannot read");
    drop(held);
    assert!(reader.read(PROJECT).unwrap().is_some());
}

fn bytes(data: Option<Vec<u8>>) -> Value {
    json!(data.map(|data| (data.len(), Fingerprint::of(&data).to_hex())))
}

fn observe(reader: &WorktreeReader, operation: &str, arg: &str) -> Result<Value, WorktreeError> {
    Ok(match operation {
        "read" => bytes(reader.read(arg)?),
        "page" => bytes(reader.read_page(arg)?),
        "list" => json!(reader.list_names(arg)?),
        "project" => {
            let project = load_project(reader, arg)?;
            json!([project.id, bytes(Some(project.record_bytes))])
        }
        "design" => {
            let project = load_project(reader, "acme")?;
            let design = load_design(reader, &project, arg)?;
            json!([
                design.status(),
                design
                    .chain()
                    .iter()
                    .map(|item| item.revision.to_string())
                    .collect::<Vec<_>>(),
                design
                    .acceptances()
                    .iter()
                    .map(|item| item.sequence.to_string())
                    .collect::<Vec<_>>(),
                design.orphans,
                bytes(Some(design.pointer_bytes)),
            ])
        }
        _ => panic!("unknown operation {operation}"),
    })
}

#[test]
#[ignore = "requires CPython 3.14 and OAH_DESIGN_REFERENCE pointing at public 1.7.14"]
fn replay_against_release() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("worktree");
    populate(&root);
    write_limits(&root);
    let long_dir = format!("{PAGES}/{}/{}", "x".repeat(150), "y".repeat(150));
    let long_page = format!("{long_dir}/page.md");
    let long_missing = format!("{long_dir}/missing.md");
    #[cfg(windows)]
    assert!(root.is_absolute() && !root.as_os_str().as_encoded_bytes().starts_with(br"\\?\"));
    write(&root, &long_page, b"long path\r\n");
    let queries = [
        ("read", PROJECT),
        ("read", POINTER),
        ("read", REVISION),
        ("read", ACCEPTANCE),
        ("read", ".oah/designs/project-copy.json"),
        ("read", ".oah/designs/absent/project.json"),
        ("read", ".oah/designs/README.md/child"),
        ("read", ".oah//designs/./acme/project.json"),
        ("read", ".oah/designs/../config.toml"),
        ("read", REGISTRY),
        ("read", RECORD_AT_LIMIT),
        ("read", RECORD_OVERSIZE),
        ("read", PAGE_AT_LIMIT),
        ("list", REGISTRY),
        ("list", REVISIONS),
        ("list", ACCEPTANCES),
        ("list", PAGES),
        ("list", ".oah/designs/empty"),
        ("list", ".oah/designs/absent"),
        ("list", PROJECT),
        ("list", ".oah/designs/internal-link"),
        ("list", "notes/handbook/designs/external-link"),
        ("list", &long_dir),
        ("list", &long_missing),
        ("page", PAGE),
        ("page", PROJECT),
        ("page", "/notes/handbook/designs/acme/acme--booking.md"),
        ("page", &long_page),
        ("page", &long_missing),
        ("read", &long_page),
        ("page", PAGE_AT_LIMIT),
        ("page", PAGE_OVERSIZE),
        ("page", "notes/handbook/designs/absent.md"),
        ("project", "acme"),
        ("project", "missing"),
        ("design", "booking"),
        ("design", "missing"),
        ("design", "incomplete"),
    ];
    assert_release_replay(&root, dir.path(), &queries);
}

#[test]
#[ignore = "requires CPython 3.14 and OAH_DESIGN_REFERENCE pointing at public 1.7.14"]
fn replay_listing_boundary_against_release() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    #[cfg(windows)]
    assert!(root.is_absolute() && !root.as_os_str().as_encoded_bytes().starts_with(br"\\?\"));

    let mut files = vec![(format!("{REGISTRY}/short"), format!("{REGISTRY}/file"))];
    for length in [255usize, 256, 259, 260] {
        let at_length = |name| {
            let prefix = format!("{REGISTRY}/{name}-𐐀'");
            let units = root.join(&prefix).to_str().unwrap().encode_utf16().count();
            let padding = length.checked_sub(units).expect("use a short TEMP path");
            format!("{prefix}{}", "x".repeat(padding))
        };
        files.push((at_length("dir"), at_length("file")));
    }

    let mut queries = Vec::new();
    for (folder, file) in &files {
        write(root, &format!("{folder}/f"), b"entry");
        write(root, file, b"file contents");
        queries.extend([
            ("list", folder.as_str()),
            ("list", file.as_str()),
            ("read", file.as_str()),
        ]);
    }
    assert_release_replay(root, root, &queries);
}

fn assert_release_replay(root: &Path, fixture: &Path, queries: &[(&str, &str)]) {
    let before = inventory(fixture);
    let reader = WorktreeReader::new(root, Some(WIKI)).unwrap();
    let native: Vec<_> = queries
        .iter()
        .map(|&(op, arg)| {
            observe(&reader, op, arg)
                .unwrap_or_else(|e| json!({"error": [e.code(), e.exit_code(), e.message()]}))
        })
        .collect();
    assert_eq!(
        inventory(fixture),
        before,
        "native reader modified the fixture"
    );

    let oracle = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/design_worktree_replay.py");
    let python = std::env::var_os("OAH_DESIGN_PYTHON").unwrap_or_else(|| "python3.14".into());
    let output = Command::new(python)
        .args(["-I", "-S", "-B"])
        .arg(oracle)
        .arg(std::env::var_os("OAH_DESIGN_REFERENCE").expect("pinned 1.7.14 checkout"))
        .arg(root)
        .arg(WIKI)
        .arg(serde_json::to_string(queries).unwrap())
        .output()
        .expect("run the published WorktreeReader oracle");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let release: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(release.len(), queries.len());
    for ((query, actual), expected) in queries.iter().zip(native).zip(release) {
        assert_eq!(actual, expected, "{query:?}");
    }
    assert_eq!(
        inventory(fixture),
        before,
        "published reader modified the fixture"
    );
    println!(
        "design worktree replay matched {} cases with identical inventory",
        queries.len()
    );
}
