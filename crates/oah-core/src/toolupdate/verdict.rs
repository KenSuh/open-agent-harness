//! Pure tool-update evidence combination and component decisions.

pub const UPDATED: &str = "updated";
pub const CURRENT: &str = "current";
pub const UNVERIFIED: &str = "unverified";
pub const NEEDS_CONFIRMATION: &str = "needs-confirmation";
pub const UNSUPPORTED: &str = "unsupported";
pub const FAILED: &str = "failed";
pub const UP_TO_DATE: &str = "up-to-date";
pub const CONFIRMATION: &str = "confirmation-required";
pub const RESTART_NOTE: &str = "sessions already running keep the version and plugins they started with; restart them to use the new ones";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Evidence {
    pub state: EvidenceState,
    pub value: Option<String>,
    pub reason: String,
    pub timed_out: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EvidenceState {
    Confirmed,
    Absent,
    Unknown,
}

impl Evidence {
    pub fn confirmed(value: impl Into<String>) -> Self {
        Self {
            state: EvidenceState::Confirmed,
            value: Some(value.into()),
            reason: String::new(),
            timed_out: false,
        }
    }

    pub fn absent(reason: impl Into<String>) -> Self {
        Self {
            state: EvidenceState::Absent,
            value: None,
            reason: reason.into(),
            timed_out: false,
        }
    }

    pub fn unknown(reason: impl Into<String>, timed_out: bool) -> Self {
        Self {
            state: EvidenceState::Unknown,
            value: None,
            reason: reason.into(),
            timed_out,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ComponentKind {
    Cli,
    Marketplace,
    Plugin,
    Plugins,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComponentEvidence {
    pub kind: ComponentKind,
    pub command: String,
    pub cli: Evidence,
    pub help: Option<Evidence>,
    pub before: Option<Evidence>,
    pub after: Option<Evidence>,
    pub update: Option<Evidence>,
    pub inventory: Option<Evidence>,
    pub attempted: bool,
    pub unsupported_step: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Decision {
    pub status: &'static str,
    pub reason: String,
    pub next_step: String,
}

pub fn combine(items: &[Evidence], value: impl Into<String>) -> Evidence {
    let unknowns: Vec<_> = items
        .iter()
        .filter(|item| item.state == EvidenceState::Unknown)
        .collect();
    if !unknowns.is_empty() {
        return Evidence::unknown(
            join_reasons(&unknowns),
            unknowns.iter().any(|item| item.timed_out),
        );
    }
    let missing: Vec<_> = items
        .iter()
        .filter(|item| item.state == EvidenceState::Absent)
        .collect();
    if !missing.is_empty() {
        return Evidence::absent(join_reasons(&missing));
    }
    Evidence::confirmed(value)
}

fn join_reasons(items: &[&Evidence]) -> String {
    let reasons = items
        .iter()
        .map(|item| item.reason.as_str())
        .filter(|reason| !reason.is_empty())
        .fold(Vec::new(), |mut reasons, reason| {
            if !reasons.contains(&reason) {
                reasons.push(reason);
            }
            reasons
        });
    reasons.join("; ")
}

fn version(item: Option<&Evidence>) -> Option<&str> {
    item.filter(|item| item.state == EvidenceState::Confirmed)
        .and_then(|item| item.value.as_deref())
        .filter(|value| !value.trim().is_empty() && !value.contains('\u{fffd}'))
}

fn unknown_reason(items: &[&Evidence]) -> String {
    let mut reasons = Vec::new();
    for item in items {
        if !reasons.contains(&item.reason.as_str()) {
            reasons.push(item.reason.as_str());
        }
    }
    reasons.join("; ")
}

/// Choose the public records status, reason and next step without running commands.
pub fn decide(evidence: &ComponentEvidence) -> Decision {
    let fields = [
        Some(&evidence.cli),
        evidence.help.as_ref(),
        evidence.before.as_ref(),
        evidence.after.as_ref(),
        evidence.update.as_ref(),
        evidence.inventory.as_ref(),
    ];
    let unknowns: Vec<_> = fields
        .into_iter()
        .flatten()
        .filter(|item| item.state == EvidenceState::Unknown)
        .collect();
    let timeouts: Vec<_> = unknowns
        .iter()
        .copied()
        .filter(|item| item.timed_out)
        .collect();
    let check_command = |reason: String| Decision {
        status: FAILED,
        next_step: format!("{reason}; run {} yourself to check it", evidence.command),
        reason,
    };
    if !timeouts.is_empty() {
        if evidence.attempted {
            return check_command("timed out; the tool may be partly updated".into());
        }
        let reason = if evidence.help.as_ref().is_some_and(|item| item.timed_out) {
            evidence.help.as_ref().unwrap().reason.clone()
        } else if [evidence.before.as_ref(), evidence.after.as_ref()]
            .into_iter()
            .flatten()
            .any(|item| item.timed_out)
        {
            "version check timed out".into()
        } else {
            timeouts[0].reason.clone()
        };
        return check_command(reason);
    }
    if !unknowns.is_empty() {
        let reason = unknown_reason(&unknowns);
        let next_step = if evidence.cli.state == EvidenceState::Unknown {
            evidence.cli.reason.clone()
        } else if evidence
            .help
            .as_ref()
            .is_some_and(|item| item.state == EvidenceState::Unknown)
        {
            reason.clone()
        } else {
            format!(
                "run {} yourself and read what it says; {reason}",
                evidence.command
            )
        };
        return Decision {
            status: UNVERIFIED,
            reason,
            next_step,
        };
    }
    if evidence.cli.state == EvidenceState::Absent {
        let reason = fallback(&evidence.cli.reason, "the CLI is not installed");
        return Decision {
            status: UNSUPPORTED,
            reason: reason.clone(),
            next_step: reason,
        };
    }
    if evidence
        .help
        .as_ref()
        .is_some_and(|item| item.state == EvidenceState::Absent)
    {
        let item = evidence.help.as_ref().unwrap();
        let reason = fallback(&item.reason, "the command is absent from clean help");
        return Decision {
            status: UNSUPPORTED,
            reason,
            next_step: fallback(&evidence.unsupported_step, &item.reason),
        };
    }
    if evidence.kind == ComponentKind::Plugins
        && evidence
            .inventory
            .as_ref()
            .is_some_and(|item| item.state == EvidenceState::Absent)
    {
        let reason = fallback(
            &evidence.inventory.as_ref().unwrap().reason,
            "no Claude Code plugins installed",
        );
        return Decision {
            status: UNSUPPORTED,
            reason: reason.clone(),
            next_step: reason,
        };
    }
    let supported = evidence.cli.state == EvidenceState::Confirmed
        && evidence
            .help
            .as_ref()
            .is_some_and(|item| item.state == EvidenceState::Confirmed);
    let inventory_known = !matches!(
        evidence.kind,
        ComponentKind::Plugin | ComponentKind::Plugins
    ) || evidence
        .inventory
        .as_ref()
        .is_some_and(|item| item.state == EvidenceState::Confirmed);
    let before = version(evidence.before.as_ref());
    let after = version(evidence.after.as_ref());
    if supported
        && inventory_known
        && evidence
            .update
            .as_ref()
            .is_some_and(|item| item.state == EvidenceState::Confirmed)
    {
        let update = evidence.update.as_ref().unwrap().value.as_deref();
        let confirmation = matches!(
            evidence.kind,
            ComponentKind::Plugin | ComponentKind::Plugins
        ) && update == Some(CONFIRMATION);
        if evidence.kind == ComponentKind::Plugins && confirmation {
            return Decision {
                status: NEEDS_CONFIRMATION,
                reason: "a plugin's marketplace-declared command needs confirmation".into(),
                next_step: format!("run: {}", evidence.command),
            };
        }
        if before
            .zip(after)
            .is_some_and(|(before, after)| before != after)
        {
            return Decision {
                status: UPDATED,
                reason: "the installed version changed".into(),
                next_step: RESTART_NOTE.into(),
            };
        }
        if confirmation {
            return Decision {
                status: NEEDS_CONFIRMATION,
                reason: "the marketplace-declared command needs confirmation".into(),
                next_step: format!("run: {}", evidence.command),
            };
        }
        if before
            .zip(after)
            .is_some_and(|(before, after)| before == after)
            && update == Some(UP_TO_DATE)
        {
            return Decision {
                status: CURRENT,
                reason: "the readable version is unchanged and up to date".into(),
                next_step: String::new(),
            };
        }
    }
    let reason = "the evidence does not verify the installed result";
    Decision {
        status: UNVERIFIED,
        reason: reason.into(),
        next_step: format!("run {} yourself and read what it says", evidence.command),
    }
}

fn fallback<'a>(value: &'a str, default: &'a str) -> String {
    if value.is_empty() {
        default.into()
    } else {
        value.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn evidence(state: EvidenceState, reason: &str, timed_out: bool) -> Evidence {
        Evidence {
            state,
            value: None,
            reason: reason.into(),
            timed_out,
        }
    }

    fn case(kind: ComponentKind) -> ComponentEvidence {
        ComponentEvidence {
            kind,
            command: "claude plugin update demo@m".into(),
            cli: Evidence::confirmed("claude"),
            help: Some(Evidence::confirmed("true")),
            before: Some(Evidence::confirmed("1.0")),
            after: Some(Evidence::confirmed("1.0")),
            update: Some(Evidence::confirmed(UP_TO_DATE)),
            inventory: Some(Evidence::confirmed("demo@m")),
            attempted: true,
            unsupported_step: "install the supported CLI".into(),
        }
    }

    #[test]
    fn combines_unknown_timeout_absence_and_deduplicated_reasons() {
        let unknown = evidence(EvidenceState::Unknown, "not readable", false);
        let timed_out = evidence(EvidenceState::Unknown, "not readable", true);
        let absent = evidence(EvidenceState::Absent, "not installed", false);
        assert_eq!(
            combine(&[unknown.clone(), timed_out], "ok"),
            Evidence::unknown("not readable", true)
        );
        assert_eq!(combine(&[absent], "ok"), Evidence::absent("not installed"));
        assert_eq!(combine(&[], "ok"), Evidence::confirmed("ok"));
    }

    #[test]
    fn decides_precedence_and_records_vocabulary() {
        let mut value = case(ComponentKind::Cli);
        value.before = Some(evidence(EvidenceState::Unknown, "before timeout", true));
        value.cli = Evidence::absent("missing CLI");
        assert_eq!(decide(&value).status, FAILED);

        value = case(ComponentKind::Cli);
        value.cli = Evidence::absent("missing CLI");
        assert_eq!(
            decide(&value),
            Decision {
                status: UNSUPPORTED,
                reason: "missing CLI".into(),
                next_step: "missing CLI".into()
            }
        );

        value = case(ComponentKind::Cli);
        value.before = Some(Evidence::confirmed("1.0"));
        value.after = Some(Evidence::confirmed("2.0"));
        assert_eq!(
            decide(&value),
            Decision {
                status: UPDATED,
                reason: "the installed version changed".into(),
                next_step: RESTART_NOTE.into()
            }
        );

        value = case(ComponentKind::Plugin);
        value.update = Some(Evidence::confirmed(CONFIRMATION));
        assert_eq!(decide(&value).status, NEEDS_CONFIRMATION);

        value = case(ComponentKind::Plugins);
        value.inventory = Some(Evidence::absent("empty inventory"));
        assert_eq!(decide(&value).status, UNSUPPORTED);

        value = case(ComponentKind::Cli);
        assert_eq!(
            decide(&value),
            Decision {
                status: CURRENT,
                reason: "the readable version is unchanged and up to date".into(),
                next_step: String::new()
            }
        );
    }
}
