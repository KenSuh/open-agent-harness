// 한국어: 합성 프로젝트 활동(리스·게이트·세션 영향)과 기억된 프로젝트 — 시각 하니스와 한국어 화면 테스트가 쓰는 만든 값이다.
import type { ActivityImpactDto, ActivitySnapshotDto, ProjectActivityReq, RecentProjectDto } from "../../src/projectActivity";
import { syntheticProjects } from "./synthetic";

export type SyntheticActivity = "busy" | "empty" | "unavailable";

/** The native list of remembered folders, newest first. Its IDs are the store's, not the project IDs. */
export const syntheticRecent: RecentProjectDto[] = [
  { id: "recent-web", root: syntheticProjects.web.root },
  { id: "recent-hotfix", root: syntheticProjects.hotfix.root },
  { id: "recent-docs", root: "~/작업/동네서점-문서" },
];

function snapshot(projectId: string): ActivitySnapshotDto {
  return {
    kind: "snapshot",
    project_id: projectId,
    state: "ready",
    reason: null,
    truncated: false,
    sessions: [
      {
        id: "lease-7f3a", task: "checkout-coupon", agent: "codex", worktree: "~/작업/동네서점-web.worktrees/쿠폰", branch: "feature/checkout-coupon",
        created_at: "2026-12-11T09:12:00Z", expires_at: "2026-12-11T15:12:00Z", state: "active",
        scope: ["src/checkout/coupon.ts", "src/checkout/total.ts"], overlaps: ["lease-2c91"], worktree_available: true,
      },
      {
        id: "lease-2c91", task: "receipt-print", agent: "claude", worktree: "~/작업/동네서점-web.worktrees/영수증", branch: null,
        created_at: "2026-12-11T08:40:00Z", expires_at: "2026-12-11T14:40:00Z", state: "active",
        scope: ["src/checkout/total.ts", "src/receipt/print.ts"], overlaps: ["lease-7f3a"], worktree_available: true,
      },
      {
        id: "lease-0b44", task: "search-index", agent: "gemini", worktree: "~/작업/동네서점-web.worktrees/검색", branch: "feature/search-index",
        created_at: "2026-12-10T10:00:00Z", expires_at: "2026-12-10T16:00:00Z", state: "expired",
        scope: ["src/search/index.ts"], overlaps: [], worktree_available: false,
      },
    ],
    gates: [
      { id: "G1", title: "결제 합계 단위 테스트", ledger: "reports/checkout-coupon/GATES.md", session_id: "lease-7f3a", state: "passed", evidence: "vitest run src/checkout — 24 passed" },
      { id: "G2", title: "쿠폰 중복 적용 방지", ledger: "reports/checkout-coupon/GATES.md", session_id: "lease-7f3a", state: "running", evidence: null },
      { id: "G3", title: "영수증 인쇄 미리보기", ledger: "reports/receipt-print/GATES.md", session_id: "lease-2c91", state: "failed", evidence: "print.test.ts: expected 2 lines, got 3" },
      { id: "G4", title: "전체 빌드", ledger: "reports/receipt-print/GATES.md", session_id: "lease-2c91", state: "landing", evidence: null },
      { id: "G5", title: "검색 색인 재생성", ledger: "reports/search-index/GATES.md", session_id: null, state: "pending", evidence: null },
    ],
  };
}

function impact(req: ProjectActivityReq & { input: { kind: "impact" } }): ActivityImpactDto {
  const { session_id, secondary } = req.input;
  const base = { kind: "impact" as const, project_id: req.project_id, session_id, reason: null, truncated: false };
  if (session_id === "lease-0b44") return { ...base, state: "unavailable", reason: "no-map", checkout: null, changed: [], first: [], second: [] };
  const changed = session_id === "lease-7f3a" ? ["src/checkout/coupon.ts", "src/checkout/total.ts"] : ["src/receipt/print.ts"];
  const first = session_id === "lease-7f3a"
    ? [
        { from: "src/checkout/coupon.ts", to: "src/checkout/cart.ts", binding: "link" as const },
        { from: "src/checkout/total.ts", to: "src/receipt/print.ts", binding: "link" as const },
        { from: "src/checkout/total.ts", to: "tests/checkout/total.test.ts", binding: "pin" as const },
        { from: "src/checkout/coupon.ts", to: "docs/wiki/결제.md", binding: "mention" as const },
      ]
    : [{ from: "src/receipt/print.ts", to: "tests/receipt/print.test.ts", binding: "exec" as const }];
  const second = secondary
    ? [
        { from: "src/checkout/cart.ts", to: "src/pages/cart.tsx", binding: "link" as const },
        { from: "src/receipt/print.ts", to: "src/pages/order.tsx", binding: "link" as const },
      ]
    : [];
  return { ...base, state: session_id === "lease-2c91" ? "stale" : "ready", checkout: "9f2c4e1a7b3d5c6e8f00", changed, first, second };
}

export function syntheticActivity(kind: SyntheticActivity, req: ProjectActivityReq): ActivitySnapshotDto | ActivityImpactDto {
  if (req.input.kind === "impact") return impact(req as ProjectActivityReq & { input: { kind: "impact" } });
  if (kind === "unavailable") return { kind: "snapshot", project_id: req.project_id, state: "unavailable", reason: "no-ledger", sessions: [], gates: [], truncated: false };
  if (kind === "empty") return { ...snapshot(req.project_id), sessions: [], gates: [] };
  return snapshot(req.project_id);
}
