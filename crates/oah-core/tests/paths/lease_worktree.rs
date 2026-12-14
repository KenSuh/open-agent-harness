use super::Sandbox;
use oah_core::paths::{LeaseWorktreeError, verify_lease_worktree};
use std::path::{Path, PathBuf};

fn linked_pair(sandbox: &Sandbox) -> (PathBuf, PathBuf) {
    let main = sandbox.repo("main");
    sandbox.git(&main, &["worktree", "add", "-q", "--detach", "../linked"]);
    (main, sandbox.root.join("linked"))
}

#[cfg(unix)]
fn register_linked_spelling(common: &Path, worktree: &Path) {
    use std::fs;
    use std::os::unix::ffi::OsStrExt;

    let mut registered_gitdir = worktree.join(".git").into_os_string();
    registered_gitdir.push("\n");
    fs::write(
        common.join("worktrees/linked/gitdir"),
        registered_gitdir.as_bytes(),
    )
    .unwrap();
}

#[test]
fn main_and_linked_worktrees_are_verified_read_only_with_a_shared_common_dir() {
    let sandbox = Sandbox::new();
    let (main, linked) = linked_pair(&sandbox);
    let common = main.join(".git");
    let before = sandbox.tree();

    assert_eq!(
        verify_lease_worktree(&sandbox.env(), &main, &common),
        Ok(())
    );
    assert_eq!(
        verify_lease_worktree(&sandbox.env(), &linked, &common),
        Ok(())
    );
    assert_eq!(sandbox.tree(), before);
}

#[test]
fn relative_and_dot_spellings_use_the_invocation_folder() {
    let sandbox = Sandbox::new();
    let main = sandbox.repo("main");

    assert_eq!(
        verify_lease_worktree(&sandbox.env(), Path::new("main/./"), &main.join(".git")),
        Ok(())
    );
}

#[test]
fn a_nested_git_directory_does_not_identify_the_worktree_root() {
    let sandbox = Sandbox::new();
    let main = sandbox.repo("main");
    let child = sandbox.folder("main/subdirectory");

    assert_eq!(
        verify_lease_worktree(&sandbox.env(), &child, &main.join(".git")),
        Err(LeaseWorktreeError::RootMismatch)
    );
}

#[cfg(target_os = "macos")]
#[test]
fn a_registered_lookup_alias_must_preserve_the_resolved_root_spelling() {
    use std::os::unix::fs::symlink;

    for (name, other) in [("Cased", "cased"), ("Caf\u{e9}", "Cafe\u{301}")] {
        let sandbox = Sandbox::new();
        let main = sandbox.repo("main");
        let common = main.join(".git");
        let parent = sandbox.folder(name).canonicalize().unwrap();
        let alternate = if parent.ends_with(name) { other } else { name };
        let relative = format!("../{name}/linked");
        sandbox.git(&main, &["worktree", "add", "-q", "--detach", &relative]);
        let recorded = sandbox.root.join(alternate).join("linked");
        let env = sandbox.env();
        if !recorded.is_dir() {
            assert_eq!(
                verify_lease_worktree(&env, &recorded, &common),
                Err(LeaseWorktreeError::NotDirectory),
                "lookup spelling {recorded:?} for {parent:?}",
            );
            continue;
        }

        let alias = sandbox.root.join("alias");
        symlink(Path::new(alternate).join("linked"), &alias).unwrap();
        for path in [&recorded, &alias] {
            register_linked_spelling(&common, path);
            assert_eq!(
                verify_lease_worktree(&env, path, &common),
                Err(LeaseWorktreeError::RootMismatch),
                "registered spelling {path:?} for {parent:?}",
            );
        }
    }
}

#[test]
fn moving_a_linked_worktree_changes_its_registration() {
    let sandbox = Sandbox::new();
    let (main, linked) = linked_pair(&sandbox);
    let moved = sandbox.root.join("moved");
    sandbox.git(&main, &["worktree", "move", "../linked", "../moved"]);

    assert_eq!(
        verify_lease_worktree(&sandbox.env(), &linked, &main.join(".git")),
        Err(LeaseWorktreeError::NotDirectory)
    );
    assert_eq!(
        verify_lease_worktree(&sandbox.env(), &moved, &main.join(".git")),
        Ok(())
    );
}

#[test]
fn a_removed_worktree_is_refused() {
    let sandbox = Sandbox::new();
    let (main, linked) = linked_pair(&sandbox);
    sandbox.git(&main, &["worktree", "remove", "../linked"]);

    assert_eq!(
        verify_lease_worktree(&sandbox.env(), &linked, &main.join(".git")),
        Err(LeaseWorktreeError::NotDirectory)
    );
}

#[test]
fn another_repository_at_the_recorded_path_is_refused() {
    let sandbox = Sandbox::new();
    let (main, linked) = linked_pair(&sandbox);
    sandbox.git(&main, &["worktree", "remove", "../linked"]);
    assert_eq!(sandbox.repo("linked"), linked);

    assert_eq!(
        verify_lease_worktree(&sandbox.env(), &linked, &main.join(".git")),
        Err(LeaseWorktreeError::CommonDirMismatch)
    );
}

