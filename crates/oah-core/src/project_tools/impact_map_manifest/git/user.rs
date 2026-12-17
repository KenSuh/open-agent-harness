use super::system::{Files, mingw_prefix, windows_etc};
use super::{
    CONFIG_LIMIT, Env, Error, Folder, Git, NULL, Path, PathBuf, Profile, config_pair, git_false,
    project_contains, read, records, system,
};
use crate::fsx::skill_publish::PublishError;
use std::io::ErrorKind;

pub(super) fn null(value: &str) -> bool {
    value == NULL || (cfg!(windows) && value.eq_ignore_ascii_case("nul"))
}

pub(super) struct User {
    home: Option<PathBuf>,
    git: Option<PathBuf>,
    configs: Vec<PathBuf>,
    system_config: Option<PathBuf>,
    system_attributes: Option<PathBuf>,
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

        let installed_etc = if cfg!(windows) {
            windows_etc(program)
        } else {
            None
        };
        let mut unsupported = Vec::new();
        let mut etc = Vec::new();
        if let Some(prefix) = program.parent().and_then(Path::parent) {
            etc.push(prefix.join("etc"));
            if cfg!(windows)
                && mingw_prefix(prefix)
                && let Some(root) = prefix.parent()
            {
                etc.push(root.join("etc"));
            }
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            etc.push(PathBuf::from("/etc"));
        }
        #[cfg(target_os = "macos")]
        if let Some(cellar) = program.ancestors().find(|dir| dir.ends_with("Cellar"))
            && let Some(prefix) = cellar.parent()
        {
            etc.push(prefix.join("etc"));
        }
        let mut config_enabled = match env.var("GIT_CONFIG_NOSYSTEM") {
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
        if config_enabled {
            if let Some(path) = env.var("GIT_CONFIG_SYSTEM") {
                if !path.to_str().is_some_and(null) {
                    return Err(Error::UnsafeGitConfig);
                }
                config_enabled = false;
            } else {
                #[cfg(windows)]
                if let Some(data) = env.non_empty("ProgramData") {
                    unsupported.push(Path::new(data).join("Git/config"));
                }
            }
        }
        for dir in etc
            .iter()
            .filter(|dir| Some(*dir) != installed_etc.as_ref())
        {
            if config_enabled {
                unsupported.push(dir.join("gitconfig"));
            }
            unsupported.push(dir.join("gitattributes"));
        }
        Ok(Self {
            home,
            git,
            configs,
            system_config: installed_etc
                .as_ref()
                .filter(|_| config_enabled)
                .map(|dir| dir.join("gitconfig")),
            system_attributes: installed_etc.map(|dir| dir.join("gitattributes")),
            unsupported,
        })
    }

    fn system_files(&self, project_dirs: &[PathBuf; 2]) -> Result<Files, Error> {
        for path in &self.unsupported {
            if !matches!(path.symlink_metadata(), Err(e) if e.kind() == ErrorKind::NotFound) {
                return Err(Error::UnsafeGitConfig);
            }
        }
        let read = |path: Option<&Path>| match path {
            Some(path) => checked_file(path, false, project_dirs),
            None => Ok(None),
        };
        Ok(Files {
            config: read(self.system_config.as_deref())?,
            attributes: read(self.system_attributes.as_deref())?,
        })
    }

    pub(super) fn refuse_system_projection(&mut self) {
        self.unsupported.extend(self.system_config.take());
        self.unsupported.extend(self.system_attributes.take());
    }
}

impl Git<'_> {
    pub(super) fn system_files(&self) -> Result<Files, Error> {
        self.user.system_files(&self.canonical_project_dirs)
    }

    pub(super) fn profile(&self, local: &[u8], system: &Files) -> Result<Profile, Error> {
        let mut profile = Profile {
            width: 40,
            flags: Vec::new(),
            excludes: self.user.git.as_ref().map(|git| git.join("ignore")),
            attributes: true,
            ignore: None,
        };
        if let Some(attributes) = &system.attributes {
            system::check_attributes(attributes)?;
        }
        if let Some(config) = &system.config {
            let parsed = self.parse_config(config)?;
            for entry in records(&parsed).map_err(|error| match error {
                Error::GitOutput => Error::UnsafeGitConfig,
                other => other,
            })? {
                let (key, value) = config_pair(entry);
                if system::project_flag(key, value)? {
                    profile.push_flag(key, value)?;
                }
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

    fn user_file(&self, path: &Path, presence_only: bool) -> Result<Option<Vec<u8>>, Error> {
        checked_file(path, presence_only, &self.canonical_project_dirs)
    }
}

// Only caller-selected files and fixed installation paths reach this
// reader. Check the complete parent chain before any read.
fn checked_file(
    path: &Path,
    presence_only: bool,
    project_dirs: &[PathBuf; 2],
) -> Result<Option<Vec<u8>>, Error> {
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
    if project_contains(parent, project_dirs).map_err(|_| Error::UnsafeGitConfig)? {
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

#[cfg(test)]
#[test]
fn system_files_use_checked_and_bounded_reads() {
    use std::fs;

    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let project = root.join("project");
    fs::create_dir(&project).unwrap();
    let project_dirs = [project.clone(), project];
    let attrs = root.join("gitattributes");
    let user = User {
        home: None,
        git: None,
        configs: Vec::new(),
        system_config: None,
        system_attributes: Some(attrs.clone()),
        unsupported: Vec::new(),
    };
    let first = user.system_files(&project_dirs).unwrap();
    assert!(first.attributes.is_none());
    fs::write(&attrs, b"*.doc diff=astextplain\n").unwrap();
    let second = user.system_files(&project_dirs).unwrap();
    assert!(second != first);
    fs::write(&attrs, b"# updated\n*.doc diff=astextplain\n").unwrap();
    assert!(user.system_files(&project_dirs).unwrap() != second);

    let alias = root.join("alias");
    fs::hard_link(&attrs, &alias).unwrap();
    assert!(matches!(
        user.system_files(&project_dirs),
        Err(Error::UnsafeGitConfig)
    ));
    fs::remove_file(&alias).unwrap();
    fs::write(&attrs, vec![b' '; CONFIG_LIMIT + 1]).unwrap();
    assert!(matches!(
        user.system_files(&project_dirs),
        Err(Error::Limit)
    ));
    assert_eq!(
        checked_file(&project_dirs[0].join("gitattributes"), false, &project_dirs),
        Err(Error::UnsafeGitConfig)
    );
}
