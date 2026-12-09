mod os;

use crate::paths::Env;

pub(super) const FORWARDED_ENV: [&str; 6] = [
    "ORCA_TERMINAL_HANDLE",
    "ORCA_AGENT_SESSION_ID",
    "TERM_PROGRAM",
    "CI",
    "GITHUB_ACTIONS",
    "OAH_UNATTENDED",
];

pub fn interactive(env: &Env) -> bool {
    eligible(env, os::AgentParent::Required)
}

pub fn interactive_setup(env: &Env) -> bool {
    eligible(env, os::AgentParent::Allowed)
}

pub(super) fn interactive_owner(env: &Env) -> bool {
    use std::io::IsTerminal;
    std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal()
        && eligible(env, os::AgentParent::Absent)
}

fn eligible(env: &Env, expected: os::AgentParent) -> bool {
    cfg!(any(target_os = "macos", windows))
        && allows_local_terminal(env)
        && os::terminal_host(env, expected) == Some(os::Host::Desktop)
}

fn allows_local_terminal(env: &Env) -> bool {
    !env.vars().any(|(name, value)| {
        let key = name.to_string_lossy().to_ascii_uppercase();
        !value.is_empty()
            && (key.starts_with("MAH_ORCA_")
                || key.starts_with("ORCA_")
                || matches!(key.as_str(), "CI" | "GITHUB_ACTIONS" | "OAH_UNATTENDED")
                || (key == "TERM_PROGRAM" && value.eq_ignore_ascii_case("orca")))
    })
}

#[cfg(test)]
mod tests {
    use super::allows_local_terminal;
    use crate::paths::Env;

    #[test]
    fn unattended_markers_refuse_even_a_supported_desktop_host() {
        let env = Env::new(std::env::temp_dir()).unwrap();
        assert!(allows_local_terminal(&env));
        for (key, value) in [
            ("ORCA_TERMINAL_HANDLE", "term_fixture"),
            ("ORCA_AGENT_SESSION_ID", "fixture"),
            ("ORCA_AUTOMATION_RUN_ID", "fixture"),
            ("MAH_ORCA_FIXTURE", "1"),
            ("TERM_PROGRAM", "Orca"),
            ("CI", "true"),
            ("OAH_UNATTENDED", "true"),
        ] {
            assert!(!allows_local_terminal(&env.clone().with(key, value)));
        }
        assert!(allows_local_terminal(
            &env.with("TERM_PROGRAM", "Apple_Terminal")
        ));
    }
}
