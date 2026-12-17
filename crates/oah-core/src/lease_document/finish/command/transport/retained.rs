use std::path::Path;

use serde_json::Value;

#[cfg(unix)]
use std::collections::{BTreeMap, BTreeSet};
#[cfg(unix)]
use std::ffi::{CStr, CString, OsStr};
#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
use std::path::{Component, PathBuf};

#[cfg(unix)]
use sha2::{Digest, Sha256};

#[cfg(unix)]
use super::DATA_DIR;
#[cfg(unix)]
use crate::fsx::Fingerprint;
#[cfg(unix)]
use crate::lease_document::validation;

#[cfg(unix)]
const BUNDLE_LIMIT: u64 = 4 * 1024 * 1024;

#[cfg_attr(windows, allow(dead_code))]
pub(super) enum AcknowledgedCheck {
    Clean,
    Problem(&'static str),
    #[cfg_attr(not(windows), allow(dead_code))]
    Unverified(&'static str),
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(super) const WINDOWS_RETAINED_UNVERIFIED: &str =
    "retained Design transport acknowledgment identities cannot be verified natively on Windows";

#[cfg(windows)]
pub(super) fn check_acknowledged(
    _root: &Path,
    _manifest: &str,
    _acknowledged: &Value,
) -> AcknowledgedCheck {
    // Fail closed: Windows NTFS identity/security-descriptor verification is not yet implemented
    // natively, so an ack-retained observation must never exempt paths or allow finish.
    AcknowledgedCheck::Unverified(WINDOWS_RETAINED_UNVERIFIED)
}

#[cfg(unix)]
pub(super) fn check_acknowledged(
    root: &Path,
    manifest: &str,
    acknowledged: &Value,
) -> AcknowledgedCheck {
    let Some(expected) = acknowledged
        .get("retained_identity")
        .and_then(Value::as_object)
    else {
        return AcknowledgedCheck::Problem(
            "the retained acknowledgment has no exact object and parent identities",
        );
    };
    let Some(leaves) = acknowledged.get("leaves").and_then(Value::as_object) else {
        return AcknowledgedCheck::Problem(
            "the retained acknowledgment has no exact object and parent identities",
        );
    };
    let Some(anchors) = expected.get("anchors").and_then(Value::as_object) else {
        return AcknowledgedCheck::Problem(
            "the retained acknowledgment has no exact object and parent identities",
        );
    };
    if !anchors.contains_key("root") {
        return AcknowledgedCheck::Problem(
            "the retained acknowledgment has no exact object and parent identities",
        );
    }

    let mut present = BTreeSet::new();
    for (name, item) in leaves {
        let valid_state = item
            .as_object()
            .and_then(|obj| obj.get("state"))
            .and_then(Value::as_str)
            .filter(|state| {
                matches!(
                    *state,
                    "present-unchanged"
                        | "absent-after-intent"
                        | "absent-unattributed"
                        | "removed-under-intent"
                )
            });
        if !validation::lower_hex(name.as_bytes(), 64) || valid_state.is_none() {
            return AcknowledgedCheck::Problem(
                "the retained acknowledgment's exact leaf states are unknown",
            );
        }
        if valid_state == Some("present-unchanged") {
            present.insert(name.clone());
        }
    }

    let Some(expected_leaves) = expected.get("leaves").and_then(Value::as_array) else {
        return AcknowledgedCheck::Problem(
            "the exact retained object and parent identities cannot be verified",
        );
    };
    let mut recorded_names = BTreeSet::new();
    for item in expected_leaves {
        let Some(name) = item.get("name").and_then(Value::as_str) else {
            return AcknowledgedCheck::Problem(
                "the exact retained object and parent identities cannot be verified",
            );
        };
        recorded_names.insert(name.to_owned());
    }
    if present != recorded_names {
        return AcknowledgedCheck::Problem(
            "the retained acknowledgment's exact object roster is unknown",
        );
    }

    let (done, states) = reopen(root, manifest, expected, expected_leaves);
    let expected_states: BTreeMap<String, &'static str> = present
        .into_iter()
        .map(|name| (name, "present-unchanged"))
        .collect();
    if states != expected_states {
        return AcknowledgedCheck::Problem(
            "a retained object was changed, replaced, removed or added",
        );
    }
    let Some(done) = done else {
        return AcknowledgedCheck::Problem(
            "the exact retained object and parent identities cannot be verified",
        );
    };
    let Ok(current) = retained_identity(&done) else {
        return AcknowledgedCheck::Problem(
            "the exact retained object and parent identities cannot be verified",
        );
    };
    for key in ["anchors", "leaves", "data_dir_created", "root_anchors"] {
        if expected.get(key) != current.get(key) {
            return AcknowledgedCheck::Problem(
                "a retained object or anchored parent identity, owner, mode or bytes changed",
            );
        }
    }
    AcknowledgedCheck::Clean
}

#[cfg(unix)]
#[derive(Clone, Debug, PartialEq, Eq)]
struct PosixIdentity {
    dev: u64,
    ino: u64,
    mode: u32,
    nlink: u64,
    size: u64,
    uid: u32,
    gid: u32,
}

#[cfg(unix)]
impl PosixIdentity {
    fn from_stat(st: &libc::stat) -> Self {
        #[allow(clippy::unnecessary_cast)]
        Self {
            dev: st.st_dev as u64,
            ino: st.st_ino as u64,
            mode: (st.st_mode as u32) & 0o7777,
            nlink: st.st_nlink as u64,
            size: st.st_size.max(0) as u64,
            uid: st.st_uid,
            gid: st.st_gid,
        }
    }

    fn anchor_stamp(&self) -> Value {
        serde_json::json!({
            "dev": self.dev,
            "gid": self.gid,
            "ino": self.ino,
            "mode": self.mode,
            "type": Value::Null,
            "uid": self.uid,
        })
    }

    fn anchor_stamp_with_mode(&self, mode: u32) -> Value {
        serde_json::json!({
            "dev": self.dev,
            "gid": self.gid,
            "ino": self.ino,
            "mode": mode,
            "type": Value::Null,
            "uid": self.uid,
        })
    }
}

#[cfg(unix)]
#[derive(Clone, Debug)]
struct LeafIdentity {
    identity: PosixIdentity,
    sha256: String,
}

#[cfg(unix)]
impl LeafIdentity {
    fn digest(&self) -> String {
        canonical_digest(serde_json::json!([
            self.identity.dev,
            self.identity.ino,
            self.identity.mode,
            self.identity.nlink,
            self.identity.size,
            self.identity.uid,
            self.identity.gid,
            self.sha256,
        ]))
    }
}

#[cfg(unix)]
struct Installation {
    root: PathBuf,
    manifest: String,
    root_fd: OwnedFd,
    data_fd: Option<OwnedFd>,
    m_fd: Option<OwnedFd>,
    root_identity: PosixIdentity,
    data_created: bool,
    data_identity: Option<PosixIdentity>,
    m_identity: Option<PosixIdentity>,
    leaves: BTreeMap<String, LeafIdentity>,
}

#[cfg(unix)]
impl Installation {
    fn facts_anchors(&self) -> serde_json::Map<String, Value> {
        let mut anchors = serde_json::Map::new();
        anchors.insert(
            "root".into(),
            Value::String(canonical_digest(self.root_identity.anchor_stamp())),
        );
        if let Some(data) = &self.data_identity {
            anchors.insert(
                "data".into(),
                Value::String(canonical_digest(data.anchor_stamp())),
            );
        }
        if let Some(m) = &self.m_identity {
            anchors.insert(
                "m".into(),
                Value::String(canonical_digest(m.anchor_stamp())),
            );
            anchors.insert(
                "m_writable".into(),
                Value::String(canonical_digest(m.anchor_stamp_with_mode(0o700))),
            );
            anchors.insert(
                "m_unsealed".into(),
                Value::String(canonical_digest(m.anchor_stamp_with_mode(0o755))),
            );
        }
        anchors
    }

    fn facts_leaves(&self) -> Vec<Value> {
        self.leaves
            .iter()
            .map(|(name, leaf)| {
                serde_json::json!({
                    "name": name,
                    "bytes": leaf.identity.size,
                    "sha256": leaf.sha256,
                    "mode": leaf.identity.mode,
                    "nlink": leaf.identity.nlink,
                    "identity_digest": leaf.digest(),
                })
            })
            .collect()
    }
}

#[cfg(unix)]
fn reopen(
    root: &Path,
    manifest: &str,
    expected: &serde_json::Map<String, Value>,
    expected_leaves: &[Value],
) -> (Option<Installation>, BTreeMap<String, &'static str>) {
    let mut recorded = BTreeMap::new();
    for item in expected_leaves {
        if let Some(name) = item.get("name").and_then(Value::as_str) {
            recorded.insert(name.to_owned(), item);
        }
    }
    let unknown = || {
        recorded
            .keys()
            .map(|name| (name.clone(), "unknown"))
            .collect()
    };
    let Ok((root_fd, root_identity, resolved)) = open_root(root) else {
        return (None, unknown());
    };
    let data_created = truthy(expected.get("data_dir_created"));
    let mut done = Installation {
        root: resolved.clone(),
        manifest: manifest.to_owned(),
        root_fd,
        data_fd: None,
        m_fd: None,
        root_identity,
        data_created,
        data_identity: None,
        m_identity: None,
        leaves: BTreeMap::new(),
    };
    let opened_dirs = (|| -> Result<(), ()> {
        let data_fd = open_dir_at(Some(&done.root_fd), OsStr::new(DATA_DIR))?;
        let data_st = fstat_fd(&data_fd)?;
        done.data_identity = Some(PosixIdentity::from_stat(&data_st));
        done.data_fd = Some(data_fd);
        let m_fd = open_dir_at(done.data_fd.as_ref(), OsStr::new(manifest))?;
        let m_st = fstat_fd(&m_fd)?;
        done.m_identity = Some(PosixIdentity::from_stat(&m_st));
        done.m_fd = Some(m_fd);
        Ok(())
    })();
    if opened_dirs.is_err() {
        let current = done.facts_anchors();
        let expected_anchors = expected.get("anchors").and_then(Value::as_object);
        for key in ["root", "data"] {
            if let Some(val) = current.get(key)
                && expected_anchors.and_then(|map| map.get(key)) != Some(val)
            {
                let states = recorded
                    .keys()
                    .map(|name| (name.clone(), "changed"))
                    .collect();
                return (Some(done), states);
            }
        }
        let mut states = BTreeMap::new();
        for name in recorded.keys() {
            let path = resolved.join(DATA_DIR).join(manifest).join(name);
            let state = if fs::symlink_metadata(&path).is_ok() {
                "changed"
            } else {
                "absent"
            };
            states.insert(name.clone(), state);
        }
        return (Some(done), states);
    }

    let m_fd = done.m_fd.as_ref().expect("opened m_fd");
    let Ok(present_entries) = list_dir_fd(m_fd) else {
        let states = recorded
            .keys()
            .map(|name| (name.clone(), "changed"))
            .collect();
        return (Some(done), states);
    };
    let mut states = BTreeMap::new();
    let mut present = BTreeSet::new();
    for entry in present_entries {
        if let Ok(name) = String::from_utf8(entry) {
            if !recorded.contains_key(&name) {
                states.insert(name.clone(), "unexpected");
            }
            present.insert(name);
        } else {
            states.insert("<non-utf8>".to_owned(), "unexpected");
        }
    }

    for (name, item) in &recorded {
        if !present.contains(name) {
            states.insert(name.clone(), "absent");
            continue;
        }
        let Ok(leaf) = read_leaf_at(m_fd, name, BUNDLE_LIMIT) else {
            states.insert(name.clone(), "changed");
            continue;
        };
        let expected_digest = item.get("identity_digest").and_then(Value::as_str);
        if expected_digest == Some(leaf.digest().as_str()) {
            states.insert(name.clone(), "present-unchanged");
            done.leaves.insert(name.clone(), leaf);
        } else {
            states.insert(name.clone(), "changed");
        }
    }

    let missing = states.values().any(|&state| state == "absent");
    if !reopened_anchors(&done, expected, missing) {
        for state in states.values_mut() {
            *state = "changed";
        }
    }
    (Some(done), states)
}

#[cfg(unix)]
fn reopened_anchors(
    done: &Installation,
    expected: &serde_json::Map<String, Value>,
    missing: bool,
) -> bool {
    let Some(expected_anchors) = expected.get("anchors").and_then(Value::as_object) else {
        return false;
    };
    let required = ["root", "data", "m", "m_writable", "m_unsealed"];
    if expected_anchors.len() != required.len()
        || !required
            .iter()
            .all(|key| expected_anchors.contains_key(*key))
    {
        return false;
    }
    let current = done.facts_anchors();
    if current.get("root") != expected_anchors.get("root")
        || current.get("data") != expected_anchors.get("data")
    {
        return false;
    }
    let cur_m = current.get("m");
    if cur_m == expected_anchors.get("m") {
        return true;
    }
    missing
        && (cur_m == expected_anchors.get("m_writable")
            || cur_m == expected_anchors.get("m_unsealed"))
}

#[cfg(unix)]
fn retained_identity(done: &Installation) -> Result<serde_json::Map<String, Value>, ()> {
    check_cleanup_anchors(done)?;
    if done.data_fd.is_none() && exists_at(&done.root_fd, DATA_DIR) {
        return Err(());
    }
    if let Some(data_fd) = &done.data_fd
        && done.m_fd.is_none()
        && exists_at(data_fd, &done.manifest)
    {
        return Err(());
    }
    if done.m_fd.is_none() && !done.leaves.is_empty() {
        return Err(());
    }
    if done.m_fd.is_some() {
        check_leaves(done)?;
    }
    let live = LiveRoot::open(&done.root)?;
    if !live.current() || live.root_identity().anchor_stamp() != done.root_identity.anchor_stamp() {
        return Err(());
    }
    check_cleanup_anchors(done)?;
    let mut facts = serde_json::Map::new();
    facts.insert("anchors".into(), Value::Object(done.facts_anchors()));
    facts.insert("leaves".into(), Value::Array(done.facts_leaves()));
    facts.insert("data_dir_created".into(), Value::Bool(done.data_created));
    facts.insert("root_anchors".into(), live.facts(&done.manifest)?);
    Ok(facts)
}

#[cfg(unix)]
fn check_cleanup_anchors(done: &Installation) -> Result<(), ()> {
    check_one_anchor(
        &done.root_fd,
        None,
        done.root.as_os_str(),
        &done.root_identity,
    )?;
    if let (Some(data_fd), Some(data_id)) = (&done.data_fd, &done.data_identity) {
        check_one_anchor(data_fd, Some(&done.root_fd), OsStr::new(DATA_DIR), data_id)?;
    }
    if let (Some(m_fd), Some(data_fd), Some(m_id)) = (&done.m_fd, &done.data_fd, &done.m_identity) {
        check_one_anchor(m_fd, Some(data_fd), OsStr::new(&done.manifest), m_id)?;
    }
    Ok(())
}

#[cfg(unix)]
fn check_one_anchor(
    fd: &OwnedFd,
    parent: Option<&OwnedFd>,
    name: &OsStr,
    expected: &PosixIdentity,
) -> Result<(), ()> {
    let held = fstat_fd(fd)?;
    let named = stat_at(parent, name)?;
    if !is_dir(named.st_mode)
        || (held.st_dev, held.st_ino) != (named.st_dev, named.st_ino)
        || PosixIdentity::from_stat(&held).anchor_stamp() != expected.anchor_stamp()
    {
        return Err(());
    }
    Ok(())
}

#[cfg(unix)]
fn check_leaves(done: &Installation) -> Result<(), ()> {
    let m_fd = done.m_fd.as_ref().ok_or(())?;
    let data_fd = done.data_fd.as_ref().ok_or(())?;
    let m_identity = done.m_identity.as_ref().ok_or(())?;
    let current = PosixIdentity::from_stat(&fstat_fd(m_fd)?);
    if (current.dev, current.ino) != (m_identity.dev, m_identity.ino) {
        return Err(());
    }
    let named = stat_at(Some(data_fd), OsStr::new(&done.manifest))?;
    let named_id = PosixIdentity::from_stat(&named);
    if (named_id.dev, named_id.ino) != (current.dev, current.ino) {
        return Err(());
    }
    let entries = list_dir_fd(m_fd)?;
    let mut names = BTreeSet::new();
    for entry in entries {
        let name = String::from_utf8(entry).map_err(|_| ())?;
        names.insert(name);
    }
    let expected_names: BTreeSet<String> = done.leaves.keys().cloned().collect();
    if names != expected_names {
        return Err(());
    }
    for (name, expected) in &done.leaves {
        let info = stat_at(Some(m_fd), OsStr::new(name))?;
        let id = PosixIdentity::from_stat(&info);
        if !is_reg(info.st_mode)
            || (id.dev, id.ino) != (expected.identity.dev, expected.identity.ino)
            || id.nlink != 1
            || id.size != expected.identity.size
            || id.mode != expected.identity.mode
            || id.uid != expected.identity.uid
            || id.gid != expected.identity.gid
        {
            return Err(());
        }
        let leaf = read_leaf_at(m_fd, name, expected.identity.size)?;
        if leaf.sha256 != expected.sha256 || leaf.identity != expected.identity {
            return Err(());
        }
    }
    Ok(())
}

#[cfg(unix)]
struct LiveRoot {
    path: PathBuf,
    parts: Vec<std::ffi::OsString>,
    handles: Vec<OwnedFd>,
    identities: Vec<PosixIdentity>,
}

#[cfg(unix)]
impl LiveRoot {
    fn open(root: &Path) -> Result<Self, ()> {
        let path = trusted_root(root)?;
        let mut parts = Vec::new();
        for component in path.components() {
            match component {
                Component::RootDir => parts.push(OsStr::new("/").to_owned()),
                Component::Normal(name) => parts.push(name.to_owned()),
                _ => return Err(()),
            }
        }
        if parts.is_empty() {
            return Err(());
        }
        let mut handles = Vec::with_capacity(parts.len());
        let mut identities = Vec::with_capacity(parts.len());
        let root_fd = open_dir_at(None, &parts[0])?;
        identities.push(PosixIdentity::from_stat(&fstat_fd(&root_fd)?));
        handles.push(root_fd);
        for part in &parts[1..] {
            let child = open_dir_at(handles.last(), part)?;
            identities.push(PosixIdentity::from_stat(&fstat_fd(&child)?));
            handles.push(child);
        }
        Ok(Self {
            path,
            parts,
            handles,
            identities,
        })
    }

    fn holds(&self) -> bool {
        self.handles
            .iter()
            .zip(&self.identities)
            .all(|(fd, expected)| {
                fstat_fd(fd)
                    .map(|st| {
                        PosixIdentity::from_stat(&st).anchor_stamp() == expected.anchor_stamp()
                    })
                    .unwrap_or(false)
            })
    }

    fn current(&self) -> bool {
        if !self.holds() {
            return false;
        }
        for (index, part) in self.parts.iter().enumerate() {
            let parent = if index == 0 {
                None
            } else {
                Some(&self.handles[index - 1])
            };
            let Ok(named) = stat_at(parent, part) else {
                return false;
            };
            if !is_dir(named.st_mode)
                || PosixIdentity::from_stat(&named).anchor_stamp()
                    != self.identities[index].anchor_stamp()
            {
                return false;
            }
        }
        true
    }

    fn root_identity(&self) -> &PosixIdentity {
        self.identities.last().expect("non-empty root identities")
    }

    fn facts(&self, nonce: &str) -> Result<Value, ()> {
        let stamps: Vec<Value> = self
            .identities
            .iter()
            .map(PosixIdentity::anchor_stamp)
            .collect();
        let path_digest = label_digest(
            "oah-live-role-path",
            nonce,
            self.path.as_os_str().as_bytes(),
        )?;
        let anchor_digest = label_digest(
            "oah-live-role-anchors",
            nonce,
            &canonical_bytes(Value::Array(stamps)),
        )?;
        Ok(serde_json::json!({
            "version": 1,
            "profile": "posix-no-link-handles-v1",
            "roots": [{
                "roles": ["retained-root"],
                "path_digest": path_digest,
                "anchor_digest": anchor_digest,
            }],
        }))
    }
}

#[cfg(unix)]
fn trusted_root(root: &Path) -> Result<PathBuf, ()> {
    if !root.is_absolute()
        || root.as_os_str().as_bytes().len() > 1024
        || root.components().count() > 64
        || root.components().any(|c| c == Component::ParentDir)
    {
        return Err(());
    }
    let resolved = fs::canonicalize(root).map_err(|_| ())?;
    if resolved.as_os_str().as_bytes().len() > 1024 || resolved.components().count() > 64 {
        return Err(());
    }
    Ok(resolved)
}

#[cfg(unix)]
fn open_root(root: &Path) -> Result<(OwnedFd, PosixIdentity, PathBuf), ()> {
    let resolved = trusted_root(root)?;
    let mut parts = resolved.components();
    let Some(Component::RootDir) = parts.next() else {
        return Err(());
    };
    let mut held = open_dir_at(None, OsStr::new("/"))?;
    for part in parts {
        let Component::Normal(name) = part else {
            return Err(());
        };
        held = open_dir_at(Some(&held), name)?;
    }
    let held_st = fstat_fd(&held)?;
    let named_st = stat_at(None, resolved.as_os_str())?;
    if (held_st.st_dev, held_st.st_ino) != (named_st.st_dev, named_st.st_ino) {
        return Err(());
    }
    Ok((held, PosixIdentity::from_stat(&held_st), resolved))
}

#[cfg(unix)]
fn read_leaf_at(dir: &OwnedFd, name: &str, limit: u64) -> Result<LeafIdentity, ()> {
    let info = stat_at(Some(dir), OsStr::new(name))?;
    if !is_reg(info.st_mode)
        || {
            #[allow(clippy::unnecessary_cast)]
            let nlink = info.st_nlink as u64;
            nlink != 1
        }
        || info.st_size < 0
        || info.st_size as u64 > limit
    {
        return Err(());
    }
    let c_name = cstring(OsStr::new(name))?;
    // SAFETY: dir is a valid open directory fd and c_name is NUL-terminated.
    let raw_fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            c_name.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW,
        )
    };
    if raw_fd < 0 {
        return Err(());
    }
    // SAFETY: raw_fd is a freshly opened valid descriptor.
    let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };
    let opened = fstat_fd(&fd)?;
    if (info.st_dev, info.st_ino) != (opened.st_dev, opened.st_ino) {
        return Err(());
    }
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut count: u64 = 0;
    loop {
        // SAFETY: fd is valid and buf is a writable slice.
        let n = unsafe { libc::read(fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
        if n < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(());
        }
        if n == 0 {
            break;
        }
        let n = n as usize;
        count = count.checked_add(n as u64).ok_or(())?;
        if count > limit {
            return Err(());
        }
        hasher.update(&buf[..n]);
    }
    let after = fstat_fd(&fd)?;
    let named = stat_at(Some(dir), OsStr::new(name))?;
    if count != info.st_size as u64
        || stat_stamp(&info) != stat_stamp(&after)
        || stat_stamp(&info) != stat_stamp(&named)
    {
        return Err(());
    }
    let digest = format!("sha256:{}", hex_lower(&hasher.finalize()));
    Ok(LeafIdentity {
        identity: PosixIdentity::from_stat(&info),
        sha256: digest,
    })
}

#[cfg(unix)]
#[allow(clippy::unnecessary_cast)]
fn stat_stamp(st: &libc::stat) -> (u64, u64, u32, u32, u32, u64, i64, i64, i64, i64, i64) {
    (
        st.st_dev as u64,
        st.st_ino as u64,
        st.st_mode as u32,
        st.st_uid,
        st.st_gid,
        st.st_nlink as u64,
        st.st_size,
        st.st_mtime,
        st.st_mtime_nsec,
        st.st_ctime,
        st.st_ctime_nsec,
    )
}

#[cfg(unix)]
fn open_dir_at(parent: Option<&OwnedFd>, name: &OsStr) -> Result<OwnedFd, ()> {
    let c_name = cstring(name)?;
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW;
    // SAFETY: parent (when Some) is a valid open directory fd and c_name is NUL-terminated.
    let raw = unsafe {
        match parent {
            Some(dir) => libc::openat(dir.as_raw_fd(), c_name.as_ptr(), flags),
            None => libc::open(c_name.as_ptr(), flags),
        }
    };
    if raw < 0 {
        return Err(());
    }
    // SAFETY: raw is a freshly opened valid descriptor.
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    if !is_dir(fstat_fd(&fd)?.st_mode) {
        return Err(());
    }
    Ok(fd)
}

#[cfg(unix)]
fn fstat_fd(fd: &OwnedFd) -> Result<libc::stat, ()> {
    let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: fd is valid and st is writable.
    if unsafe { libc::fstat(fd.as_raw_fd(), st.as_mut_ptr()) } != 0 {
        return Err(());
    }
    // SAFETY: fstat initialized st on success.
    Ok(unsafe { st.assume_init() })
}

#[cfg(unix)]
fn stat_at(parent: Option<&OwnedFd>, name: &OsStr) -> Result<libc::stat, ()> {
    let c_name = cstring(name)?;
    let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: parent (when Some) is valid, c_name is NUL-terminated, st is writable.
    let rc = unsafe {
        match parent {
            Some(dir) => libc::fstatat(
                dir.as_raw_fd(),
                c_name.as_ptr(),
                st.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            ),
            None => libc::lstat(c_name.as_ptr(), st.as_mut_ptr()),
        }
    };
    if rc != 0 {
        return Err(());
    }
    // SAFETY: fstatat/lstat initialized st on success.
    Ok(unsafe { st.assume_init() })
}

#[cfg(unix)]
fn exists_at(dir: &OwnedFd, name: &str) -> bool {
    stat_at(Some(dir), OsStr::new(name)).is_ok()
}

#[cfg(unix)]
fn list_dir_fd(dir: &OwnedFd) -> Result<Vec<Vec<u8>>, ()> {
    // SAFETY: dir is a valid open directory fd.
    let dup = unsafe { libc::dup(dir.as_raw_fd()) };
    if dup < 0 {
        return Err(());
    }
    // SAFETY: dup is an owned directory descriptor; fdopendir takes ownership on success.
    let handle = unsafe { libc::fdopendir(dup) };
    if handle.is_null() {
        // SAFETY: fdopendir failed, so we still own dup.
        unsafe { libc::close(dup) };
        return Err(());
    }
    // SAFETY: handle is a valid DIR* opened above.
    unsafe { libc::rewinddir(handle) };
    let mut entries = Vec::new();
    let mut result = Ok(());
    loop {
        set_errno_zero();
        // SAFETY: handle is valid and exclusive to this function.
        let entry = unsafe { libc::readdir(handle) };
        if entry.is_null() {
            if std::io::Error::last_os_error().raw_os_error().unwrap_or(0) != 0 {
                result = Err(());
            }
            break;
        }
        // SAFETY: d_name is a NUL-terminated C string inside the returned dirent.
        let bytes = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) }.to_bytes();
        if bytes != b"." && bytes != b".." {
            entries.push(bytes.to_vec());
        }
    }
    // SAFETY: handle is closed exactly once.
    unsafe { libc::closedir(handle) };
    result.map(|()| entries)
}

