//! Read-only skill inventory for caller-supplied roots, matching Python `oah.skillsel` 1.7.14.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use caseless::Caseless;
use unicode_general_category::{GeneralCategory, get_general_category};

use crate::review::json::sha256_hex;

const MAX_SKILL_BYTES: u64 = 1024 * 1024;
const ORIGINS: [&str; 5] = ["project", "kit", "user", "plugin", "plugin-cache"];

fn whitespace(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

pub(super) fn strip(text: &str) -> &str {
    text.trim_matches(whitespace)
}

fn scalar(text: &str) -> String {
    let text = strip(text);
    if let Some(inner) = text.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        return inner.replace("''", "'");
    }
    if let Some(inner) = text.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        let mut out = String::new();
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            out.push(if c == '\\' {
                match chars.next() {
                    Some('n') => '\n',
                    Some('t') => '\t',
                    Some(escaped) => escaped,
                    None => '\\',
                }
            } else {
                c
            });
        }
        return out;
    }
    text.to_owned()
}

fn looks_like_yaml_key(line: &str) -> bool {
    let Some((key, rest)) = line.split_once(':') else {
        return false;
    };
    let key = key.trim_end();
    !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        && (rest.is_empty() || rest.starts_with([' ', '\t']))
}

/// Reads top-level scalar fields in first-insertion order. Repeated keys keep their last value.
pub fn parse_frontmatter(text: &str) -> Vec<(String, String)> {
    let normalized = text
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let mut lines = normalized.split('\n');
    if lines.next().map(strip) != Some("---") {
        return Vec::new();
    }
    let mut body = Vec::new();
    loop {
        match lines.next() {
            Some(line) if matches!(strip(line), "---" | "...") => break,
            Some(line) => body.push(line),
            None => return Vec::new(),
        }
    }

    let mut fields: Vec<(String, String)> = Vec::new();
    let mut positions = HashMap::<String, usize>::new();
    let mut body = body.into_iter().peekable();
    while let Some(line) = body.next() {
        if line.starts_with([' ', '\t']) || line.trim_start_matches(whitespace).starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = scalar(key);
        let value = strip(value);
        let mut continuation = Vec::new();
        while let Some(line) =
            body.next_if(|line| strip(line).is_empty() || line.starts_with([' ', '\t']))
        {
            continuation.push(strip(line));
        }
        while continuation.last() == Some(&"") {
            continuation.pop();
        }
        let value = match value.as_bytes().first() {
            Some(b'|') => continuation.join("\n"),
            Some(b'>') => continuation
                .into_iter()
                .filter(|line| !line.is_empty())
                .collect::<Vec<_>>()
                .join(" "),
            None => {
                let first_non_empty = continuation
                    .iter()
                    .copied()
                    .find(|line| !line.is_empty() && !line.starts_with('#'));
                let is_nested_structure = first_non_empty.is_some_and(|line| {
                    line == "-"
                        || line.starts_with("- ")
                        || (key != "description" && looks_like_yaml_key(line))
                });
                if is_nested_structure || first_non_empty.is_none() {
                    String::new()
                } else {
                    scalar(
                        &continuation
                            .into_iter()
                            .filter(|line| !line.is_empty() && !line.starts_with('#'))
                            .collect::<Vec<_>>()
                            .join(" "),
                    )
                }
            }
            _ => scalar(
                &std::iter::once(value)
                    .chain(continuation.into_iter().filter(|line| !line.is_empty()))
                    .collect::<Vec<_>>()
                    .join(" "),
            ),
        };
        let next = fields.len();
        let position = *positions.entry(key.clone()).or_insert(next);
        if position == next {
            fields.push((key, value));
        } else {
            fields[position].1 = value;
        }
    }
    fields
}

/// A qualified skill ID or an already resolved path, as supplied by a plugin's switch reader.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkillSelector {
    Name(String),
    Path(PathBuf),
}

/// Owning plugin identity carried internally when a skill root comes from an enabled plugin,
/// so execution observers can attribute plugin invocations to the exact persistent `plugin_meta_key`
/// without exposing internal paths in serialized selection records.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginObservation {
    pub agent: crate::config::AgentId,
    pub scope: String,
    pub install_root: PathBuf,
    pub project_id: Option<String>,
    pub plugin_id: String,
}

/// One explicit directory containing immediate `<skill>/SKILL.md` children.
#[derive(Clone, Debug, Default)]
pub struct SkillRoot {
    pub path: PathBuf,
    pub origin: String,
    pub label: String,
    pub plugin: String,
    /// Exact folder names. An empty list admits every visible folder.
    pub only: Vec<String>,
    /// The last switch matching the qualified ID or resolved file path wins.
    pub switches: Vec<(SkillSelector, bool)>,
    /// Internal owning plugin identity for enabled plugin roots.
    pub plugin_observation: Option<PluginObservation>,
}

#[derive(Clone)]
pub struct InstalledSkill {
    pub id: String,
    pub name: String,
    pub description: String,
    pub path: PathBuf,
    pub label: String,
    pub origin: String,
    pub digest: String,
    pub text: String,
    pub plugin_observation: Option<PluginObservation>,
}

