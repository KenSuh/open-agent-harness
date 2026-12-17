use std::ffi::{OsStr, OsString};
use std::io::{self, Write};
use std::mem::size_of_val;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::process::Command;
use std::ptr::null_mut;

use windows_sys::Win32::Security::{
    EqualSid, GetTokenInformation, PSID, SetTokenInformation, TOKEN_ACCESS_MASK,
    TOKEN_ADJUST_DEFAULT, TOKEN_INFORMATION_CLASS, TOKEN_OWNER, TOKEN_QUERY, TOKEN_USER,
    TokenOwner, TokenUser,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

const CHILD_TEST: &str = "OAH_WIKI_USER_OWNER_FIXTURE_TEST";

/// Production paths that create entries with the token's default owner need a
/// user-owned fixture token. Change only the process running this one test case.
pub(crate) fn ran_in_user_owned_child() -> bool {
    let thread = std::thread::current();
    let test = thread
        .name()
        .expect("libtest gives each fixture its test name");
    let args = [
        "--exact",
        test,
        "--include-ignored",
        "--test-threads=1",
        "--nocapture",
        "--format=terse",
    ];
    let child = std::env::var_os(CHILD_TEST).is_some_and(|name| {
        assert_eq!(name, OsStr::new(test));
        assert!(std::env::args_os().skip(1).eq(args.map(OsString::from)));
        true
    });

    let token = process_token(TOKEN_QUERY | if child { TOKEN_ADJUST_DEFAULT } else { 0 });
    let mut user_info = [0u64; 16];
    token_information(&token, TokenUser, &mut user_info);
    // SAFETY: the aligned buffer holds the successful TokenUser result and its SID.
    let user = unsafe { (*user_info.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    if child {
        if !default_owner_is(&token, user) {
            let owner = TOKEN_OWNER { Owner: user };
            // SAFETY: this token belongs to the exact-test child, and the SID and header are live.
            let ok = unsafe {
                SetTokenInformation(
                    token.as_raw_handle(),
                    TokenOwner,
                    (&raw const owner).cast(),
                    size_of_val(&owner) as u32,
                )
            };
            assert_ne!(
                ok,
                0,
                "SetTokenInformation(TokenOwner): {}",
                io::Error::last_os_error()
            );
        }
        assert!(default_owner_is(&token, user));
        eprintln!("Verified current-user default ownership for {test}");
        return false;
    }
    if default_owner_is(&token, user) {
        return false;
    }

    let output = Command::new(std::env::current_exe().unwrap())
        .args(args)
        .env(CHILD_TEST, test)
        .output()
        .unwrap();
    io::stdout().write_all(&output.stdout).unwrap();
    io::stderr().write_all(&output.stderr).unwrap();
    assert!(!default_owner_is(&token, user), "the parent token changed");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let token_checked = format!("Verified current-user default ownership for {test}");
    assert!(
        output.status.success()
            && stdout.lines().any(|line| line == "running 1 test")
            && stdout.lines().any(|line| {
                line.starts_with("test result: ok. 1 passed; 0 failed; 0 ignored;")
            })
            && stderr.lines().any(|line| line == token_checked),
        "isolated fixture {test} must run once and pass, status: {}",
        output.status
    );
    true
}

fn process_token(access: TOKEN_ACCESS_MASK) -> OwnedHandle {
    let mut raw = null_mut();
    // SAFETY: the process pseudo-handle is valid and raw is writable.
    let ok = unsafe { OpenProcessToken(GetCurrentProcess(), access, &mut raw) };
    assert_ne!(ok, 0, "OpenProcessToken: {}", io::Error::last_os_error());
    // SAFETY: successful OpenProcessToken returned a handle owned by the caller.
    unsafe { OwnedHandle::from_raw_handle(raw) }
}

fn token_information(token: &OwnedHandle, class: TOKEN_INFORMATION_CLASS, buffer: &mut [u64; 16]) {
    let mut returned = 0;
    // SAFETY: the token is live, and the aligned buffer is writable.
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            class,
            buffer.as_mut_ptr().cast(),
            size_of_val(buffer) as u32,
            &mut returned,
        )
    };
    assert_ne!(
        ok,
        0,
        "GetTokenInformation({class}): {}",
        io::Error::last_os_error()
    );
}

fn default_owner_is(token: &OwnedHandle, user: PSID) -> bool {
    let mut owner_info = [0u64; 16];
    token_information(token, TokenOwner, &mut owner_info);
    // SAFETY: this buffer holds the successful TokenOwner result and its SID.
    // The caller keeps the TokenUser result behind user live.
    unsafe { EqualSid((*owner_info.as_ptr().cast::<TOKEN_OWNER>()).Owner, user) != 0 }
}
