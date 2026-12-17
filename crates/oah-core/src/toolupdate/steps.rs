use super::{
    Component,
    probes::{self, Cli, Tool},
    verdict::{self, ComponentEvidence, ComponentKind, Evidence, EvidenceState},
};
use crate::paths::Env;
use crate::review::json::spaced;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

const MARKETPLACES: &str = "claude-marketplaces";
const PLUGINS: &str = "claude-plugins";
const PLUGIN: &[&str] = &["plugin"];
const PLUGIN_LIST: &[&str] = &["plugin", "list"];
const PLUGIN_UPDATE: &[&str] = &["plugin", "update"];
const MARKETPLACE: &[&str] = &["plugin", "marketplace"];

pub struct Context<'a> {
    env: &'a Env,
    home: &'a Path,
    checked_at: &'a str,
    claude: Cli<'a>,
    codex: Cli<'a>,
}

impl<'a> Context<'a> {
    pub fn new(
        env: &'a Env,
        home: &'a Path,
        workdir: &'a Path,
        checked_at: &'a str,
        timeout: Duration,
    ) -> Self {
        Self {
            env,
            home,
            checked_at,
            claude: Cli::resolve(Tool::Claude, env, workdir, timeout),
            codex: Cli::resolve(Tool::Codex, env, workdir, timeout),
        }
    }

    pub fn missing(&self, name: &str) -> Component {
        entry(
            name,
            self.checked_at,
            evidence(
                ComponentKind::Cli,
                "oah update",
                &Evidence::unknown(
                    "this step recorded no result; run oah update to check it again",
                    false,
                ),
                "",
            ),
        )
    }

    pub fn cli_update(&mut self, tool: Tool) -> Component {
        let cli = match tool {
            Tool::Claude => &mut self.claude,
            Tool::Codex => &mut self.codex,
        };
        entry(tool.name(), self.checked_at, cli_update(cli, tool))
    }

    pub fn claude_marketplaces(&mut self) -> Component {
        entry(
            MARKETPLACES,
            self.checked_at,
            marketplaces(&mut self.claude, self.env, self.home),
        )
    }

    pub fn claude_plugins(&mut self) -> Vec<Component> {
        plugins(&mut self.claude, self.checked_at)
    }
}

fn evidence(
    kind: ComponentKind,
    command: impl Into<String>,
    cli: &Evidence,
    unsupported_step: impl Into<String>,
) -> ComponentEvidence {
    ComponentEvidence {
        kind,
        command: command.into(),
        cli: cli.clone(),
        help: None,
        before: None,
        after: None,
        update: None,
        inventory: None,
        attempted: false,
        unsupported_step: unsupported_step.into(),
    }
}

fn entry(name: &str, checked_at: &str, evidence: ComponentEvidence) -> Component {
    let verdict::Decision {
        status, next_step, ..
    } = verdict::decide(&evidence);
    let version = |item: Option<Evidence>| {
        item.filter(|value| value.state == EvidenceState::Confirmed)
            .and_then(|item| item.value)
    };
    let before = version(evidence.before);
    let after = version(evidence.after);
    Component {
        name: name.into(),
        status,
        before,
        settled_version: if matches!(status, verdict::UPDATED | verdict::CURRENT) {
            after.clone()
        } else {
            None
        },
        after,
        checked_at: checked_at.into(),
        next_step,
    }
}

fn cli_update(cli: &mut Cli<'_>, tool: Tool) -> ComponentEvidence {
    let command = format!("{} update", tool.name());
    let mut item = evidence(
        ComponentKind::Cli,
        &command,
        cli.resolution(),
        format!(
            "this {} has no `{command}`; update it the way you installed it",
            tool.label()
        ),
    );
    if item.cli.state != EvidenceState::Confirmed {
        return item;
    }
    let before = cli.version();
    if before.timed_out {
        item.before = Some(before);
        return item;
    }
    let help = cli.lists(&[], "update");
    let supported = help.state == EvidenceState::Confirmed;
    item.help = Some(help);
    if !supported {
        item.before = Some(before);
        return item;
    }
    let ran = cli.run(&["update"]);
    let after = cli.version();
    item.attempted = true;
    item.update = Some(probes::update_evidence(
        &ran,
        &before,
        &after,
        tool.said_current(&ran.text()),
        false,
    ));
    item.before = Some(before);
    item.after = Some(after);
    item
}

fn require<'a>(
    cli: &mut Cli<'_>,
    item: &mut ComponentEvidence,
    checks: impl IntoIterator<Item = (&'a [&'a str], Option<&'a str>)>,
) -> bool {
    let help = checks
        .into_iter()
        .map(|(path, flag)| match flag {
            Some(flag) => cli.has_flag(path, flag),
            None => {
                let (name, parent) = path.split_last().expect("nonempty command");
                cli.lists(parent, name)
            }
        })
        .find(|result| result.state != EvidenceState::Confirmed)
        .unwrap_or_else(|| Evidence::confirmed("true"));
    let supported = help.state == EvidenceState::Confirmed;
    item.help = Some(help);
    supported
}

fn marketplaces(cli: &mut Cli<'_>, env: &Env, home: &Path) -> ComponentEvidence {
    let mut item = evidence(
        ComponentKind::Marketplace,
        "claude plugin marketplace update",
        cli.resolution(),
        "this Claude Code has no `claude plugin marketplace update`; refresh them in Claude Code",
    );
    let commands: [&[&str]; 3] = [PLUGIN, MARKETPLACE, &["plugin", "marketplace", "update"]];
    if item.cli.state != EvidenceState::Confirmed
        || !require(
            cli,
            &mut item,
            commands.into_iter().map(|command| (command, None)),
        )
    {
        return item;
    }
    let revision = || {
        probes::claude_marketplace_version(env, home).map_or_else(
            || Evidence::unknown("marketplace revision is unreadable", false),
            Evidence::confirmed,
        )
    };
    let before = revision();
    let ran = cli.run(&["plugin", "marketplace", "update"]);
    let after = revision();
    item.attempted = true;
    item.update = Some(probes::update_evidence(
        &ran,
        &before,
        &after,
        probes::marketplaces_said_current(&ran.text()),
        false,
    ));
    item.before = Some(before);
    item.after = Some(after);
    item
}

