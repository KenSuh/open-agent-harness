import type { GraphGroup, GraphNode } from "./graph-data";
import type { GraphKind, GraphLocale } from "./graph-route";

const ko = {
  "Wiki connections": "위키 관계 그래프", "Database connections": "데이터베이스 연결 지도",
  "Find a note": "노트 이름 찾기", "Find a database object": "DB 개체 찾기", "Clear search": "검색어 지우기",
  "Overview": "전체 보기", "Back to overview": "전체로 돌아가기", "One-hop focus": "직접 연결",
  "Zoom in": "확대", "Zoom out": "축소", "Fit map": "지도 맞춤", "Map controls": "지도 조작",
  "Map": "지도", "On the map": "지도에 표시", "Folders": "폴더", "Groups": "묶음", "Notes": "노트", "Objects": "개체",
  "folder": "폴더", "group": "묶음", "note": "노트", "object": "개체", "link": "연결", "result": "결과",
  "folders": "폴더", "groups": "묶음", "notes": "노트", "objects": "개체", "links": "연결", "results": "결과",
  "Wiki root": "위키 최상위", "Unconnected objects": "연결 없는 개체", "Directory": "목록", "Skip to list": "목록으로 건너뛰기",
  "Search results": "검색 결과", "No matches": "검색 결과 없음", "No connections in this snapshot.": "이 지도에서 확인된 연결이 없습니다.",
  "Previous page": "이전 페이지", "Next page": "다음 페이지", "Previous": "이전", "Next": "다음",
  "Incoming links": "이 노트를 가리킴", "Outgoing links": "이 노트가 가리킴",
  "Referenced by": "이 개체를 참조함", "References": "이 개체가 참조함",
  "Relationship": "관계", "Evidence": "근거", "View evidence": "근거 보기", "Location not supplied": "위치 정보 없음",
  "SQL source": "SQL 출처", "Source note": "출처 노트", "Source": "출발", "Target": "도착",
  "Open note": "위키에서 노트 열기", "Close note": "노트 닫기", "Reading note…": "노트 읽는 중…",
  "The note could not be read.": "노트를 읽을 수 없습니다.", "Back to object": "개체로 돌아가기", "Back to note": "노트로 돌아가기",
  "Loading map…": "지도를 불러오는 중…", "The map could not be read.": "지도를 읽을 수 없습니다.",
  "Try again": "다시 시도", "Project changed": "프로젝트가 바뀌었습니다", "Open current project": "현재 프로젝트 열기",
  "No Wiki is available for this project.": "이 프로젝트에는 읽을 수 있는 위키가 없습니다.",
  "No Wiki notes found.": "위키 노트가 없습니다.",
  "Open Impact Map in the main window and refresh it.": "메인 창에서 영향 지도를 열고 새로 고치세요.",
  "The stored Impact Map exceeds the read limit.": "저장된 영향 지도가 읽기 한도를 초과했습니다.",
  "No readable DB definitions in this project.": "이 프로젝트에서 읽을 수 있는 DB 정의가 없습니다.",
  "No objects returned in this snapshot.": "이 지도에서 불러온 개체가 없습니다.", "No notes returned in this snapshot.": "이 지도에서 불러온 노트가 없습니다.",
  "Select a project in the main window.": "메인 창에서 프로젝트를 선택하세요.",
  "Previous snapshot": "이전 상태의 지도", "Limited snapshot": "일부만 불러온 지도",
  "Received": "불러온 범위", "Unresolved links": "미해결 링크", "Unparsed SQL files": "미분석 SQL 파일", "Unread notes": "읽지 못한 노트",
  "Links with missing endpoints": "양 끝을 확인할 수 없는 연결", "Show unverified links": "확인 필요한 연결 표시",
  "Unverified": "확인 필요", "Connections between groups": "묶음 사이 연결", "links between groups": "묶음 사이 연결", "Back to group": "묶음으로 돌아가기",
  "Markdown link": "마크다운 링크", "Foreign key": "외래 키", "View source": "뷰 참조", "Trigger target": "트리거 대상",
  "Routine call": "루틴 호출", "Reference": "참조", "Grant": "권한 부여", "Revoke": "권한 회수",
  "Note": "노트", "Table": "테이블", "View": "뷰", "Routine": "루틴", "Procedure": "프로시저", "Function": "함수",
  "Trigger": "트리거", "Role": "역할", "Schema": "스키마", "Object": "개체", "Reference-only object": "참조로만 확인된 개체",
  "Historical object": "이전 개체",
} as const;
type Phrase = keyof typeof ko;
export function translator(locale: GraphLocale) {
  return (phrase: Phrase): string => locale === "ko" ? ko[phrase] : phrase;
}
export type GraphText = ReturnType<typeof translator>;
export const titleFor = (kind: GraphKind, t: GraphText) => t(kind === "wiki" ? "Wiki connections" : "Database connections");
export const groupName = (group: GraphGroup, t: GraphText) => group.isolated ? t("Unconnected objects") : group.name || t("Wiki root");
const plurals = { folder: "folders", group: "groups", note: "notes", object: "objects", link: "links", result: "results" } as const;
export function count(n: number, unit: keyof typeof plurals, locale: GraphLocale) {
  const word = translator(locale)(n === 1 ? unit : plurals[unit]);
  return locale === "ko" ? word + " " + n.toLocaleString(locale) + "개" : n.toLocaleString(locale) + " " + word;
}
const kinds: Readonly<Record<string, Phrase>> = {
  note: "Note", table: "Table", db_table: "Table", view: "View", routine: "Routine", db_routine: "Routine",
  procedure: "Procedure", function: "Function", trigger: "Trigger", grant: "Role", role: "Role", db_grant: "Role",
  schema: "Schema", db_schema: "Schema", object: "Object", reference: "Reference-only object",
};
const relations: Readonly<Record<string, Phrase>> = {
  "wiki-link": "Markdown link", wikilink: "Markdown link", "markdown-link": "Markdown link", link: "Markdown link",
  "foreign-key": "Foreign key", "view-source": "View source", "trigger-on": "Trigger target",
  calls: "Routine call", uses: "Reference", grant: "Grant", revoke: "Revoke",
};
export function kindName(kind: string, t: GraphText) {
  return Object.hasOwn(kinds, kind) ? t(kinds[kind]!) : kind;
}
export const isHistoricalDatabaseNode = (node: GraphNode) => node.group === "removed";
export function databaseNodeKind(node: GraphNode, t: GraphText) {
  const name = kindName(node.kind, t);
  return isHistoricalDatabaseNode(node) ? name + " · " + t("Historical object") : name;
}
export function relationName(relation: string, t: GraphText) {
  const separator = relation.indexOf(":");
  const name = separator < 0 ? relation : relation.slice(0, separator);
  return Object.hasOwn(relations, name) ? t(relations[name]!) + (separator < 0 ? "" : " · " + relation.slice(separator + 1)) : relation;
}
