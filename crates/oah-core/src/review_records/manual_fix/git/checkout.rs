use std::collections::HashMap;
use std::fs::{self, Metadata};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use regex::bytes::Regex;
use sha1::Sha1;
use sha2::{Digest, Sha256};

use super::{GIT_ERROR, Git, LIMIT, valid_sha};
use crate::fsx::{open_regular, read_regular_optional};
use crate::paths::{canonical_folder, native_git_path};
use crate::review_records::manual_fix::{Error, linked};

#[derive(Clone, Copy, PartialEq)]
struct Tracked<'a> {
    mode: &'a str,
    oid: &'a str,
}

fn names(data: &[u8], index: bool) -> Result<HashMap<PathBuf, Tracked<'_>>, Error> {
    let mut found = HashMap::new();
    for row in data.split(|&b| b == 0).filter(|row| !row.is_empty()) {
        let tab = row.iter().position(|&b| b == b'\t').ok_or(GIT_ERROR)?;
        let mut fields = std::str::from_utf8(&row[..tab])
            .map_err(|_| GIT_ERROR)?
            .split(' ');
        let mode = fields.next().ok_or(GIT_ERROR)?;
        let (second, third) = (
            fields.next().ok_or(GIT_ERROR)?,
            fields.next().ok_or(GIT_ERROR)?,
        );
        let oid = if index { second } else { third };
        if fields.next().is_some() || !valid_sha(oid) {
            return Err(GIT_ERROR);
        }
        let path = native_git_path(&row[tab + 1..]).map_err(|_| GIT_ERROR)?;
        if path.as_os_str().is_empty()
            || !path
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
        {
            return Err(GIT_ERROR);
        }
        if (index && third != "0") || found.insert(path, Tracked { mode, oid }).is_some() {
            return Err(Error("OAH_FIX_DIRTY_TREE"));
        }
    }
    Ok(found)
}

pub(super) fn clean(git: &Git<'_>, head: &str) -> Result<bool, Error> {
    walk(git, head, 0)
}

fn walk(git: &Git<'_>, head: &str, depth: usize) -> Result<bool, Error> {
    if depth > 32 {
        return Err(GIT_ERROR);
    }
    let tree = git.checked(&["ls-tree", "-r", "-z", "--full-tree", head])?;
    let index = git.checked(&["ls-files", "--stage", "-z"])?;
    let tree = names(&tree, false)?;
    if tree != names(&index, true)? {
        return Ok(false);
    }
    let filemode = git.run(&["config", "--bool", "core.filemode"])?;
    if !matches!(filemode.status.code(), Some(0 | 1)) {
        return Err(GIT_ERROR);
    }
    let check_mode = filemode.stdout.trim_ascii() != b"false";
    let mut stat = None;
    for (name, entry) in tree {
        let path = git.root.join(&name);
        if !path
            .parent()
            .and_then(|parent| canonical_folder(parent).ok())
            .is_some_and(|parent| parent.starts_with(git.root))
        {
            return Ok(false);
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            return Ok(false);
        };
        match entry.mode {
            "160000" if meta.is_dir() && !linked(&meta) => {
                let nested = Git {
                    root: &path,
                    executable: git.executable.clone(),
                    env: git.env,
                };
                if nested.head()? != entry.oid || !walk(&nested, entry.oid, depth + 1)? {
                    return Ok(false);
                }
            }
            "120000" if meta.is_symlink() => {
                let content = fs::read_link(path).map_err(|_| GIT_ERROR)?;
                if !matches_blob(content.as_os_str().as_encoded_bytes(), entry.oid)? {
                    return Ok(false);
                }
            }
            "100644" | "100755" if meta.is_file() && !linked(&meta) => {
                if check_mode && is_executable(&meta) != (entry.mode == "100755") {
                    return Ok(false);
                }
                let (file, opened) = open_regular(&path).map_err(|_| GIT_ERROR)?;
                if blob_id(file, opened.len(), entry.oid.len())? == entry.oid {
                    continue;
                }
                if stat.is_none() {
                    stat = Some(CachedStats::read(git)?);
                }
                let stats = stat.as_ref().expect("stats were loaded");
                if let Some(stamp) = stats
                    .entries
                    .get(&name)
                    .filter(|stamp| stamp.matches(&opened))
                {
                    let (seconds, nanos) = (stamp.fields[2], stamp.fields[3]);
                    let mtime = seconds * 1_000_000_000 + nanos;
                    let limit = if nanos == 0 {
                        stats.index_time / 1_000_000_000 * 1_000_000_000
                    } else {
                        stats.index_time
                    };
                    if mtime < limit || expected_crlf(git, &path, &opened, entry.oid)? {
                        continue;
                    }
                }
                return Ok(false);
            }
            _ => return Ok(false),
        }
    }
    Ok(true)
}

fn is_executable(meta: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.mode() & 0o100 != 0
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        false
    }
}

