// 1.0 블록 본문: 실제 config 의 섹션 순서·배정·독립 규칙·스킬로 팀 작업 흐름 표와 문장을 블록 언어(en·ko)로 그린다.
//! The 1.0 body of the managed block (design §3.4, D-14, D-27). Rows follow `sections.order`; one independence
//! bullet per `independent_of` pair whose other section exists; the packet bullet only when `sections.plan.skills`
//! is not empty (the one section id named here, §3.4); `### Skills` only when a line follows it. The text is in the
//! block's language; section labels and skill names come from config in both languages.

use super::plan::{BlockBodies, Lang};
use crate::config::{AgentId, Effective};

/// The section id whose skills make it end with a work packet (§3.4, §6.2).
const PACKET_SECTION: &str = "plan";

const TASK_LOOP_EN: &str = "+### OAH task workflow

When the user asks you to work through OAH in a Git project, use the full OAH source CLI. Check `oah start --help` before editing. If it is unavailable, tell the user that the source CLI is required and link to the OAH installation guide.

1. Reuse the task's active lease or take one with `oah start --task <task> --agent <you> --scope <path> --gates .oah/tasks/<task>/GATES.md`. Include the task directory and any wiki paths you will write. Stop on a lease conflict.
2. Create a missing ledger with `oah gates new <task>` and replace its examples with checks for this task. Refresh the local map with `oah impact refresh`. Read the project's wiki index when it exists.
3. Verify the checks with `oah gates check <task>`. If it requests approval, show the checks and wait for the user's approval before adding `--approve`. Report failures and record verified evidence.
4. Record decisions and their sources in the wiki and run `oah wiki maintain --task <task>` when wiki notes changed. Refresh the map if inputs changed and run `oah finish --task <task> --agent <you> --summary <result>`. Report any work or verification still open.
";

const TASK_LOOP_KO: &str = "+### OAH 작업 절차

사용자가 Git 프로젝트에서 OAH로 작업을 요청하면 OAH 소스 CLI를 쓴다. 편집 전에 `oah start --help`로 확인한다. 사용할 수 없으면 소스 CLI가 필요하다고 알리고 OAH 설치 안내를 연결한다.

1. 이 작업의 기존 리스를 쓰거나 `oah start --task <task> --agent <you> --scope <path> --gates .oah/tasks/<task>/GATES.md`로 잡는다. 작업 폴더와 수정할 위키 경로도 범위에 넣는다. 리스가 겹치면 멈춘다.
2. 원장이 없으면 `oah gates new <task>`로 만들고 예시를 이번 작업의 검증 항목으로 바꾼다. `oah impact refresh`로 로컬 영향 지도를 맞춘다. 프로젝트 위키에 색인이 있으면 읽는다.
3. `oah gates check <task>`로 검증한다. 실행 승인이 필요하면 검사 명령을 보여 주고 사용자 승인 후에 `--approve`를 붙인다. 실패를 알리고 확인한 근거를 기록한다.
4. 결정과 출처를 위키에 남기고, 위키를 수정했다면 `oah wiki maintain --task <task>`를 실행한다. 입력이 바뀌면 지도를 새로 고친 뒤 `oah finish --task <task> --agent <you> --summary <result>`를 실행한다. 남은 작업이나 검증을 알린다.
";

/// An always-on project skill, as the project lock describes it (empty until `skills::lock` exists, D-14).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlwaysSkill {
    pub name: String,
    pub description: String,
    /// The skill's folder, project-relative with `/`.
    pub dir: String,
}

/// The skills the block names: always-on project skills and, per section, the names bound in config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillsForBlock {
    pub always: Vec<AlwaysSkill>,
    sections: Vec<(String, Vec<String>)>,
}

impl SkillsForBlock {
    /// Section names always come from `sections.<id>.skills`; `always` is the caller's lock-derived list.
    pub fn from_config(effective: &Effective, always: Vec<AlwaysSkill>) -> SkillsForBlock {
        let sections = effective
            .sections
            .iter()
            .map(|s| (s.id.clone(), s.skills.clone()))
            .collect();
        SkillsForBlock { always, sections }
    }

    /// The names bound to `section` (empty when none or unknown).
    pub fn section(&self, section: &str) -> &[String] {
        self.sections
            .iter()
            .find(|(id, _)| id == section)
            .map_or(&[], |(_, names)| names)
    }
}

