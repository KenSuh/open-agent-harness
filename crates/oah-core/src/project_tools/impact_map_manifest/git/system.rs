use super::{Error, Path, PathBuf};

#[derive(PartialEq, Eq)]
pub(super) struct Files {
    pub(super) config: Option<Vec<u8>>,
    pub(super) attributes: Option<Vec<u8>>,
}

pub(super) fn mingw_prefix(path: &Path) -> bool {
    path.file_name().is_some_and(|name| {
        name.eq_ignore_ascii_case("mingw64") || name.eq_ignore_ascii_case("mingw32")
    })
}

pub(super) fn windows_etc(program: &Path) -> Option<PathBuf> {
    let bin = program.parent()?;
    let name = bin.file_name()?;
    let prefix = bin.parent()?;
    if name.eq_ignore_ascii_case("bin") && mingw_prefix(prefix) {
        return Some(prefix.parent()?.join("etc"));
    }
    if name.eq_ignore_ascii_case("bin") || name.eq_ignore_ascii_case("cmd") {
        return Some(prefix.join("etc"));
    }
    None
}

// ls-files -s only lists the index. Porcelain status with renames disabled
// does not render a patch, run a diff driver, or use it for content conversion.
pub(super) fn check_attributes(bytes: &[u8]) -> Result<(), Error> {
    let text = std::str::from_utf8(bytes).map_err(|_| Error::UnsafeGitConfig)?;
    for line in text.lines() {
        if line.chars().any(|c| c.is_control() && c != '\t') {
            return Err(Error::UnsafeGitConfig);
        }
        let line = line.trim_matches([' ', '\t']);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split_ascii_whitespace();
        let extension = fields.next().and_then(|pattern| pattern.strip_prefix("*."));
        let driver = fields.next().and_then(|attr| attr.strip_prefix("diff="));
        if !extension.is_some_and(simple_name)
            || !driver.is_some_and(simple_name)
            || fields.next().is_some()
        {
            return Err(Error::UnsafeGitConfig);
        }
    }
    Ok(())
}

fn simple_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'+'))
}

pub(super) fn project_flag(key: &str, value: &str) -> Result<bool, Error> {
    match (key, value) {
        ("core.autocrlf", "true" | "false" | "input") | ("core.symlinks", "true" | "false") => {
            Ok(true)
        }
        // Read-only observations use no patch output, editor, transport or
        // filter. The release's selected-worktree runner also disables LFS.
        ("diff.astextplain.textconv", "astextplain")
        | ("filter.lfs.clean", "git-lfs clean -- %f")
        | ("filter.lfs.smudge", "git-lfs smudge -- %f")
        | ("filter.lfs.process", "git-lfs filter-process")
        | ("filter.lfs.required" | "core.fscache" | "pull.rebase", "true" | "false")
        | ("credential.https://dev.azure.com.usehttppath", "true" | "false")
        | ("http.sslbackend", "openssl" | "schannel")
        | ("http.sslcainfo" | "credential.helper" | "core.editor" | "init.defaultbranch", _) => {
            Ok(false)
        }
        _ => Err(Error::UnsafeGitConfig),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_installed_windows_layouts_select_the_common_etc() {
        let root = Path::new("Git");
        for program in ["cmd/git.exe", "bin/git.exe", "MINGW64/bin/git.exe"] {
            assert_eq!(windows_etc(&root.join(program)), Some(root.join("etc")));
        }
        assert_eq!(windows_etc(&root.join("other/git.exe")), None);
    }

    #[test]
    fn system_attributes_allow_only_simple_diff_driver_rules() {
        assert_eq!(
            check_attributes(
                b"# Git for Windows\r\n\r\n*.DOC\tdiff=astextplain\r\n  *.c++ diff=cpp\n"
            ),
            Ok(())
        );
        for bytes in [
            &b"*.doc diff=astextplain text=auto\n"[..],
            b"*.doc -diff\n",
            b"*.doc diff=\n",
            b"[attr]document diff=astextplain\n",
            b"docs/*.doc diff=astextplain\n",
            b"*.doc diff=astextplain\0\n",
            b"\xff",
        ] {
            assert_eq!(check_attributes(bytes), Err(Error::UnsafeGitConfig));
        }
    }

    #[test]
    fn system_config_projects_only_checked_status_values() {
        for (key, value) in [("core.autocrlf", "input"), ("core.symlinks", "false")] {
            assert_eq!(project_flag(key, value), Ok(true));
        }
        for (key, value) in [
            ("core.fscache", "true"),
            ("diff.astextplain.textconv", "astextplain"),
            ("filter.lfs.clean", "git-lfs clean -- %f"),
            ("filter.lfs.required", "true"),
            ("credential.helper", "manager"),
        ] {
            assert_eq!(project_flag(key, value), Ok(false));
        }
        for (key, value) in [
            ("core.autocrlf", "other"),
            ("core.symlinks", "other"),
            ("core.excludesfile", "/tmp/ignore"),
            ("include.path", "other.conf"),
        ] {
            assert_eq!(project_flag(key, value), Err(Error::UnsafeGitConfig));
        }
    }
}
