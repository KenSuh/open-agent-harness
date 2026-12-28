// 한국어: 작업 중·검증 화면이 새로 쓰는 문구 사전 — 공용 ko.ts 를 건드리지 않도록 영어 원문을 키로, 한국어를 값으로 따로 둔다.
import { useI18n } from "./index";

/** English sentences of the Working and Verification views that the shared dictionary does not hold, with Korean. */
export const activityKo = {
  // Gate states, short as on the seals.
  "Passed": "통과",
  "Failed": "실패",
  "Running": "실행 중",
  "Not run": "미실행",
  "At landing": "착지 시 실행",
  "Unreadable": "읽을 수 없음",
  "Stale evidence": "오래된 증거",
  "No evidence": "증거 없음",
  "Abandoned": "포기 기록",
  "Invalid entry": "해석 불가",
  // What a row says under its title when the ledger gives no evidence line of its own.
  "Nothing has run this check yet.": "아직 아무도 실행하지 않았습니다.",
  "A check is running now. No output is recorded yet.": "지금 확인 명령이 돌고 있습니다. 기록된 출력은 아직 없습니다.",
  "Deferred to landing: it runs once just before merge.": "무거운 검사라 병합 직전에 한 번만 실행합니다.",
  "The check failed. No output is recorded.": "확인이 실패했습니다. 기록된 출력은 없습니다.",
  "The evidence is older than the current work.": "증거가 지금 작업보다 오래됐습니다.",
  "Checked without evidence, so it does not count as passed.": "체크만 하고 증거가 없어 통과로 보지 않습니다.",
  "This ledger entry cannot be parsed.": "이 원장 줄을 해석할 수 없습니다.",
  "Skipped on purpose. Not a pass.": "일부러 건너뛴 검증입니다. 통과가 아닙니다.",
  "Skipped: {reason}": "건너뜀: {reason}",
  "This gate cannot be read.": "이 검증을 읽을 수 없습니다.",
  "The ledger records no evidence text.": "원장에 증거 문구가 없습니다.",
  // Row actions.
  "Evidence": "증거",
  "Reason": "이유",
  "Why": "이유",
  "Status": "상태",
  "Ledger": "원장",
  "How to Run": "실행 방법",
  "Hide": "접기",
  // The session column.
  "No session recorded": "맡은 세션 없음",
  "The ledger names no session.": "원장에 적힌 세션이 없습니다.",
  "Run via Supervisor or OAH CLI.": "슈퍼바이저 또는 OAH CLI로 실행합니다.",
  "Before merge": "병합 전 실행",
  "Runs at landing, not in a session.": "세션이 아니라 착지 때 실행합니다.",
  "Session not listed": "목록에 없는 세션",
  "since {time}": "{time}부터",
  "expired {time}": "{time}에 만료",
  "Active": "진행 중",
  "Expired": "만료됨",
  "Worktree missing": "작업 폴더 없음",
  "{agent} session": "{agent} 세션",
  // Expanded details.
  "Gate": "검증",
  "Session": "세션",
  "Recorded evidence": "기록된 증거",
  "Recorded reason": "기록된 이유",
  "The ledger records no reason for this skip.": "원장에 건너뛴 이유가 없습니다.",
  "To run it": "실행하려면",
  "Connected agents record gate checks through OAH when they verify work. To run this gate from a terminal, use the command below.":
    "연결된 에이전트는 작업을 검증할 때 OAH로 게이트 결과를 기록합니다. 터미널에서 직접 실행하려면 아래 명령을 사용하세요.",
  "Use the task folder that holds this ledger as {task}.": "{task} 자리에는 이 원장이 든 작업 폴더 이름을 넣습니다.",
  "The ledger records that a check is running now. No output is recorded yet; the result appears here once the ledger records it.":
    "원장에 지금 확인 명령이 돌고 있다고 적혀 있습니다. 기록된 출력은 아직 없고, 원장에 결과가 적히면 여기에 나옵니다.",
  "Last recorded": "마지막 기록",
  "Deferred to landing. It runs once on the final commit before merge, and its evidence is filled in then.":
    "착지 때로 미뤘습니다. 병합 전 마지막 커밋에서 한 번 실행하고 그때 증거가 채워집니다.",
  "OAH cannot parse this entry, so it cannot tell what it records. Fix the line in the ledger; {command} shows it.":
    "OAH가 이 줄을 해석하지 못해 무엇을 기록했는지 알 수 없습니다. 원장의 그 줄을 고치세요. {command} 명령이 그 줄을 보여 줍니다.",
  // Summary, tabs and groups.
  "View": "보기",
  "By gate": "게이트별",
  "By session": "세션별",
  "Failures": "실패가 있을 때",
  "{ledgers} ledgers · {sessions} sessions": "원장 {ledgers}개 · 세션 {sessions}개",
  "The same gates, by gate or by session.": "같은 검증을 게이트 기준으로도, 세션 기준으로도 볼 수 있습니다.",
  "{count} need attention: old, missing or unparsable evidence.": "{count}개는 증거가 오래됐거나 없거나 해석할 수 없어 확인이 필요합니다.",
  "{count} abandoned, not counted as passed.": "{count}개는 포기 기록이라 통과로 세지 않습니다.",
  "{count} running now.": "{count}개가 지금 실행 중입니다.",
  "{count} gates · {passed} passed · {left} left": "{count}개 · 통과 {passed} · 남은 것 {left}",
  "{count} abandoned": "포기 {count}",
  "No gate is recorded for this session.": "이 세션에 기록된 검증이 없습니다.",
  "Gates with no recorded session": "세션이 기록되지 않은 검증",
  "{count} gates failed or need attention": "실패했거나 확인이 필요한 검증이 {count}개 있습니다",
  "A failed gate stays in the ledger. Fix the cause, then re-run the check via Supervisor or OAH CLI.":
    "실패한 검증은 지우지 않고 원장에 남습니다. 원인을 고친 뒤 슈퍼바이저 또는 OAH CLI로 다시 실행하세요.",
  "No gate failed or needs attention.": "실패했거나 확인이 필요한 검증이 없습니다.",
  "{count} need attention.": "{count}개는 확인이 필요합니다.",
  // Working: the impact diagram.
  "What this session changes and what it affects": "이 세션이 고치는 곳과 영향받는 곳",
  "Changed or in scope": "고치는 곳",
  "First order · directly connected": "1차 영향 · 바로 이어진 곳",
  "Second order · one step further": "2차 영향 · 한 다리 건너",
  "Confirmed": "확정",
  "Linked": "연결",
  "Possible": "가능성",
  "touching session": "맞닿은 세션",
  "via {name}": "{name}에서 이어짐",
  "{count} more first-order": "1차 {count}개 더 보기",
  "{count} more second-order": "2차 {count}개 더 보기",
  "{count} more changed": "고치는 곳 {count}개 더 보기",
  "Show fewer": "접기",
  "Confirmed · a gate pins or runs it": "확정 · 검사나 명령이 직접 가리킴",
  "Linked · code refers to it": "연결 · 코드가 참조함",
  "Possible · named or changed together": "가능성 · 이름이나 변경 이력으로 추정",
  "Touches another session's scope": "다른 세션이 잡은 곳과 맞닿음",
  "No second-order neighbours are recorded.": "기록된 2차 영향이 없습니다.",
  "No first-order neighbours are recorded.": "기록된 1차 영향이 없습니다.",
  "Show as List": "목록으로 보기",
  "Hide List": "목록 접기",
  "This session's worktree is missing or no longer registered, so its impact cannot be read here.":
    "이 세션의 작업 폴더가 없거나 더는 등록돼 있지 않아 영향을 읽을 수 없습니다.",
  "This session's lease has expired, so its impact is not shown.":
    "이 세션의 리스가 만료되어 영향 범위를 표시하지 않습니다.",
  "This worktree is no longer on disk or no longer registered. The lease keeps its state until it is released.":
    "이 작업 폴더는 디스크에 없거나 더는 등록돼 있지 않습니다. 표시는 풀릴 때까지 상태를 그대로 유지합니다.",
  "Release Lease": "리스 해제",
  "Releasing…": "해제 중…",
  "Expires {time}": "만료 예정 {time}",
  "Expired {time}": "{time}에 만료됨",
} as const;

export type ActivityMessage = keyof typeof activityKo;
export type ActivityTranslate = (id: ActivityMessage, params?: Readonly<Record<string, string | number>>) => string;

const fill = (text: string, params?: Readonly<Record<string, string | number>>) =>
  params ? text.replace(/\{(\w+)\}/g, (whole, name: string) => (Object.hasOwn(params, name) ? String(params[name]) : whole)) : text;

/** The Working and Verification views' own sentences in the current language. */
export function useActivityText(): ActivityTranslate {
  const { locale } = useI18n();
  return (id, params) => fill(locale === "ko" ? activityKo[id] : id, params);
}
