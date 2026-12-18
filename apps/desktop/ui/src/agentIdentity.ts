// 한국어: 일곱 에이전트의 고정 이름과 순서 — 스킬 관리·플러그인 관리·찾기 화면이 같은 신원을 같은 순서로 쓴다.
import type { AgentId } from "./contract";

/** Core's display order (`AgentId::as_str`). Every management and discovery screen lists the agents in this order. */
export const AGENT_ORDER: readonly AgentId[] = ["claude", "codex", "gemini", "copilot", "opencode", "antigravity", "cursor", "grok"];

/** Product names: never translated. */
export const AGENT_LABELS: Readonly<Record<AgentId, string>> = {
  claude: "Claude Code",
  codex: "Codex",
  gemini: "Gemini CLI",
  copilot: "Copilot CLI",
  opencode: "OpenCode",
  antigravity: "Antigravity",
  cursor: "Cursor",
  grok: "Grok",
};

export function isAgentId(value: string): value is AgentId {
  return (AGENT_ORDER as readonly string[]).includes(value);
}
