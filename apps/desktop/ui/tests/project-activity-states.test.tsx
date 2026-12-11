// 한국어: 검증 게이트 네 가지 새 상태·작업 폴더 유무 계약·게이트 줄 동작·작업 중 세 줄 지도 테스트 — 가짜 전송 계층만 쓴다.
import { afterEach, describe, expect, it } from "vitest";
import { App } from "../src/App";
import { parseProjectActivity, type ActivityImpactDto, type ActivitySnapshotDto, type GateRow, type ProjectActivityReq, type SessionRow } from "../src/projectActivity";
import { click, emit, mount, unmount } from "./support/dom";
import { createFakeTransport, sampleProject, type FakeTransport } from "./support/fakeTransport";

afterEach(async () => {
  await unmount();
});

function session(id: string, over: Partial<SessionRow> = {}): SessionRow {
  return {
    id, task: "task-" + id, agent: "codex", worktree: "/example/worktrees/" + id, branch: null,
    created_at: "2026-12-11T09:00:00Z", expires_at: "2026-12-11T13:00:00Z", state: "active",
    scope: ["src/" + id + ".ts"], overlaps: [], worktree_available: true, ...over,
  };
}

function gate(id: string, over: Partial<GateRow> = {}): GateRow {
  return { id, title: "Gate " + id, ledger: ".oah/tasks/pay-fix/GATES.md", session_id: null, state: "pending", evidence: null, ...over };
}

function snapshot(projectId: string, over: Partial<ActivitySnapshotDto> = {}): ActivitySnapshotDto {
  return { kind: "snapshot", project_id: projectId, state: "ready", reason: null, truncated: false, sessions: [session("s1")], gates: [], ...over };
}

function impact(req: ProjectActivityReq, over: Partial<ActivityImpactDto> = {}): ActivityImpactDto {
  const input = req.input as { session_id: string; secondary: boolean };
  return {
    kind: "impact", project_id: req.project_id, session_id: input.session_id, state: "ready", reason: null, checkout: "0123456789abcdef",
    changed: ["src/" + input.session_id + ".ts"], first: [], second: [], truncated: false, ...over,
  };
}

function serve(t: FakeTransport, snap: ActivitySnapshotDto, answer: (req: ProjectActivityReq) => ActivityImpactDto = (req) => impact(req)) {
  t.override.projectActivity = async (req) => (req.input.kind === "snapshot" ? { ...snap, project_id: req.project_id } : answer(req));
  return t;
}

const row = (id: string) => document.querySelector<HTMLElement>('[data-gate="' + id + '"]')!;
const stamp = (id: string) => row(id).querySelector("[data-stamp]")?.textContent;

describe("the native session contract", () => {
  const raw = (over: Record<string, unknown>) => ({
    kind: "snapshot", project_id: "p", state: "ready", reason: null, truncated: false, gates: [],
    sessions: [{ id: "s1", task: "t", agent: "codex", worktree: "/w", branch: null, created_at: "x", expires_at: "y", state: "active", scope: [], overlaps: [], ...over }],
  });

  it("refuses a lease row without a boolean worktree_available, and keeps the value it was given", () => {
    expect(parseProjectActivity(raw({}))).toBeNull();
    expect(parseProjectActivity(raw({ worktree_available: "no" }))).toBeNull();
    const parsed = parseProjectActivity(raw({ worktree_available: false }));
    expect(parsed?.kind === "snapshot" ? parsed.sessions[0]?.worktree_available : null).toBe(false);
  });

  it("accepts the four new gate states and nothing else", () => {
    const gates = (state: string) => ({ ...raw({ worktree_available: true }), gates: [{ id: "G1", title: "", ledger: "L", session_id: null, state, evidence: null }] });
    for (const state of ["stale", "missing-evidence", "abandoned", "invalid"]) expect(parseProjectActivity(gates(state))).not.toBeNull();
    expect(parseProjectActivity(gates("skipped"))).toBeNull();
  });
});

