from .design_carry_oracle import TASK


ORDERED_OPTION_CASES = (
    ("inline-path", [TASK, "--evidence-plan=some path"], 1, "OAH_LEASE_NOT_FOUND"),
    ("abbreviated-inline-path", [TASK, "--evid=some path"], 1, "OAH_LEASE_NOT_FOUND"),
    ("short-help-space-tail", ["-h x"], 0, "usage: oah design task"),
    ("short-help-unknown-tail", ["-hx y"], 0, "usage: oah design task"),
    ("short-help-explicit-tail", ["-hh-=a b"], 2, "ignored explicit argument '-=a b'"),
    ("short-help-equals", ["-h=a b"], 2, "ignored explicit argument 'a b'"),
    ("inline-flag-value", [TASK, "--js=a b"], 2, "argument --json: ignored explicit argument 'a b'"),
    ("inline-invalid-int", [TASK, "--offset=1 2"], 2, "invalid int value: '1 2'"),
    ("inline-invalid-choice", [TASK, "--settle=a b"], 2, "invalid choice: 'a b'"),
    ("option-lookahead", [TASK, "--evidence-plan", "--json=a b"], 2, "expected one argument"),
    ("abbreviated-option-lookahead", [TASK, "--evidence-plan", "--js=a b"], 2, "expected one argument"),
    ("ambiguous-inline", [TASK, "--re=a b"], 2, "could match --retain, --restore-gate-history"),
    ("ambiguous-lookahead", [TASK, "--evidence-plan", "--re=a b"], 2, "expected one argument"),
    ("single-dash-inline", ["-=x"], 2, "ambiguous option: -=x could match -h, --help"),
    ("single-dash-inline-space", ["-=a b"], 2, "ambiguous option: -=a b could match -h, --help"),
    (
        "single-dash-inline-lookahead",
        [TASK, "--evidence-plan", "-=a b"],
        2,
        "argument --evidence-plan: expected one argument",
    ),
    ("unknown-space-task", ["--js on"], 1, "OAH_TASK_INVALID"),
    ("unknown-space-lookahead", [TASK, "--evidence-plan", "--json x"], 1, "OAH_LEASE_NOT_FOUND"),
    ("separator-before-inline-option", ["--", "--json=a b"], 1, "OAH_TASK_INVALID"),
    ("separator-lookahead", [TASK, "--evidence-plan", "--", "--json=a b"], 2, "expected one argument"),
)
