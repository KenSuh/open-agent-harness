use super::Sandbox;
use oah_core::paths::{LeaseWorktreeError, verify_lease_worktree};
use std::path::{Path, PathBuf};

fn linked_pair(sandbox: &Sandbox) -> (PathBuf, PathBuf) {
    let main = sandbox.repo("main");
    sandbox.git(&main, &["worktree", "add", "-q", "--detach", "../linked"]);
    (main, sandbox.root.join("linked"))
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
    use std::ffi::OsStr;
    use std::fs;
    use std::os::unix::{ffi::OsStrExt, fs::symlink};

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

    let mut gitfile = alias.join(".git").into_os_string();
    gitfile.push(OsStr::new("\n"));
    fs::write(common.join("worktrees/linked/gitdir"), gitfile.as_bytes()).unwrap();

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
fn a_common_directory_alias_resolves_to_the_same_repository() {
    use std::os::unix::fs::symlink;

    let sandbox = Sandbox::new();
    let (main, linked) = linked_pair(&sandbox);
    let alias = sandbox.root.join("common-alias");
    symlink(main.join(".git"), &alias).unwrap();

    assert_eq!(
        verify_lease_worktree(&sandbox.env(), &linked, &alias),
        Ok(())
    );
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
