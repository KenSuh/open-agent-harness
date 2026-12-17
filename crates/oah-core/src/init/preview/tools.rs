use std::collections::BTreeSet;

use crate::{
    agents::{Requirement, catalog},
    init::render::{SignInFact, ToolFact},
    paths::Env,
    proc::resolve::{self, Resolution, Rule},
};

pub(in crate::init) fn plan(env: &Env, apps: &[String]) -> (Vec<ToolFact>, Vec<SignInFact>) {
    let platform = if cfg!(windows) { "win32" } else { "darwin" };
    let have = |name: &str| {
        !matches!(
            resolve::resolve(env, name, Rule::host()),
            Resolution::Missing
        )
    };
    let mut provided = BTreeSet::new();
    let mut steps = Vec::new();
    let mut sign_ins = Vec::new();
    for tool in catalog().into_iter().filter(|tool| {
        !matches!(tool.name, "python" | "unlazy")
            && (tool.requirement != Requirement::Optional
                || apps.iter().any(|app| app == tool.name))
    }) {
        if let Some(status) = tool.sign_in {
            sign_ins.push(SignInFact {
                name: tool.name.into(),
                check: format!("{} {}", tool.name, status.args.join(" ")),
                login: status.login.into(),
            });
        }
        if have(tool.name) {
            continue;
        }
        let (guide, note) = guide(tool, platform);
        let mut notes: Vec<_> = note.into_iter().collect();
        let needs = |text: &'static str| {
            let program = text
                .split_whitespace()
                .next()
                .expect("catalog has a command");
            if program == "irm" {
                "powershell"
            } else {
                program
            }
        };
        let chosen = guide
            .install
            .iter()
            .copied()
            .find(|&text| provided.contains(needs(text)) || have(needs(text)));
        if let Some(text) = chosen {
            if matches!(needs(text), "curl" | "powershell" | "scoop") {
                let host = text
                    .split_once("https://")
                    .and_then(|(_, url)| url.split('/').next())
                    .unwrap_or("the tool's site");
                notes.push(format!("This downloads the official install script from {host} and runs it. It may add its folder to your PATH."));
            }
            provided.insert(tool.name);
            if tool.name == "node" {
                provided.extend(["npm", "npx"]);
            }
        } else if !guide.install.is_empty() {
            let wanted: Vec<_> = guide
                .install
                .iter()
                .map(|text| needs(text))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            notes.push(format!("{} is not installed, so oah cannot run the command here. Install it from the official page instead.", wanted.join(" or ")));
        }
        steps.push(ToolFact {
            name: tool.name.into(),
            requirement: match tool.requirement {
                Requirement::Required => "required",
                Requirement::Recommended => "recommended",
                Requirement::Optional => "optional",
            }
            .into(),
            purpose: tool.purpose.into(),
            display: chosen.unwrap_or_default().into(),
            url: guide.url.into(),
            note: notes.join(" "),
            manual: chosen.is_none(),
        });
    }
    (steps, sign_ins)
}

fn guide(tool: crate::agents::Tool, platform: &str) -> (crate::agents::Guide, Option<String>) {
    let mut guide = tool.guide(platform);
    let note = match (tool.name, std::env::consts::OS) {
        ("git", os) if os != "windows" => {
            "xcode-select opens an install window; finish it, then run this setup again."
        }
        ("orca", "linux") => {
            guide.install = &[];
            guide.url = "https://www.onorca.dev/docs/install";
            "Install Orca from the official Linux page."
        }
        ("orca", "windows") => {
            "Without winget, use the official installer from the download page. Then turn on the orca command in Orca: Settings > General > Orca CLI."
        }
        ("orca", _) => {
            "Without Homebrew, download Orca from the official page. Then turn on the orca command in Orca: Settings > General > Orca CLI."
        }
        ("aside", "linux") => {
            guide.install = &[];
            guide.url = "https://docs.aside.com/help/developers";
            "Aside does not support Linux."
        }
        ("aside", "windows") => {
            guide.install = &[];
            "Download the official installer from the page below and run it. The aside command comes from Aside's CLI installer; python -m oah.setup.companions offers it."
        }
        ("aside", _) => {
            return (
                guide,
                Some(format!(
                    "The aside command itself comes from Aside's CLI installer: {} (https://docs.aside.com/help/developers). python -m oah.setup.companions offers it.",
                    super::companions::ASIDE_INSTALL
                )),
            );
        }
        _ => return (guide, None),
    };
    (guide, Some(note.into()))
}
