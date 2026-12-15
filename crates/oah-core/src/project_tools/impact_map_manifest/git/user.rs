use super::{CONFIG_LIMIT, Env, Error, Folder, Git, NULL, Path, PathBuf, Profile, git_false, read};
use crate::fsx::skill_publish::PublishError;
use crate::paths::canonical_folder;
use std::io::ErrorKind;

pub(super) fn null(value: &str) -> bool {
    value == NULL || (cfg!(windows) && value.eq_ignore_ascii_case("nul"))
}

pub(super) struct User {
    home: Option<PathBuf>,
    git: Option<PathBuf>,
    configs: Vec<PathBuf>,
    unsupported: Vec<PathBuf>,
}

impl User {
    pub(super) fn new(env: &Env, program: &Path) -> Result<Self, Error> {
        let home = env.non_empty("HOME");
        #[cfg(windows)]
        let home = home.or_else(|| env.non_empty("USERPROFILE"));
        let home = home.map(PathBuf::from);
        let git = env
            .non_empty("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| home.as_ref().map(|path| path.join(".config")))
            .map(|path| path.join("git"));
        let mut configs = Vec::new();
        if let Some(path) = env.var("GIT_CONFIG_GLOBAL") {
            if !path.to_str().is_some_and(null) {
                configs.push(PathBuf::from(path));
            }
        } else {
            if let Some(dir) = &git {
                configs.push(dir.join("config"));
            }
            if let Some(dir) = &home {
                configs.push(dir.join(".gitconfig"));
            }
        }

        // Never enable ambient system config in a child. Refuse known installed
        // layers by presence alone, including Git for Windows' <Git>/etc.
        let mut unsupported = Vec::new();
        let mut etc = Vec::new();
        if let Some(prefix) = program.parent().and_then(Path::parent) {
            etc.push(prefix.join("etc"));
            #[cfg(windows)]
            if let Some(root) = prefix
                .parent()
                .filter(|_| prefix.ends_with("mingw64") || prefix.ends_with("mingw32"))
            {
                etc.push(root.join("etc"));
            }
        }
        #[cfg(target_os = "macos")]
        {
            etc.push(PathBuf::from("/etc"));
            if let Some(cellar) = program.ancestors().find(|dir| dir.ends_with("Cellar"))
                && let Some(prefix) = cellar.parent()
            {
                etc.push(prefix.join("etc"));
            }
        }
        let system = match env.var("GIT_CONFIG_NOSYSTEM") {
            None => true,
            Some(value) => {
                let value = value.to_str().ok_or(Error::UnsafeGitConfig)?;
                if git_false(value) {
                    true
                } else if matches!(
                    value.to_ascii_lowercase().as_str(),
                    "true" | "yes" | "on" | "1"
                ) {
                    false
                } else {
                    return Err(Error::UnsafeGitConfig);
                }
            }
        };
        if system {
            if let Some(path) = env.var("GIT_CONFIG_SYSTEM") {
                if !path.to_str().is_some_and(null) {
                    return Err(Error::UnsafeGitConfig);
                }
            } else {
                unsupported.extend(etc.iter().map(|dir| dir.join("gitconfig")));
                #[cfg(windows)]
                if let Some(data) = env.non_empty("ProgramData") {
                    unsupported.push(Path::new(data).join("Git/config"));
                }
            }
        }
        unsupported.extend(etc.iter().map(|dir| dir.join("gitattributes")));
        Ok(Self {
            home,
            git,
            configs,
            unsupported,
        })
    }
}

impl Git<'_> {
    pub(super) fn profile(&self, local: &[u8]) -> Result<Profile, Error> {
        let mut profile = Profile {
            width: 40,
            flags: Vec::new(),
            excludes: self.user.git.as_ref().map(|git| git.join("ignore")),
            attributes: true,
            ignore: None,
        };
        for path in &self.user.unsupported {
            if !matches!(path.symlink_metadata(), Err(e) if e.kind() == ErrorKind::NotFound) {
                return Err(Error::UnsafeGitConfig);
            }
        }
        for path in &self.user.configs {
            if let Some(bytes) = self.user_file(path, false)? {
                self.apply_config(&mut profile, &bytes, false)?;
            }
        }
        self.apply_config(&mut profile, local, true)?;
        if profile.attributes
            && let Some(dir) = &self.user.git
        {
            self.user_file(&dir.join("attributes"), true)?;
        }
        if let Some(path) = &profile.excludes {
            profile.ignore = self.user_file(path, false)?;
        }
        Ok(profile)
    }

    pub(super) fn exclude_path(&self, value: &str) -> Result<PathBuf, Error> {
        let path = Path::new(value);
        if let Ok(rest) = path.strip_prefix("~") {
            return Ok(self
                .user
                .home
                .as_ref()
                .ok_or(Error::UnsafeGitConfig)?
                .join(rest));
        }
        if !path.is_absolute() {
            return Err(Error::UnsafeGitConfig);
        }
        Ok(path.to_owned())
    }

    // Only caller-selected files may reach this reader. Repository paths
    // cannot redirect it. Check the complete parent chain before any read.
    fn user_file(&self, path: &Path, presence_only: bool) -> Result<Option<Vec<u8>>, Error> {
        let parent = path
            .parent()
            .filter(|p| p.is_absolute())
            .ok_or(Error::UnsafeGitConfig)?;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or(Error::UnsafeGitConfig)?;
        let dir = match Folder::open_checked(parent) {
            Ok(dir) => dir,
            Err(PublishError::Io(err)) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(Error::UnsafeGitConfig),
        };
        let real = canonical_folder(parent).map_err(|_| Error::UnsafeGitConfig)?;
        let tree = self.gate.worktree;
        let main = tree.common_path.parent().ok_or(Error::UnsafeGitConfig)?;
        if real.starts_with(&tree.root) || real.starts_with(main) {
            return Err(Error::UnsafeGitConfig);
        }
        if presence_only {
            return match dir.working_entry_type(name) {
                Ok(None) => Ok(None),
                _ => Err(Error::UnsafeGitConfig),
            };
        }
        read(&dir, name, CONFIG_LIMIT).map_err(|err| match err {
            Error::Limit | Error::ChangedDuringCapture => err,
            _ => Error::UnsafeGitConfig,
        })
    }
}