#[derive(Default)]
pub struct InstalledSet {
    /// Winners in precedence order, retaining the original IDs.
    pub skills: Vec<InstalledSkill>,
    /// The winning ID and its losing copies, ordered by the first shadow for each ID.
    pub shadowed: Vec<(String, Vec<InstalledSkill>)>,
    /// Read failures in root and folder scan order, before precedence sorting.
    pub issues: Vec<String>,
}

pub(super) fn casefold(text: &str) -> String {
    let mut folded = String::with_capacity(text.len());
    for c in text.chars() {
        // caseless includes Unicode 16 additions. CPython 3.11 leaves Unicode 14 unassigned scalars alone.
        if get_general_category(c) == GeneralCategory::Unassigned {
            folded.push(c);
        } else {
            folded.extend(std::iter::once(c).default_case_fold());
        }
    }
    folded
}

/// Reads the supplied roots and groups all readable copies by casefolded ID.
pub fn installed(roots: &[SkillRoot]) -> InstalledSet {
    let mut set = InstalledSet::default();
    let mut found = Vec::new();
    for root in roots {
        let rank = ORIGINS
            .iter()
            .position(|&origin| origin == root.origin)
            .unwrap_or(ORIGINS.len());
        let Ok(folders) = folders(root) else { continue };
        for (_, folder, name) in folders {
            match read_skill(root, &folder, &name) {
                Ok(Some(skill)) => found.push((rank, skill)),
                Ok(None) => (),
                Err(issue) => set.issues.push(issue),
            }
        }
    }

    found.sort_by_key(|(rank, _)| *rank);
    let mut winners = HashMap::<String, (usize, Option<usize>)>::new();
    for (_, skill) in found {
        let folded = casefold(&skill.id);
        if let Some((winner, shadow)) = winners.get_mut(&folded) {
            let index = *shadow.get_or_insert_with(|| {
                set.shadowed
                    .push((set.skills[*winner].id.clone(), Vec::new()));
                set.shadowed.len() - 1
            });
            set.shadowed[index].1.push(skill);
        } else {
            winners.insert(folded, (set.skills.len(), None));
            set.skills.push(skill);
        }
    }
    set
}

fn folders(root: &SkillRoot) -> io::Result<Vec<(String, PathBuf, String)>> {
    let mut folders = Vec::new();
    let path = path_spelling(&root.path);
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !name.starts_with('.')
            && metadata(&entry.path())?.is_some_and(|stat| stat.is_dir())
            && (root.only.is_empty() || root.only.contains(&name))
        {
            folders.push((casefold(&name), path_spelling(&entry.path()), name));
        }
    }
    folders.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(folders)
}

pub(super) fn path_spelling(path: &Path) -> PathBuf {
    let clean: PathBuf = path
        .components()
        .filter(|c| *c != Component::CurDir)
        .collect();
    if clean.as_os_str().is_empty() {
        return PathBuf::from(".");
    }
    #[cfg(unix)]
    {
        let bytes = path.as_os_str().as_encoded_bytes();
        if bytes.starts_with(b"//") && bytes.get(2) != Some(&b'/') {
            let mut double_slash = std::ffi::OsString::from("/");
            double_slash.push(clean);
            return double_slash.into();
        }
    }
    clean
}

fn metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if missing(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

fn missing(error: &io::Error) -> bool {
    if matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory | io::ErrorKind::InvalidInput
    ) {
        return true;
    }
    #[cfg(unix)]
    if let Some(raw) = error.raw_os_error() {
        use rustix::io::Errno;
        return raw == Errno::BADF.raw_os_error() || raw == Errno::LOOP.raw_os_error();
    }
    #[cfg(windows)]
    if matches!(error.raw_os_error(), Some(21 | 123 | 1921)) {
        return true;
    }
    false
}