type Inventory = BTreeMap<String, String>;

fn inventory(cli: &Cli<'_>) -> Result<Inventory, Evidence> {
    let ran = cli.run(&["plugin", "list", "--json"]);
    if let Some(problem) = probes::read_problem(&ran, "plugin inventory version check") {
        return Err(problem);
    }
    probes::user_plugins(&ran.stdout)
        .and_then(|entries| {
            entries
                .into_iter()
                .map(|(id, version)| Some((id, version?)))
                .collect()
        })
        .ok_or_else(|| {
            Evidence::unknown(
                "plugin inventory is unreadable; run claude plugin list yourself",
                false,
            )
        })
}

fn inventory_digest(inventory: &Inventory) -> Evidence {
    Evidence::confirmed(probes::digest(&spaced(&json!(inventory))))
}

fn plugins(cli: &mut Cli<'_>, checked_at: &str) -> Vec<Component> {
    let mut group = evidence(
        ComponentKind::Plugins,
        "claude plugin list",
        cli.resolution(),
        "this Claude Code cannot update plugins with --json and --scope; update them in Claude Code with /plugin",
    );
    let fixed = |group| vec![entry(PLUGINS, checked_at, group)];
    let commands: [&[&str]; 3] = [PLUGIN, PLUGIN_LIST, PLUGIN_UPDATE];
    let flags = [
        (PLUGIN_LIST, "--json"),
        (PLUGIN_UPDATE, "--json"),
        (PLUGIN_UPDATE, "--scope"),
    ];
    if group.cli.state != EvidenceState::Confirmed {
        return fixed(group);
    }
    let checks = commands
        .into_iter()
        .map(|command| (command, None))
        .chain(flags.into_iter().map(|(path, flag)| (path, Some(flag))));
    if !require(cli, &mut group, checks) {
        return fixed(group);
    }
    let before = match inventory(cli) {
        Ok(inventory) if !inventory.is_empty() => inventory,
        result => {
            let problem = result
                .err()
                .unwrap_or_else(|| Evidence::absent("no Claude Code plugins installed"));
            group.before = Some(problem.clone());
            group.inventory = Some(problem);
            return fixed(group);
        }
    };
    group.before = Some(inventory_digest(&before));
    let runs = before
        .keys()
        .map(|id| cli.run(&["plugin", "update", id, "--scope", "user", "--json"]))
        .collect::<Vec<_>>();
    let after = inventory(cli);
    let membership = match &after {
        Ok(after) if before.keys().eq(after.keys()) => Evidence::confirmed("true"),
        Ok(_) => Evidence::unknown(
            "plugin inventory changed membership; run claude plugin list yourself",
            false,
        ),
        Err(problem) => problem.clone(),
    };
    group.after = Some(after.as_ref().map_or_else(Clone::clone, inventory_digest));
    group.inventory = Some(membership.clone());
    group.attempted = true;
    let mut components = Vec::with_capacity(before.len() + 1);
    let mut updates = Vec::with_capacity(before.len());
    for ((id, old), ran) in before.iter().zip(runs) {
        let result = if ran.clean() {
            probes::plugin_result(&ran.stdout).unwrap_or(Value::Null)
        } else {
            Value::Null
        };
        let old = Evidence::confirmed(old);
        let new = match &after {
            Ok(after) => after.get(id).map_or_else(
                || Evidence::unknown("plugin version is absent after the update", false),
                Evidence::confirmed,
            ),
            Err(problem) => problem.clone(),
        };
        let update = probes::update_evidence(
            &ran,
            &old,
            &new,
            probes::plugin_said_current(&result),
            probes::plugin_needs_confirmation(&result, &ran.text()),
        );
        let item = ComponentEvidence {
            kind: ComponentKind::Plugin,
            command: format!("claude plugin update {id}"),
            cli: group.cli.clone(),
            help: group.help.clone(),
            before: Some(old),
            after: Some(new),
            update: Some(update.clone()),
            inventory: Some(membership.clone()),
            attempted: true,
            unsupported_step: String::new(),
        };
        updates.push(update);
        components.push(entry(&format!("claude-plugin:{id}"), checked_at, item));
    }
    let has_value = |update: &Evidence, value| update.value.as_deref() == Some(value);
    let confirmation = updates
        .iter()
        .position(|update| has_value(update, verdict::CONFIRMATION));
    let target = updates
        .iter()
        .position(|update| update.timed_out)
        .or_else(|| {
            updates
                .iter()
                .position(|update| update.state == EvidenceState::Unknown)
        })
        .or(confirmation)
        .unwrap_or(0);
    let target = before.keys().nth(target).expect("nonempty inventory");
    let answer = if confirmation.is_some() {
        verdict::CONFIRMATION
    } else if updates
        .iter()
        .any(|update| has_value(update, probes::CHANGED))
    {
        probes::CHANGED
    } else {
        verdict::UP_TO_DATE
    };
    group.command = format!("claude plugin update {target}");
    group.update = Some(verdict::combine(&updates, answer));
    components.push(entry(PLUGINS, checked_at, group));
    components
}