fn expected_crlf(git: &Git<'_>, path: &Path, meta: &Metadata, oid: &str) -> Result<bool, Error> {
    if meta.len() > LIMIT as u64 {
        return Ok(false);
    }
    let Some((worktree, _)) = read_regular_optional(path).map_err(|_| GIT_ERROR)? else {
        return Ok(false);
    };
    let old = git.checked(&["cat-file", "blob", oid])?;
    if old.contains(&b'\r') {
        return Ok(false);
    }
    Ok(worktree
        .iter()
        .enumerate()
        .filter(|&(i, byte)| *byte != b'\r' || worktree.get(i + 1) != Some(&b'\n'))
        .map(|(_, byte)| byte)
        .eq(&old))
}

fn matches_blob(content: &[u8], oid: &str) -> Result<bool, Error> {
    Ok(blob_id(content, content.len() as u64, oid.len())? == oid)
}

fn blob_id(mut input: impl Read, len: u64, digits: usize) -> Result<String, Error> {
    fn hash(mut digest: impl Digest, input: &mut impl Read, len: u64) -> Result<String, Error> {
        digest.update(format!("blob {len}\0"));
        let mut buf = [0; 64 * 1024];
        let mut bytes = 0;
        let mut input = input.take(len.saturating_add(1));
        loop {
            let count = input.read(&mut buf).map_err(|_| GIT_ERROR)?;
            if count == 0 {
                break;
            }
            bytes += count as u64;
            digest.update(&buf[..count]);
        }
        if bytes != len {
            return Err(GIT_ERROR);
        }
        Ok(digest
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect())
    }
    match digits {
        40 => hash(Sha1::new(), &mut input, len),
        64 => hash(Sha256::new(), &mut input, len),
        _ => Err(GIT_ERROR),
    }
}

struct CachedStats {
    entries: HashMap<PathBuf, Stamp>,
    index_time: u128,
}

struct Stamp {
    fields: [u128; 9],
}

impl CachedStats {
    fn read(git: &Git<'_>) -> Result<Self, Error> {
        static STAT: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
            r"\A  ctime: (\d+):(\d+)\n  mtime: (\d+):(\d+)\n  dev: (\d+)\tino: (\d+)\n  uid: (\d+)\tgid: (\d+)\n  size: (\d+)\tflags: ([0-9a-fA-F]+)\n"
        ).unwrap()
        });
        let index = git.checked(&["rev-parse", "--git-path", "index"])?;
        let index = native_git_path(index.trim_ascii_end()).map_err(|_| GIT_ERROR)?;
        let index_time = fs::metadata(git.root.join(index))
            .and_then(|meta| meta.modified())
            .map_err(|_| GIT_ERROR)?
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| GIT_ERROR)?
            .as_nanos();
        let data = git.checked(&["ls-files", "--debug", "-z"])?;
        let mut rest = data.as_slice();
        let mut entries = HashMap::new();
        while !rest.is_empty() {
            let Some(nul) = rest.iter().position(|&byte| byte == 0) else {
                return Err(GIT_ERROR);
            };
            let Some(caps) = STAT.captures(&rest[nul + 1..]) else {
                return Err(GIT_ERROR);
            };
            if caps[10].iter().all(|&digit| digit == b'0') {
                let mut fields = [0; 9];
                for (i, field) in fields.iter_mut().enumerate() {
                    *field = std::str::from_utf8(&caps[i + 1])
                        .ok()
                        .and_then(|value| value.parse::<u32>().ok())
                        .map(u128::from)
                        .ok_or(GIT_ERROR)?;
                }
                entries.insert(
                    native_git_path(&rest[..nul]).map_err(|_| GIT_ERROR)?,
                    Stamp { fields },
                );
            }
            rest = &rest[nul + 1 + caps.get(0).expect("matched stat").end()..];
        }
        Ok(Self {
            entries,
            index_time,
        })
    }
}

impl Stamp {
    fn matches(&self, meta: &Metadata) -> bool {
        let [cs, cn, ms, mn, _dev, _ino, _uid, _gid, size] = self.fields;
        let same = |actual: u128, secs, nanos| {
            if nanos == 0 {
                actual / 1_000_000_000 == secs
            } else {
                actual == secs * 1_000_000_000 + nanos
            }
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if [meta.dev() as u32, meta.ino() as u32, meta.uid(), meta.gid()].map(u128::from)
                != [_dev, _ino, _uid, _gid]
                || !same(
                    meta.ctime().max(0) as u128 * 1_000_000_000 + meta.ctime_nsec().max(0) as u128,
                    cs,
                    cn,
                )
            {
                return false;
            }
        }
        #[cfg(windows)]
        if !system_time(meta.created()).is_some_and(|actual| same(actual, cs, cn)) {
            return false;
        }
        u128::from(meta.len() as u32) == size
            && system_time(meta.modified()).is_some_and(|actual| same(actual, ms, mn))
    }
}

fn system_time(time: io::Result<std::time::SystemTime>) -> Option<u128> {
    Some(
        time.ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_nanos(),
    )
}