fn read_skill(
    root: &SkillRoot,
    folder: &Path,
    folder_name: &str,
) -> Result<Option<InstalledSkill>, String> {
    let path = folder.join("SKILL.md");
    let label = format!("{}/{folder_name}/SKILL.md", root.label);
    let unreadable = |error: io::Error| {
        let message = error.to_string();
        let reason = message
            .rsplit_once(" (os error ")
            .map_or(message.as_str(), |(reason, _)| reason);
        format!("OAH_SKILL_UNREADABLE: {label} cannot be read ({reason}); it was skipped")
    };
    let oversized =
        || format!("OAH_SKILL_UNREADABLE: {label} is larger than 1 MiB; it was skipped");
    let Some(stat) = metadata(&path)
        .map_err(unreadable)?
        .filter(|stat| stat.is_file())
    else {
        return Ok(None);
    };
    if stat.len() > MAX_SKILL_BYTES {
        return Err(oversized());
    }
    let mut data = Vec::new();
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    }
    let file = options.open(&path).map_err(unreadable)?;
    if !file.metadata().map_err(unreadable)?.is_file() {
        return Ok(None);
    }
    file.take(MAX_SKILL_BYTES + 1)
        .read_to_end(&mut data)
        .map_err(unreadable)?;
    if data.len() as u64 > MAX_SKILL_BYTES {
        return Err(oversized());
    }
    let text =
        std::str::from_utf8(data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&data)).map_err(|_| {
            format!("OAH_SKILL_UNREADABLE: {label} is not UTF-8; save it as UTF-8 to use it")
        })?;
    let mut name = folder_name.to_owned();
    let mut description = String::new();
    for (key, value) in parse_frontmatter(text) {
        match key.as_str() {
            "name" if !value.is_empty() => name = value,
            "description" => description = value,
            _ => (),
        }
    }
    let name = strip(&name).to_owned();
    let id = if root.plugin.is_empty() {
        name.clone()
    } else {
        format!("{}:{name}", root.plugin)
    };

    if !root.switches.is_empty() {
        let resolved = real_path(&path);
        let matching = root
            .switches
            .iter()
            .rev()
            .find(|(selector, _)| match selector {
                SkillSelector::Name(candidate) => candidate == &id,
                SkillSelector::Path(candidate) => same_path(candidate, &resolved),
            });
        if matching.is_some_and(|(_, enabled)| !enabled) {
            return Ok(None);
        }
    }
    Ok(Some(InstalledSkill {
        id,
        name,
        description,
        path,
        label,
        origin: root.origin.clone(),
        digest: sha256_hex(&data)[..16].to_owned(),
        text: text.to_owned(),
        plugin_observation: root.plugin_observation.clone(),
    }))
}

#[cfg(windows)]
pub(super) fn same_path(left: &Path, right: &Path) -> bool {
    path_spelling(left).to_string_lossy().to_lowercase()
        == path_spelling(right).to_string_lossy().to_lowercase()
}

#[cfg(unix)]
pub(super) fn same_path(left: &Path, right: &Path) -> bool {
    left == right
}

#[cfg(unix)]
pub(super) fn real_path(path: &Path) -> PathBuf {
    use std::collections::HashSet;

    fn resolve(path: &mut PathBuf, tail: &Path, links: &mut HashSet<PathBuf>) -> bool {
        let mut parts = tail.components();
        while let Some(part) = parts.next() {
            match part {
                Component::RootDir => *path = PathBuf::from("/"),
                Component::ParentDir => {
                    path.pop();
                }
                Component::Normal(name) => {
                    let next = path.join(name);
                    if let Ok(target) = fs::read_link(&next) {
                        if links.len() == 128 || !links.insert(next.clone()) {
                            *path = next;
                            if !parts.as_path().as_os_str().is_empty() {
                                path.push(parts.as_path());
                            }
                            return false;
                        }
                        let complete = resolve(path, &target, links);
                        links.remove(&next);
                        if !complete {
                            if !parts.as_path().as_os_str().is_empty() {
                                path.push(parts.as_path());
                            }
                            return false;
                        }
                    } else {
                        *path = next;
                    }
                }
                _ => (),
            }
        }
        true
    }

    let Ok(absolute) = std::path::absolute(path) else {
        return path.to_path_buf();
    };
    let mut resolved = PathBuf::new();
    resolve(&mut resolved, &absolute, &mut HashSet::new());
    resolved
}

#[cfg(windows)]
pub(super) fn real_path(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut resolved = absolute
        .ancestors()
        .find_map(|prefix| {
            let head = fs::canonicalize(prefix).ok()?;
            let tail = absolute.strip_prefix(prefix).ok()?;
            Some(if tail.as_os_str().is_empty() {
                head
            } else {
                head.join(tail)
            })
        })
        .unwrap_or(absolute);
    if !path.as_os_str().as_encoded_bytes().starts_with(br"\\?\") {
        resolved = crate::paths::simplify_verbatim(resolved);
    }
    resolved
}

/// Full SHA-256 fingerprints for copies with origin `plugin`, in input order, using the current real paths.
pub fn plugin_fingerprints<'a>(
    skills: impl IntoIterator<Item = &'a InstalledSkill>,
) -> Vec<String> {
    skills
        .into_iter()
        .filter(|skill| skill.origin == "plugin")
        .map(|skill| {
            let resolved = real_path(&skill.path);
            let parts = [
                skill.id.as_str(),
                &skill.path.to_string_lossy(),
                &resolved.to_string_lossy(),
                &skill.digest,
            ];
            let payload = format!(
                "[{}]",
                parts
                    .map(|part| {
                        let json = serde_json::Value::from(part).to_string();
                        let mut ascii = String::new();
                        for unit in json.encode_utf16() {
                            if unit < 0x7f {
                                ascii.push(char::from(unit as u8));
                            } else {
                                write!(ascii, "\\u{unit:04x}").expect("writes to String succeed");
                            }
                        }
                        ascii
                    })
                    .join(", ")
            );
            sha256_hex(payload.as_bytes())
        })
        .collect()
}
