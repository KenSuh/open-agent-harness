use super::ledger::{GateState, Ledger, gate_state};
use super::tools::{ToolResult, ToolVerdict};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Met,
    Unmet,
    Handoff,
    Invalid,
}

impl Verdict {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Met => "met",
            Self::Unmet => "unmet",
            Self::Handoff => "handoff",
            Self::Invalid => "invalid",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerStatus {
    pub verdict: Verdict,
    pub structural_only: bool,
    pub states: Vec<(String, GateState)>,
    pub unmet: Vec<String>,
    pub abandoned: Vec<String>,
    pub errors: Vec<String>,
    pub detail: String,
    pub output: String,
}

pub fn structural_status(ledger: &Ledger) -> LedgerStatus {
    let mut status = LedgerStatus {
        verdict: Verdict::Invalid,
        structural_only: true,
        states: vec![],
        unmet: vec![],
        abandoned: vec![],
        errors: ledger.errors.clone(),
        detail: ledger
            .errors
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join("; "),
        output: String::new(),
    };
    if !status.errors.is_empty() {
        return status;
    }
    for gate in &ledger.gates {
        let state = gate_state(gate, &ledger.abandoned);
        status.states.push((gate.id.clone(), state));
        match state {
            GateState::Met => {}
            GateState::Abandoned => status.abandoned.push(gate.id.clone()),
            _ => status.unmet.push(gate.id.clone()),
        }
    }
    status.verdict = if !status.unmet.is_empty() {
        Verdict::Unmet
    } else if !status.abandoned.is_empty() {
        Verdict::Handoff
    } else {
        Verdict::Met
    };
    status
}

/// Combine the structural verdict with the authoritative read-only unlazy result.
/// A tool error or a disagreement cannot turn a ledger green.
pub fn with_unlazy(mut status: LedgerStatus, result: &ToolResult) -> LedgerStatus {
    if status.verdict == Verdict::Invalid {
        return status;
    }
    status.structural_only = false;
    status.output = [&result.stdout, &result.stderr]
        .into_iter()
        .filter(|part| !part.trim().is_empty())
        .map(|part| part.trim_end_matches('\n'))
        .collect::<Vec<_>>()
        .join("\n");
    let verdict = match result.verdict {
        ToolVerdict::Met => Verdict::Met,
        ToolVerdict::Unmet => Verdict::Unmet,
        ToolVerdict::Handoff => Verdict::Handoff,
        ToolVerdict::Error => {
            let detail = [result.stderr.trim(), result.stdout.trim()]
                .into_iter()
                .find(|message| !message.is_empty())
                .map_or_else(|| format!("exit {}", result.exit_label()), str::to_owned);
            status.errors = detail.lines().take(3).map(str::to_owned).collect();
            status.detail = format!("unlazy gate-check failed: {}", status.errors.join(" "));
            status.verdict = Verdict::Invalid;
            return status;
        }
    };
    if verdict != status.verdict {
        status.detail = format!(
            "unlazy says {} but the built-in parser says {}; they disagree, so oah treats the ledger as unmet. Update unlazy or oah.",
            verdict.as_str(),
            status.verdict.as_str()
        );
        status.verdict = Verdict::Unmet;
        if status.unmet.is_empty() {
            status.unmet = status.states.iter().map(|(id, _)| id.clone()).collect();
        }
    }
    status
}