describe("Working with a missing worktree", () => {
  it("keeps the lease as active, marks it, and offers no map refresh for a stale map", async () => {
    const t = serve(createFakeTransport({ project: sampleProject }), snapshot("", { sessions: [session("s1", { worktree_available: false, overlaps: ["s2"] }), session("s2")] }),
      (req) => impact(req, { state: "stale" }));
    await mount(<App transport={t} initialPage="working" />);
    const tab = document.querySelector('[role="tab"][data-session="s1"]')!;
    expect(tab.getAttribute("data-state")).toBe("active");
    expect(document.querySelector("[data-worktree-missing]")?.textContent).toBe("Worktree missing");
    expect(document.querySelector("[data-overlap-indicator]")?.getAttribute("data-overlap-indicator")).toBe("s2");
    expect(document.querySelector('[data-impact-state="stale"]')).not.toBeNull();
    expect(Array.from(document.querySelectorAll(".session-impact button")).map((node) => node.textContent)).not.toContain("Open Impact Map");
  });

  it("says why impact cannot be read instead of sending the person to refresh the map", async () => {
    const t = serve(createFakeTransport({ project: sampleProject }), snapshot("", { sessions: [session("s1", { worktree_available: false, state: "expired" })] }),
      (req) => impact(req, { state: "unavailable", reason: "worktree-missing", changed: [] }));
    await mount(<App transport={t} initialPage="working" />);
    const block = document.querySelector<HTMLElement>('[data-impact-state="unavailable"]')!;
    expect(block.hasAttribute("data-worktree-gone")).toBe(true);
    expect(block.textContent).toContain("worktree is missing or no longer registered");
    expect(block.querySelector("button")).toBeNull();
  });
});

describe("Working impact diagram", () => {
  const many = (n: number, prefix: string) => Array.from({ length: n }, (_, index) => prefix + String(index) + ".ts");

  it("draws three lanes, folds extra real nodes behind a more card, and marks a file another lease holds", async () => {
    const first = many(7, "src/near/n");
    const t = serve(createFakeTransport({ project: sampleProject }), snapshot("", { sessions: [session("s1"), session("s2", { agent: "claude", scope: ["src/near/"] })] }),
      (req) => impact(req, {
        first: first.map((to, index) => ({ from: "src/s1.ts", to, binding: index === 0 ? "pin" : index === 1 ? "mention" : "link" })),
        second: [{ from: first[0]!, to: "src/far.ts", binding: "link" }],
      }));
    await mount(<App transport={t} initialPage="working" />);
    const lane = (name: string) => Array.from(document.querySelectorAll('[data-lane="' + name + '"].lm-node')).map((node) => node.getAttribute("data-node"));
    expect(lane("changed")).toEqual(["src/s1.ts"]);
    expect(lane("first")).toHaveLength(5);
    expect(lane("second")).toEqual(["src/far.ts"]);
    // The tag is the strongest relation; a file in another lease's scope carries that session.
    const card = document.querySelector('[data-lane="first"][data-node="src/near/n0.ts"]')!;
    expect(card.querySelector(".lm-tag")?.textContent).toBe("Confirmed");
    expect(card.textContent).toContain("touching session");
    expect(card.className).toContain("lm-warn");
    expect(document.querySelector('[data-lane="second"][data-node="src/far.ts"]')?.textContent).toContain("via n0.ts");
    const more = document.querySelector<HTMLButtonElement>('[data-lane-more="first"]')!;
    expect(more.textContent).toBe("2 more first-order");
    await click(more);
    expect(lane("first")).toHaveLength(7);
    expect(more.getAttribute("aria-expanded")).toBe("true");
    // The full list stays one press away.
    const list = document.querySelector<HTMLElement>(".lm-list")!;
    expect(list.hasAttribute("data-open")).toBe(false);
    await click(document.querySelector<HTMLButtonElement>("[data-relations-list]")!);
    expect(list.hasAttribute("data-open")).toBe(true);
    expect(list.querySelectorAll('[data-edge-order="first"] li')).toHaveLength(7);
  });
});