#[cfg(unix)]
fn set_errno_zero() {
    #[cfg(target_os = "macos")]
    // SAFETY: thread-local errno pointer.
    unsafe {
        *libc::__error() = 0;
    }
    #[cfg(target_os = "linux")]
    // SAFETY: thread-local errno pointer.
    unsafe {
        *libc::__errno_location() = 0;
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        // Best-effort for other Unix platforms without direct errno setter.
    }
}

#[cfg(unix)]
fn cstring(value: &OsStr) -> Result<CString, ()> {
    CString::new(value.as_bytes()).map_err(|_| ())
}

#[cfg(unix)]
fn is_dir(mode: libc::mode_t) -> bool {
    (mode & libc::S_IFMT) == libc::S_IFDIR
}

#[cfg(unix)]
fn is_reg(mode: libc::mode_t) -> bool {
    (mode & libc::S_IFMT) == libc::S_IFREG
}

#[cfg(unix)]
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|v| v != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

#[cfg(unix)]
fn canonical_bytes(mut value: Value) -> Vec<u8> {
    value.sort_all_objects();
    serde_json::to_vec(&value).expect("JSON value")
}

#[cfg(unix)]
fn canonical_digest(value: Value) -> String {
    format!(
        "sha256:{}",
        Fingerprint::of(&canonical_bytes(value)).to_hex()
    )
}

#[cfg(unix)]
fn label_digest(label: &str, nonce: &str, data: &[u8]) -> Result<String, ()> {
    let nonce_bytes = decode_hex(nonce)?;
    let mut hasher = Sha256::new();
    hasher.update(label.as_bytes());
    hasher.update([0u8]);
    hasher.update(&nonce_bytes);
    hasher.update(data);
    Ok(format!("sha256:{}", hex_lower(&hasher.finalize())))
}

#[cfg(unix)]
fn decode_hex(text: &str) -> Result<Vec<u8>, ()> {
    if !text.len().is_multiple_of(2) {
        return Err(());
    }
    let nibble = |byte: u8| match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(()),
    };
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.as_chunks::<2>().0 {
        out.push((nibble(pair[0])? << 4) | nibble(pair[1])?);
    }
    Ok(out)
}

#[cfg(unix)]
fn hex_lower(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(out, "{byte:02x}").expect("write hex");
    }
    out
}
