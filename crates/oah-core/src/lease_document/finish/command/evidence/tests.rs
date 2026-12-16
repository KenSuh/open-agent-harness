use super::{
    BTreeSet, Env, Git, Path, Paths, UNTRACKED, find_git, git_directories, relative_git_path,
    wiki::WikiEvidence,
};
use std::fs;

fn fixture_env(root: &Path) -> Env {
    let mut env = Env::new(root).unwrap();
    for key in ["PATH", "SYSTEMROOT", "WINDIR", "PATHEXT"] {
        if let Some(value) = std::env::var_os(key) {
            env.set(key, value);
        }
    }
    env.set("HOME", root.as_os_str());
    env.set("USERPROFILE", root.as_os_str());
    env.set("GIT_CONFIG_NOSYSTEM", "1");
    env.set(
        "GIT_CONFIG_GLOBAL",
        if cfg!(windows) { "NUL" } else { "/dev/null" },
    );
    env
}

fn write(root: &Path, name: &str, body: &str) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

#[test]
fn git_directory_witness_matches_negations_and_directory_only_ignores() {
    for (rules, files, directories, untracked) in [
        (
            "keep/*\n!keep/sub/\nonly-dir/\n",
            &[
                "keep/sub/deep/example.txt",
                "keep/blocked/example.txt",
                "only-dir/example.txt",
                "docs/only-dir",
            ][..],
            &["", "docs", "keep", "keep/sub", "keep/sub/deep"][..],
            &[".gitignore", "docs/only-dir", "keep/sub/deep/example.txt"][..],
        ),
        (
            "/*\n!/foo\n/foo/*\n!/foo/bar\n",
            &[
                "foo/bar/deep/example.txt",
                "foo/other/example.txt",
                "src/example.txt",
            ][..],
            &["", "foo", "foo/bar", "foo/bar/deep"][..],
            &["foo/bar/deep/example.txt"][..],
        ),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = crate::paths::canonical_folder(temp.path()).unwrap();
        let env = fixture_env(&root);
        let git = Git::new(&env).unwrap();
        git.inventory(&root, &["init", "-q"]).unwrap();
        write(&root, ".gitignore", rules);
        for file in files {
            write(&root, file, "fixture\n");
        }

        let actual = git.inventory(&root, UNTRACKED).unwrap();
        let actual: BTreeSet<_> = super::nul_paths(&actual)
            .map(|entry| relative_git_path(entry).unwrap())
            .collect();
        assert_eq!(
            actual,
            untracked.iter().map(std::path::PathBuf::from).collect()
        );

        let mut witnessed = BTreeSet::new();
        git_directories(&env, &find_git(&env).unwrap(), &root, |directory, _| {
            witnessed.insert(directory.strip_prefix(&root).unwrap().to_owned());
            Ok(())
        })
        .unwrap();
        assert_eq!(
            witnessed,
            directories.iter().map(std::path::PathBuf::from).collect()
        );
    }
}

#[test]
fn wiki_evidence_distinguishes_content_from_visible_names_and_dot_entries() {
    let temp = tempfile::tempdir().unwrap();
    let sandbox = crate::paths::canonical_folder(temp.path()).unwrap();
    let repo = sandbox.join("repo");
    write(
        &repo,
        ".oah/config.toml",
        "[wiki]\nlink_roots = [\"docs/links\", \"../external\"]\n",
    );
    write(&repo, ".gitignore", "private.md\n");
    let visible = [
        "index.md",
        "log.md",
        "private.md",
        "log_archive_01.md",
        "raw/source.md",
        "asset.png",
    ];
    let skipped = [".obsidian/workspace.json", ".DS_Store"];
    let wiki = repo.join("docs/wiki");
    for name in visible.into_iter().chain(skipped) {
        write(&wiki, name, "fixture\n");
    }
    write(&repo, "docs/links/local.md", "listed, not opened\n");
    write(&sandbox, "external/remote.md", "listed, not opened\n");

    let mut paths = Paths::default();
    let env = fixture_env(&repo);
    let roots = crate::wiki::finish_evidence_roots(&env, &repo).unwrap();
    let mut evidence =
        WikiEvidence::collect(roots, sandbox.join("state/wiki"), &mut paths).unwrap();
    assert_eq!(
        evidence
            .inventory
            .files
            .iter()
            .cloned()
            .collect::<BTreeSet<_>>(),
        visible.into_iter().map(|name| wiki.join(name)).collect()
    );
    assert_eq!(
        evidence.inventory.archives,
        [wiki.join("log_archive_01.md")]
    );
    assert_eq!(evidence.inventory.links.len(), 2);
    assert_eq!(
        evidence.inventory.links[0].1,
        [repo.join("docs/links/local.md")]
    );
    assert_eq!(
        evidence.inventory.links[1].1,
        [repo.join("../external/remote.md")]
    );
    assert_eq!(
        paths.0.keys().cloned().collect::<BTreeSet<_>>(),
        ["index.md", "log.md", "private.md", "log_archive_01.md"]
            .map(|name| wiki.join(name))
            .into_iter()
            .collect()
    );
    evidence.ready("fixture").unwrap();
    evidence.check("fixture", None).unwrap();
}
