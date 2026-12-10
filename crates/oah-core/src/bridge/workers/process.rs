use std::path::PathBuf;

pub(in crate::bridge) struct Process {
    pub(in crate::bridge) pid: u32,
    pub(in crate::bridge) image: PathBuf,
    pub(in crate::bridge) created: u64,
}

#[cfg(target_os = "macos")]
pub(in crate::bridge) fn identity(pid: u32) -> Option<Process> {
    let (_, created, image) = process_image(pid)?;
    Some(Process {
        pid,
        created,
        image,
    })
}

#[cfg(target_os = "macos")]
pub(in crate::bridge) fn executable_uuid(pid: u32) -> Option<[u8; 16]> {
    #[repr(C)]
    struct Identifier {
        uuid: [u8; 16],
        reserved: [u64; 5],
    }

    const PROC_PIDUNIQIDENTIFIERINFO: i32 = 17;
    let pid = i32::try_from(pid).ok()?;
    let mut info = Identifier {
        uuid: [0; 16],
        reserved: [0; 5],
    };
    let size = size_of::<Identifier>() as i32;
    // SAFETY: This Darwin flavor writes one 56-byte proc_uniqidentifierinfo.
    let bytes = unsafe {
        libc::proc_pidinfo(
            pid,
            PROC_PIDUNIQIDENTIFIERINFO,
            0,
            (&raw mut info).cast(),
            size,
        )
    };
    (bytes == size).then_some(info.uuid)
}

#[cfg(windows)]
pub(in crate::bridge) fn identity(pid: u32) -> Option<Process> {
    let (created, image) = process_image(pid)?;
    Some(Process {
        pid,
        created,
        image,
    })
}

#[cfg(not(any(target_os = "macos", windows)))]
pub(in crate::bridge) fn identity(_: u32) -> Option<Process> {
    None
}

#[cfg(target_os = "macos")]
pub(super) fn lineage() -> Vec<Process> {
    let mut pid = std::process::id();
    let mut child_started = u64::MAX;
    let mut result = Vec::new();
    for _ in 0..32 {
        let Some((parent, created, image)) = process_image(pid) else {
            break;
        };
        if parent == pid || created > child_started {
            break;
        }
        result.push(Process {
            pid,
            image,
            created,
        });
        child_started = created;
        pid = parent;
    }
    result
}

#[cfg(target_os = "macos")]
fn process_image(pid: u32) -> Option<(u32, u64, PathBuf)> {
    use std::ffi::OsStr;
    use std::mem::MaybeUninit;
    use std::os::unix::ffi::OsStrExt;

    let pid = i32::try_from(pid).ok()?;
    let mut info = MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    let size = size_of::<libc::proc_bsdinfo>() as i32;
    // SAFETY: The writable buffer is a proc_bsdinfo with exactly the size expected by this flavor.
    let bytes = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if bytes != size {
        return None;
    }
    // SAFETY: The successful full-size result initialized the proc_bsdinfo output.
    let info = unsafe { info.assume_init() };
    let mut image = [0_u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: The pointer and reported capacity refer to the same writable path buffer.
    let length = unsafe { libc::proc_pidpath(pid, image.as_mut_ptr().cast(), image.len() as u32) };
    if length <= 0 {
        return None;
    }
    let end = image.iter().position(|byte| *byte == 0)?;
    let created = info
        .pbi_start_tvsec
        .checked_mul(1_000_000)?
        .checked_add(info.pbi_start_tvusec)?;
    Some((
        info.pbi_ppid,
        created,
        PathBuf::from(OsStr::from_bytes(&image[..end])),
    ))
}

#[cfg(windows)]
pub(super) fn lineage() -> Vec<Process> {
    use std::collections::HashMap;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };

    // SAFETY: The snapshot takes scalar inputs. An invalid handle is checked before ownership.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Vec::new();
    }
    // SAFETY: The snapshot supplies a new owned handle, used only for enumeration.
    let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: Both API calls receive the live snapshot and an initialized writable entry.
    let mut present = unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) };
    let mut parents = HashMap::new();
    while present != 0 {
        parents.insert(entry.th32ProcessID, entry.th32ParentProcessID);
        // SAFETY: The snapshot and writable entry remain valid throughout the loop.
        present = unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) };
    }
    let mut pid = std::process::id();
    let mut child_started = u64::MAX;
    let mut result = Vec::new();
    for _ in 0..32 {
        let Some(parent) = parents.remove(&pid) else {
            break;
        };
        let Some((created, image)) = process_image(pid) else {
            break;
        };
        if created > child_started {
            break;
        }
        result.push(Process {
            pid,
            image,
            created,
        });
        child_started = created;
        pid = parent;
    }
    result
}

#[cfg(windows)]
fn process_image(pid: u32) -> Option<(u64, PathBuf)> {
    use std::ffi::OsString;
    use std::os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    };
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };

    // SAFETY: OpenProcess only receives scalar inputs. Null is its documented failure value.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }
    // SAFETY: The successful OpenProcess call transferred ownership of this handle.
    let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
    let [mut created, mut exited, mut kernel, mut user] = [FILETIME::default(); 4];
    let mut name = vec![0_u16; 32_768];
    let mut size = name.len() as u32;
    // SAFETY: The process handle is live and all output pointers refer to initialized storage.
    let got_times = unsafe {
        GetProcessTimes(
            handle.as_raw_handle(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    };
    // SAFETY: The writable UTF-16 buffer has the capacity supplied in size.
    let got_name = unsafe {
        QueryFullProcessImageNameW(handle.as_raw_handle(), 0, name.as_mut_ptr(), &mut size)
    };
    if got_times == 0 || got_name == 0 || exited.dwHighDateTime != 0 || exited.dwLowDateTime != 0 {
        return None;
    }
    let created = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
    let image = OsString::from_wide(name.get(..size as usize)?).into();
    Some((created, image))
}

#[cfg(not(any(target_os = "macos", windows)))]
pub(super) fn lineage() -> Vec<Process> {
    Vec::new()
}