/// The agent's product name, as the design's tables write it.
pub fn agent_name(agent: AgentId) -> &'static str {
    match agent {
        AgentId::Claude => "Claude Code",
        AgentId::Codex => "Codex",
        AgentId::Gemini => "Gemini CLI",
        AgentId::Copilot => "Copilot CLI",
        AgentId::Opencode => "OpenCode",
        AgentId::Antigravity => "Antigravity",
        AgentId::Cursor => "Cursor",
    }
}

struct Texts {
    heading: &'static str,
    header: &'static str,
    unassigned: &'static str,
    listed: &'static str,
    independent: fn(&str, &str) -> String,
    packet: fn(&str) -> String,
    skills: &'static str,
    always: &'static str,
}

const EN: Texts = Texts {
    heading: "## Team workflow (managed by OAH)",
    header: "| Section | Agent |",
    unassigned: "Not assigned",
    listed: "- Do the section your agent is listed for. If asked to do another section, say which agent is listed for it.",
    independent: |a, b| format!("- {a} is done by a different agent than {b}."),
    packet: |p| format!("- {p} ends with a written work packet. Use the skills listed for {p}."),
    skills: "### Skills",
    always: "Always",
};

const KO: Texts = Texts {
    heading: "## 팀 작업 흐름 (OAH 관리)",
    header: "| 단계 | 에이전트 |",
    unassigned: "배정 없음",
    listed: "- 자기 에이전트가 맡은 단계만 한다. 다른 단계를 요청받으면 그 단계를 맡은 에이전트를 알려 준다.",
    independent: |a, b| format!("- {a} 단계는 {b} 단계와 다른 에이전트가 맡는다."),
    packet: |p| format!("- {p} 단계는 작성된 작업 패킷으로 끝난다. {p} 단계에 등록된 스킬을 쓴다."),
    skills: "### 스킬",
    always: "항상",
};

/// Collapses every run of whitespace, line ends included, to one space.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn cell(text: &str) -> String {
    one_line(text).replace('|', "\\|")
}

/// The body in `lang`, ending with one LF.
pub fn render_body(effective: &Effective, skills: &SkillsForBlock, lang: Lang) -> String {
    let texts = match lang {
        Lang::En => &EN,
        Lang::Ko => &KO,
    };
    let label = |id: &str| {
        effective
            .sections
            .iter()
            .find(|s| s.id == id)
            .map(|s| one_line(&s.label))
    };
    let mut lines = vec![
        texts.heading.to_string(),
        String::new(),
        texts.header.to_string(),
        "|---|---|".to_string(),
    ];
    for section in &effective.sections {
        let agent = effective
            .agent_for(&section.id)
            .map_or(texts.unassigned, agent_name);
        lines.push(format!("| {} | {agent} |", cell(&section.label)));
    }
    lines.extend([String::new(), texts.listed.to_string()]);
    for section in &effective.sections {
        for other in section
            .independent_of
            .iter()
            .filter(|other| **other != section.id)
        {
            if let Some(other) = label(other) {
                lines.push((texts.independent)(&one_line(&section.label), &other));
            }
        }
    }
    if let Some(plan) = label(PACKET_SECTION).filter(|_| !skills.section(PACKET_SECTION).is_empty())
    {
        lines.push((texts.packet)(&plan));
    }
    let mut skill_lines: Vec<String> = skills
        .always
        .iter()
        .map(|s| {
            format!(
                "- {}: `{}`: {} (`{}/SKILL.md`)",
                texts.always,
                one_line(&s.name),
                one_line(&s.description),
                one_line(&s.dir)
            )
        })
        .collect();
    for section in &effective.sections {
        let names = skills.section(&section.id);
        if !names.is_empty() {
            let names: Vec<String> = names.iter().map(|n| format!("`{}`", one_line(n))).collect();
            skill_lines.push(format!(
                "- {}: {}",
                one_line(&section.label),
                names.join(", ")
            ));
        }
    }
    if !skill_lines.is_empty() {
        lines.extend([String::new(), texts.skills.to_string()]);
        lines.extend(skill_lines);
    }
    lines.push(String::new());
    lines.join("\n")
}

/// The body in both languages, for [`super::plan`], which picks the block's language.
pub fn render_bodies(effective: &Effective, skills: &SkillsForBlock) -> BlockBodies {
    BlockBodies {
        en: format!(
            "{}\n{TASK_LOOP_EN}",
            render_body(effective, skills, Lang::En)
        ),
        ko: format!(
            "{}\n{TASK_LOOP_KO}",
            render_body(effective, skills, Lang::Ko)
        ),
    }
}