describe("Verification states and rows", () => {
  const gates: GateRow[] = [
    gate("G1", { state: "passed", evidence: "vitest 12/12", session_id: "s1" }),
    gate("S1", { state: "stale", evidence: "vitest 9/9 at an older commit" }),
    gate("M1", { state: "missing-evidence" }),
    gate("I1", { state: "invalid" }),
    gate("A1", { state: "abandoned", evidence: "Replaced by G1." }),
    gate("F1", { state: "failed", evidence: "2 failed\nexpected 12 passed" }),
    gate("R1", { state: "running", session_id: "s1" }),
    gate("P1", { state: "pending" }),
  ];

  it("gives each new state its own seal, says why on the row, and never counts a skip as passed", async () => {
    const t = serve(createFakeTransport({ project: sampleProject }), snapshot("", { gates }));
    await mount(<App transport={t} initialPage="verification" />);
    expect([stamp("S1"), stamp("M1"), stamp("I1"), stamp("A1")]).toEqual(["Stale evidence", "No evidence", "Invalid entry", "Abandoned"]);
    for (const id of ["S1", "M1", "I1"]) expect(row(id).querySelector("[data-gate-why]")).not.toBeNull();
    expect(row("A1").querySelector(".seal")?.className).not.toMatch(/seal-ok|seal-fail/);
    expect(row("A1").textContent).toContain("Skipped: Replaced by G1.");
    expect(document.querySelector("[data-gate-total]")?.textContent).toBe("1 / 8");
    // Only states that occur are in the legend, each with its real count.
    const legend = Array.from(document.querySelectorAll(".gate-summary [data-state]")).map((item) => item.getAttribute("data-state"));
    expect(legend).toEqual(["passed", "failed", "invalid", "stale", "missing-evidence", "running", "pending", "abandoned"]);
    expect(document.querySelector('.gate-summary [data-state="landing"]')).toBeNull();
    expect(document.querySelector(".gt-note")?.textContent).toContain("3 need attention");
    // The running row is the highlighted one and says no output is recorded.
    expect(row("R1").hasAttribute("data-live")).toBe(true);
    expect(row("R1").textContent).toContain("No output is recorded yet.");
  });

  it("opens a row's evidence and ledger on demand, and shows the approved CLI path without running anything", async () => {
    const t = serve(createFakeTransport({ project: sampleProject }), snapshot("", { gates }));
    await mount(<App transport={t} initialPage="verification" />);
    const before = t.calls.length;
    const action = (id: string) => row(id).querySelector<HTMLButtonElement>("[data-gate-action]")!;
    expect(action("P1").textContent).toBe("How to Run");
    expect(action("A1").textContent).toBe("Reason");
    expect(action("R1").textContent).toBe("Status");
    await click(action("P1"));
    expect(action("P1").getAttribute("aria-expanded")).toBe("true");
    expect(row("P1").querySelector("[data-gate-command]")?.textContent).toBe("oah gates check pay-fix --approve");
    await click(action("F1"));
    expect(row("F1").querySelector("[data-gate-detail] pre")?.textContent).toBe("2 failed\nexpected 12 passed");
    expect(row("F1").querySelector("[data-gate-detail]")?.textContent).toContain(".oah/tasks/pay-fix/GATES.md");
    await click(action("A1"));
    expect(row("A1").querySelector("[data-gate-detail] h5")?.textContent).toBe("Recorded reason");
    // Opening details reads nothing more and starts nothing.
    expect(t.calls.slice(before)).toEqual([]);
  });

  it("switches views as proper tabs, by keyboard too, and the failure tab holds only real failures", async () => {
    const t = serve(createFakeTransport({ project: sampleProject }), snapshot("", { gates }));
    await mount(<App transport={t} initialPage="verification" />);
    const tab = (view: string) => document.querySelector<HTMLButtonElement>('[role="tab"][data-group-by="' + view + '"]')!;
    expect(tab("gate").getAttribute("aria-selected")).toBe("true");
    tab("gate").focus();
    await emit(() => tab("gate").dispatchEvent(new KeyboardEvent("keydown", { key: "End", bubbles: true })));
    expect(tab("failed").getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(tab("failed"));
    const shown = Array.from(document.querySelectorAll("[data-gate]")).map((node) => node.getAttribute("data-gate"));
    expect(shown).toEqual(["S1", "M1", "I1", "F1"]);
    expect(document.querySelector("[data-failures]")?.getAttribute("data-failures")).toBe("4");
    await emit(() => tab("failed").dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowLeft", bubbles: true })));
    expect(tab("session").getAttribute("aria-selected")).toBe("true");
    // A lease with no gates keeps its own group, as the ledger states it.
    expect(document.querySelector('[data-session-group="s1"]')).not.toBeNull();
    expect(document.querySelector('[data-session-group=""]')?.querySelectorAll("[data-gate]").length).toBe(6);
  });

  it("says there is nothing to fix when no gate failed", async () => {
    const t = serve(createFakeTransport({ project: sampleProject }), snapshot("", { gates: [gate("G1", { state: "passed", evidence: "ok" })] }));
    await mount(<App transport={t} initialPage="verification" />);
    await click(document.querySelector<HTMLButtonElement>('[data-group-by="failed"]')!);
    expect(document.querySelector('[data-activity-state="no-failures"]')).not.toBeNull();
    expect(document.querySelector('[data-group-by="failed"] .gt-tab-count')).toBeNull();
  });
});