#[cfg(unix)]
#[test]
fn worktree_registration_uses_the_link_spelling_when_git_registers_it() {
    use std::os::unix::fs::symlink;

    let sandbox = Sandbox::new();
    let (main, linked) = linked_pair(&sandbox);
    let env = sandbox.env();
    let common = main.join(".git");
    let alias = sandbox.root.join("alias");
    symlink(&linked, &alias).unwrap();
    assert_eq!(
        verify_lease_worktree(&env, &alias, &common),
        Err(LeaseWorktreeError::NotRegistered)
    );

    register_linked_spelling(&common, &alias);

    assert_eq!(verify_lease_worktree(&env, &alias, &common), Ok(()));
    assert_eq!(
        verify_lease_worktree(&env, &linked, &common),
        Err(LeaseWorktreeError::NotRegistered)
    );
}

#[cfg(unix)]
#[test]
fn a_link_followed_by_dotdot_keeps_its_unregistered_spelling() {
    use std::os::unix::fs::symlink;

    let sandbox = Sandbox::new();
    let (main, _) = linked_pair(&sandbox);
    let alias = sandbox.root.join("alias");
    symlink(sandbox.folder("linked/child"), &alias).unwrap();

    assert_eq!(
        verify_lease_worktree(&sandbox.env(), &alias.join(".."), &main.join(".git")),
        Err(LeaseWorktreeError::NotRegistered)
    );
}

#[cfg(unix)]
#[test]
fn resolved_worktree_paths_preserve_spelling_and_follow_real_links() {
    use LeaseWorktreeError::{
        CommonDirMismatch, NotDirectory, NotRegistered, RootMismatch, UnresolvedPath,
    };
    use std::os::unix::fs::symlink;

    for (name, other) in [("Cased", "cased"), ("Caf\u{e9}", "Cafe\u{301}")] {
        let sandbox = Sandbox::new();
        let main = sandbox.repo(name).canonicalize().unwrap();
        let common = main.join(".git");
        sandbox.git(&main, &["worktree", "add", "-q", "--detach", "../linked"]);
        let linked = sandbox.root.join("linked");
        let alias = sandbox.root.join("real-link");
        symlink(&main, &alias).unwrap();
        let common_alias = sandbox.root.join("common-link");
        symlink(&common, &common_alias).unwrap();
        let alternate = sandbox
            .root
            .join(if main.ends_with(name) { other } else { name });
        let alternate_link = sandbox.root.join("spelling-link");
        symlink(&alternate, &alternate_link).unwrap();
        let alternate_common = alternate.join(".git");
        let alternate_exists = alternate.is_dir();
        let (root_error, common_error) = if alternate_exists {
            (RootMismatch, CommonDirMismatch)
        } else {
            (NotDirectory, UnresolvedPath)
        };
        let env = sandbox.env();

        for (recorded, expected_common, expected) in [
            (&main, common.clone(), Ok(())),
            (&alias, common.clone(), Err(NotRegistered)),
            (&linked, common_alias, Ok(())),
            (&alternate, common.clone(), Err(root_error)),
            (&linked, alternate_common.clone(), Err(common_error)),
            (&alternate_link, common.clone(), Err(root_error)),
            (&linked, alternate_link.join(".git"), Err(common_error)),
        ] {
            assert_eq!(
                verify_lease_worktree(&env, recorded, &expected_common),
                expected,
                "recorded {recorded:?}, expected common {expected_common:?}"
            );
        }

        if alternate_exists {
            let git_dir = format!("--git-dir={}", alternate_common.to_str().unwrap());
            sandbox.git(
                &sandbox.root,
                &[&git_dir, "worktree", "add", "-q", "--detach", "alternate"],
            );
            assert_eq!(
                verify_lease_worktree(&env, &sandbox.root.join("alternate"), &common),
                Err(CommonDirMismatch),
                "Git reported the alternate spelling {alternate_common:?}"
            );
        }
    }
}

#[cfg(unix)]
#[test]
fn a_registered_path_containing_a_newline_is_preserved() {
    let sandbox = Sandbox::new();
    let main = sandbox.repo("main");
    let name = "linked\nworktree text";
    sandbox.git(
        &main,
        &["worktree", "add", "-q", "--detach", &format!("../{name}")],
    );

    assert_eq!(
        verify_lease_worktree(&sandbox.env(), &sandbox.root.join(name), &main.join(".git")),
        Ok(())
    );
}

#[cfg(unix)]
#[test]
fn a_trailing_space_in_the_discovered_root_is_an_inconclusive_probe() {
    let sandbox = Sandbox::new();
    let main = sandbox.repo("main");
    sandbox.git(
        &main,
        &["worktree", "add", "-q", "--detach", "../trailing "],
    );

    assert_eq!(
        verify_lease_worktree(
            &sandbox.env(),
            &sandbox.root.join("trailing "),
            &main.join(".git")
        ),
        Err(LeaseWorktreeError::GitProbe)
    );
    assert_eq!(
        verify_lease_worktree(&sandbox.env(), &main, &main.join(".git")),
        Ok(())
    );
}

#[cfg(unix)]
#[test]
fn two_leading_slashes_do_not_match_a_single_slash_registration() {
    use std::ffi::OsString;

    let sandbox = Sandbox::new();
    let (main, linked) = linked_pair(&sandbox);
    let mut spelling = OsString::from("/");
    spelling.push(linked.as_os_str());

    assert_eq!(
        verify_lease_worktree(&sandbox.env(), Path::new(&spelling), &main.join(".git")),
        Err(LeaseWorktreeError::NotRegistered)
    );
}
