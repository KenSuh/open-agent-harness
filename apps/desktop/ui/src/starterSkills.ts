// 한국어: 시작 스킬 설치 IPC 계약 — starter_skills_status·install_starter_skills 응답의 형태를 검사한다.

export type StarterEngine = "claude" | "codex";
export type StarterSkillStatus = "missing" | "present" | "occupied";

export interface StarterSkillDto {
  readonly name: string;
  readonly status: StarterSkillStatus;
}

/** One engine's starter skills: `present` is a readable installed copy, `occupied` is another object holding the name. */
export interface StarterSkillGroupDto {
  readonly engine: StarterEngine;
  readonly skills: readonly StarterSkillDto[];
}

/** `install_starter_skills` takes exactly this under `req`. */
export interface InstallStarterSkillsReq {
  readonly engine: StarterEngine;
}

export const STARTER_ENGINES: readonly StarterEngine[] = ["claude", "codex"];

function parseGroup(value: unknown): StarterSkillGroupDto | null {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return null;
  const { engine, skills } = value as Record<string, unknown>;
  if (engine !== "claude" && engine !== "codex") return null;
  if (!Array.isArray(skills)) return null;
  const parsed: StarterSkillDto[] = [];
  for (const skill of skills) {
    if (typeof skill !== "object" || skill === null) return null;
    const { name, status } = skill as Record<string, unknown>;
    if (typeof name !== "string" || name === "") return null;
    if (status !== "missing" && status !== "present" && status !== "occupied") return null;
    parsed.push({ name, status });
  }
  return { engine, skills: parsed };
}

/** The status answer when every group has the contract's shape, one per engine at most; `null` otherwise. */
export function parseStarterStatus(value: unknown): StarterSkillGroupDto[] | null {
  if (!Array.isArray(value)) return null;
  const groups: StarterSkillGroupDto[] = [];
  for (const item of value) {
    const group = parseGroup(item);
    if (!group || groups.some((seen) => seen.engine === group.engine)) return null;
    groups.push(group);
  }
  return groups;
}

/** The install answer when it is one group of the engine that was asked for; `null` otherwise. */
export function parseStarterInstall(value: unknown, engine: StarterEngine): StarterSkillGroupDto | null {
  const group = parseGroup(value);
  return group && group.engine === engine ? group : null;
}

export function badStarterReply() {
  return { code: "UI_STARTER_SKILLS_REPLY_INVALID", message: "OAH could not read the starter skills state.", hint: null };
}
