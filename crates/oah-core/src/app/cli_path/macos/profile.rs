use self::shell::{Effect, Entry};
use super::publish::StageOwner;
use super::search::{Command, lookup, prospective_launcher};
use super::{Cli, Error, changed, file_error, metadata, private, same};
use crate::fsx;
use rustix::fs::{self as rx, Mode, OFlags};
use std::collections::BTreeSet;
use std::fs::{File, Metadata};
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

mod shell;

pub(super) const STANZA: &str = r#"# >>> oah CLI PATH >>>
case ":${PATH-}:" in
    *:"$HOME/.local/bin":*) ;;
    *) export PATH="${PATH:+$PATH:}$HOME/.local/bin" ;;
esac
# <<< oah CLI PATH <<<
"#;
const MAX_PROFILE: u64 = 1024 * 1024;

pub(super) enum Profile {
    Manual,
    Ready,
    Maintained,
    Conflict(&'static str),
    Write(&'static str, Option<ProfileFile>),
}

pub(super) struct ProfileFile {
    pub(super) file: File,
    pub(super) metadata: Metadata,
    pub(super) bytes: Vec<u8>,
}

pub(super) fn profile(cli: &Cli<'_>, home: &Path, folder: &File) -> Result<Profile, Error> {
    let env = cli.ctx.env;
    let shell = env
        .non_empty("SHELL")
        .unwrap_or_else(|| "/bin/zsh".as_ref());
    let name = match Path::new(shell).file_name().and_then(|name| name.to_str()) {
        Some("zsh") => {
            if env.var("ZDOTDIR").is_some_and(|dir| Path::new(dir) != home) {
                return Ok(Profile::Manual);
            }
            ".zprofile"
        }
        Some("bash") => {
            let mut selected = ".bash_profile";
            for name in [".bash_profile", ".bash_login", ".profile"] {
                let path = home.join(name);
                if metadata(&path).map_err(|e| file_error(&path, e))?.is_some() {
                    selected = name;
                    break;
                }
            }
            selected
        }
        _ => return Ok(Profile::Manual),
    };
    let mut startup = Startup {
        zsh: name == ".zprofile",
        rcs: true,
        manual: false,
        found: Resolution::Missing,
        aliases: BTreeSet::new(),
        home,
        cli_path: cli.path,
    };
    let mut selected = None;
    let order: &[&str] = if startup.zsh {
        &[".zshenv", ".zprofile", ".zshrc", ".zlogin"]
    } else {
        &[name]
    };
    for &file in order {
        if !startup.rcs && !startup.manual {
            break;
        }
        let path = home.join(file);
        let original = match read_profile(file, &path, folder) {
            Ok(original) => original,
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                if file == name {
                    return Ok(Profile::Conflict(file));
                }
                startup.manual = true;
                continue;
            }
            Err(e) => return Err(file_error(&path, e)),
        };
        let bytes = original.as_ref().map_or(&[][..], |f| &f.bytes);
        let Ok(text) = std::str::from_utf8(bytes) else {
            if file == name {
                return Ok(Profile::Conflict(file));
            }
            startup.manual = true;
            continue;
        };
        if file == name {
            if startup.selected(text).is_err() {
                return Ok(Profile::Conflict(name));
            }
            selected = original;
        } else if startup.section(text).is_err() {
            return Ok(Profile::Conflict(file));
        }
    }
    if startup.manual {
        return Ok(Profile::Manual);
    }
    match startup.found {
        Resolution::Missing => Ok(Profile::Manual),
        Resolution::LinkOnly | Resolution::Launcher => Ok(Profile::Ready),
        Resolution::Maintained => Ok(Profile::Maintained),
        Resolution::Append => match selected.as_ref().map(|f| f.preflight(folder)).transpose() {
            Ok(_) => Ok(Profile::Write(name, selected)),
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Ok(Profile::Conflict(name)),
            Err(e) => Err(file_error(&home.join(name), e)),
        },
    }
}

impl ProfileFile {
    fn preflight(&self, folder: &File) -> io::Result<()> {
        if self.metadata.permissions().readonly()
            || (self.bytes.len() + STANZA.len() + 1) as u64 > MAX_PROFILE
            || !StageOwner::in_dir(folder)?.matches(&self.metadata)
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        fsx::check_preservable_access(&self.file)
    }
}

fn read_profile(name: &str, path: &Path, folder: &File) -> io::Result<Option<ProfileFile>> {
    let Some(meta) = metadata(path)? else {
        return Ok(None);
    };
    if !meta.is_file() || !private(&meta) || meta.nlink() != 1 || meta.len() > MAX_PROFILE {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let file = File::from(rx::openat(
        folder,
        name,
        OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    let actual = file.metadata()?;
    if !actual.is_file() || !same(&actual, &meta) {
        return Err(changed());
    }
    let mut bytes = Vec::new();
    (&file).take(MAX_PROFILE + 1).read_to_end(&mut bytes)?;
    if bytes.contains(&0) || bytes.len() as u64 > MAX_PROFILE {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(Some(ProfileFile {
        file,
        metadata: actual,
        bytes,
    }))
}

struct Startup<'a> {
    zsh: bool,
    rcs: bool,
    manual: bool,
    found: Resolution,
    aliases: BTreeSet<String>,
    home: &'a Path,
    cli_path: &'a Path,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Resolution {
    Missing,
    Append,
    LinkOnly,
    Launcher,
    Maintained,
}

struct Conflict;

enum End {
    Reached,
    Returned,
    Conditional,
}

impl Startup<'_> {
    fn selected(&mut self, text: &str) -> Result<(), Conflict> {
        let block = text.split_once(STANZA);
        let (before, after) = block.unwrap_or((text, ""));
        if (block.is_some() && !before.is_empty() && !before.ends_with('\n'))
            || [before, after].iter().any(|s| s.contains("oah CLI PATH"))
        {
            return Err(Conflict);
        }
        match self.section(before)? {
            End::Returned => return Ok(()),
            End::Conditional => self.manual = true,
            End::Reached => {}
        }
        if self.found == Resolution::Missing {
            self.found = if block.is_some() {
                self.resolve(&[Entry::Home(".local/bin")])?
            } else {
                Resolution::Append
            };
        }
        self.section(after)?;
        Ok(())
    }

    fn section(&mut self, text: &str) -> Result<End, Conflict> {
        let mut conditional = false;
        for effect in shell::effects(text, self.zsh) {
            match effect {
                Effect::Inert => {}
                Effect::Shadow => return Err(Conflict),
                Effect::Unknown => self.manual = true,
                Effect::Return if !self.manual => return Ok(End::Returned),
                Effect::Return => {}
                Effect::MaybeReturn => conditional = true,
                Effect::Alias(names) => self.aliases.extend(names.into_iter().map(String::from)),
                Effect::Function(name) => self.manual |= self.aliases.contains(name),
                Effect::Rcs(enabled) => {
                    self.manual |= conditional;
                    if !self.manual {
                        self.rcs = enabled;
                    }
                }
                Effect::Path(entries) => {
                    self.manual |= conditional;
                    self.found = self.resolve(&entries)?;
                }
            }
        }
        Ok(if conditional {
            End::Conditional
        } else {
            End::Reached
        })
    }

    fn resolve(&mut self, entries: &[Entry<'_>]) -> Result<Resolution, Conflict> {
        let link = self.home.join(".local/bin/oah");
        let mut proposed = Resolution::Missing;
        for entry in entries {
            let dir = match entry {
                Entry::Inherited => {
                    match self.found {
                        Resolution::Launcher | Resolution::Maintained => return Ok(self.found),
                        Resolution::Append if proposed == Resolution::Missing => {
                            proposed = Resolution::Append
                        }
                        Resolution::LinkOnly => proposed = Resolution::LinkOnly,
                        Resolution::Append | Resolution::Missing => {}
                    }
                    continue;
                }
                Entry::Home(path) => self.home.join(path),
                Entry::Absolute(path) => (*path).into(),
            };
            let path = dir.join("oah");
            match lookup(&path, &link, self.cli_path) {
                Ok(Command::Launcher) => return Ok(Resolution::Launcher),
                Ok(Command::Maintained) => return Ok(Resolution::Maintained),
                Ok(Command::Foreign) => return Err(Conflict),
                Ok(Command::Unusable) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    if prospective_launcher(&path, &link) {
                        proposed = Resolution::LinkOnly;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::NotADirectory => {}
                Err(_) => self.manual = true,
            }
        }
        Ok(proposed)
    }
}
