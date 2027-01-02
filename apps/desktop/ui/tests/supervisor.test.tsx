// 한국어: Supervisor 실시간 UI 컴포넌트 테스트 — 모의 SupervisorTransport 로 데몬 상태, 실시간 알림, 지연 배지, 알림 확인, 워커 점검 및 강제 종료 확인 흐름을 검증한다.
import { useState } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { I18nProvider } from "../src/i18n";
import { createActivityReader } from "../src/activity-reader";
import { SupervisorView, type SupervisorTarget } from "../src/supervisor";
import type {
  SupervisorEvent,
  SupervisorKillReq,
  SupervisorStatusDto,
  WorkerDetail,
  WorkerSummary,
} from "../src/supervisorContract";
import type { SupervisorTransport } from "../src/transport/types";
import { click, emit, flush, mount, unmount } from "./support/dom";
import { createFakeTransport, sampleProject } from "./support/fakeTransport";

afterEach(async () => {
  await unmount();
});

function sampleWorker(overrides: Partial<WorkerSummary> = {}): WorkerSummary {
  return {
    worker_id: "wrk_01abc",
    origin: "managed",
    multiplexer: "standalone",
    external_id: null,
    project_id: "proj-1",
    task: "FEAT-AUTH-01",
    engine: "codex",
    role: "implementation",
    state: "running",
    health: "healthy",
    pid: 48210,
    started_at: "2026-12-18T00:00:00Z",
    last_activity_at: "2026-12-18T00:01:00Z",
    finished_at: null,
    exit_code: null,
    lease_id: "lease-1",
    lease_expires_at: "2026-12-18T01:00:00Z",
    bundle_digest: "sha256:deadbeef",
    effort: "high",
    effort_clamped_from: null,
    alerts_count: 0,
    tail: [],
    ...overrides,
  };
}

function sampleAlert(overrides: Partial<SupervisorEvent> = {}): SupervisorEvent {
  return {
    seq: 42,
    ts: "2026-12-18T00:05:00Z",
    project_id: "proj-1",
    worker_id: "wrk_01abc",
    task: "FEAT-AUTH-01",
    severity: "warn",
    kind: "worker_stalled",
    code: "OAH_SUP_WORKER_STALLED",
    summary: "Worker wrk_01abc produced no output for 300s.",
    recommended_action: "Inspect tail or stop the worker.",
    details: { silent_secs: 300 },
    acked: false,
    ...overrides,
  };
}

function runningStatus(
  workers: WorkerSummary[] = [],
  recent_alerts: SupervisorEvent[] = [],
): SupervisorStatusDto {
  return {
    state: "running",
    disabled_code: null,
    disabled_reason: null,
    auto_start: true,
    idle_shutdown_secs: 1800,
    daemon: {
      pid: 9123,
      pid_started_at: 1700000000,
      started_at: "2026-12-18T00:00:00Z",
      uptime_secs: 3660,
      oah_version: "1.9.0",
      binary_sha256: "abc123",
      generation: 1,
      endpoint: "~/.oah/supervisor/supervisor.sock",
      protocol_version: 1,
      scope_key: "v1-test",
      active_managed_workers: workers.filter((w) => w.origin === "managed").length,
      active_checked_in_workers: workers.filter((w) => w.origin === "external").length,
      active_subscribers: 1,
      idle_shutdown_secs: 1800,
      version_drift: false,
    },
    workers,
    recent_alerts,
  };
}

interface MockSupervisor {
  transport: SupervisorTransport;
  emitEvent(event: SupervisorEvent): void;
  emitChanged(): void;
  setStatus(next: SupervisorStatusDto): void;
  killCalls: SupervisorKillReq[];
  ackCalls: number[];
  startCalls: number;
  stopCalls: number;
}

function createMockSupervisor(
  initial: SupervisorStatusDto,
  detailsById: Record<string, WorkerDetail> = {},
): MockSupervisor {
  let current = initial;
  const eventListeners = new Set<(event: SupervisorEvent) => void>();
  const changedListeners = new Set<() => void>();
  const killCalls: SupervisorKillReq[] = [];
  const ackCalls: number[] = [];
  const mock: MockSupervisor = {
    killCalls,
    ackCalls,
    startCalls: 0,
    stopCalls: 0,
    setStatus(next) {
      current = next;
    },
    emitEvent(event) {
      for (const fn of eventListeners) fn(event);
    },
    emitChanged() {
      for (const fn of changedListeners) fn();
    },
    transport: {
      supervisorStatus: vi.fn(async () => current),
      supervisorEvents: vi.fn(async () => ({ next_seq: 0, timed_out: false, events: [] })),
      supervisorInspectWorker: vi.fn(async (req) => {
        const found = detailsById[req.worker_id];
        if (!found) {
          throw { code: "OAH_SUP_WORKER_NOT_FOUND", message: "Worker not found", hint: null };
        }
        return found;
      }),
      supervisorKillWorker: vi.fn(async (req) => {
        killCalls.push(req);
        const target = current.workers.find((w) => w.worker_id === req.worker_id) ?? sampleWorker({ worker_id: req.worker_id });
        const killed: WorkerSummary = { ...target, state: "killed", health: "finished" };
        current = {
          ...current,
          workers: current.workers.map((w) => (w.worker_id === req.worker_id ? killed : w)),
        };
        return killed;
      }),
      supervisorAckAlert: vi.fn(async (req) => {
        ackCalls.push(req.seq);
        current = {
          ...current,
          recent_alerts: current.recent_alerts.map((a) => (a.seq === req.seq ? { ...a, acked: true } : a)),
        };
        return { seq: req.seq, acked: true };
      }),
      supervisorStart: vi.fn(async () => {
        mock.startCalls += 1;
        current = runningStatus();
        return current;
      }),
      supervisorStop: vi.fn(async () => {
        mock.stopCalls += 1;
        current = {
          ...current,
          state: "stopped",
          daemon: null,
        };
        return { stopped: true, draining: true, active_workers: 0 };
      }),
      onSupervisorEvent: vi.fn(async (handler) => {
        eventListeners.add(handler);
        return () => {
          eventListeners.delete(handler);
        };
      }),
      onSupervisorChanged: vi.fn(async (handler) => {
        changedListeners.add(handler);
        return () => {
          changedListeners.delete(handler);
        };
      }),
    },
  };
  return mock;
}

describe("SupervisorView", () => {
  it("renders daemon status pill, PID, version, idle timeout, and start/stop controls", async () => {
    const mock = createMockSupervisor(runningStatus());
    const host = await mount(<SupervisorView transport={mock.transport} />);
    await flush();

    const pill = host.querySelector("[data-supervisor-pill]")!;
    expect(pill.getAttribute("data-supervisor-pill")).toBe("running");
    expect(pill.textContent).toBe("Running");
    expect(host.textContent).toContain("9123");
    expect(host.textContent).toContain("1.9.0");
    expect(host.textContent).toContain("30m");

    await click(host.querySelector<HTMLElement>("[data-supervisor-stop]")!);
    await flush();
    expect(mock.stopCalls).toBe(1);
    expect(host.querySelector("[data-supervisor-pill]")!.getAttribute("data-supervisor-pill")).toBe("stopped");

    await click(host.querySelector<HTMLElement>("[data-supervisor-start]")!);
    await flush();
    expect(mock.startCalls).toBe(1);
    expect(host.querySelector("[data-supervisor-pill]")!.getAttribute("data-supervisor-pill")).toBe("running");
  });

  it("renders disabled state cleanly with OAH_SUP_DISABLED and disables Start button", async () => {
    const mock = createMockSupervisor({
      state: "disabled",
      disabled_code: "OAH_SUP_DISABLED",
      disabled_reason: "disabled by OAH_NO_SUPERVISOR / OAH_SUPERVISOR environment variable",
      auto_start: true,
      idle_shutdown_secs: 1800,
      daemon: null,
      workers: [],
      recent_alerts: [],
    });
    const host = await mount(<SupervisorView transport={mock.transport} />);
    await flush();

    expect(host.querySelector("[data-supervisor-pill]")!.getAttribute("data-supervisor-pill")).toBe("disabled");
    const banner = host.querySelector("[data-supervisor-disabled]")!;
    expect(banner.textContent).toContain("OAH_SUP_DISABLED");
    const startBtn = host.querySelector<HTMLButtonElement>("[data-supervisor-start]")!;
    expect(startBtn.disabled).toBe(true);
  });

  it("shows managed and external workers, stalled badge, live alert stream, and alert acknowledgement", async () => {
    const managed = sampleWorker({
      worker_id: "wrk_managed",
      task: "TASK-A",
      engine: "codex",
      origin: "managed",
      health: "healthy",
      effort: "high",
      effort_clamped_from: "xhigh",
    });
    const external = sampleWorker({
      worker_id: "wrk_orca",
      task: "TASK-B",
      engine: "claude",
      origin: "external",
      multiplexer: "orca",
      health: "stalled",
    });
    const mock = createMockSupervisor(runningStatus([managed, external], []));
    const host = await mount(<SupervisorView transport={mock.transport} />);
    await flush();

    // Verify both managed & external rows and stalled badge.
    expect(host.textContent).toContain("TASK-A");
    expect(host.textContent).toContain("TASK-B");
    expect(host.textContent).toContain("Orca");
    expect(host.textContent).toContain("Capped");
    const stalledBadge = host.querySelector('[data-worker-id="wrk_orca"] [data-worker-health="stalled"]')!;
    expect(stalledBadge.textContent).toBe("Stalled");

    // Push a live watchdog stall event for wrk_managed.
    const liveAlert = sampleAlert({ seq: 99, worker_id: "wrk_managed", task: "TASK-A", severity: "error" });
    mock.setStatus(
      runningStatus(
        [{ ...managed, health: "stalled", alerts_count: 1 }, external],
        [liveAlert],
      ),
    );
    await emit(() => mock.emitEvent(liveAlert));

    expect(host.querySelector('[data-worker-id="wrk_managed"] [data-worker-health="stalled"]')!.textContent).toBe("Stalled");
    const alertCard = host.querySelector('[data-alert-seq="99"]')!;
    expect(alertCard.textContent).toContain("OAH_SUP_WORKER_STALLED");
    expect(alertCard.getAttribute("data-acked")).toBe("false");

    // Acknowledge the alert.
    await click(host.querySelector<HTMLElement>('[data-ack-alert="99"]')!);
    await flush();

    expect(mock.ackCalls).toEqual([99]);
    expect(host.querySelector('[data-alert-seq="99"]')!.getAttribute("data-acked")).toBe("true");
    expect(host.querySelector('[data-alert-acked="99"]')!.textContent).toBe("Acknowledged");
  });

  it("opens inspect drawer and requires confirmation before killing a worker", async () => {
    const worker = sampleWorker({ worker_id: "wrk_kill_me", task: "TASK-KILL" });
    const detail: WorkerDetail = {
      summary: {
        ...worker,
        tail: [
          { stream: "stdout", ts: "2026-12-18T00:01:00Z", text: "running tests..." },
          { stream: "stderr", ts: "2026-12-18T00:01:01Z", text: "warning: slow step" },
        ],
      },
      cwd: "~/repo/oah",
      worktree: "~/repo/oah-wt",
      scope: ["apps/desktop/**"],
      last_note: null,
      alerts: [],
    };
    const mock = createMockSupervisor(runningStatus([worker]), { wrk_kill_me: detail });
    const host = await mount(<SupervisorView transport={mock.transport} />);
    await flush();

    // Inspect drawer opens and shows tail + scope.
    await click(host.querySelector<HTMLElement>('[data-inspect-worker="wrk_kill_me"]')!);
    await flush();
    const drawer = host.querySelector('[data-supervisor-drawer="wrk_kill_me"]')!;
    expect(drawer.textContent).toContain("running tests...");
    expect(drawer.textContent).toContain("apps/desktop/**");

    // Clicking Kill opens confirmation dialog; cancelling does NOT kill.
    await click(host.querySelector<HTMLElement>('[data-kill-worker="wrk_kill_me"]')!);
    await flush();
    const dialog = host.querySelector<HTMLDialogElement>("[data-supervisor-kill-dialog]")!;
    expect(dialog.hasAttribute("open")).toBe(true);

    await click(host.querySelector<HTMLElement>("[data-kill-cancel]")!);
    await flush();
    expect(mock.killCalls).toHaveLength(0);
    expect(dialog.hasAttribute("open")).toBe(false);

    // Clicking Kill then Confirm calls supervisorKillWorker.
    await click(host.querySelector<HTMLElement>('[data-kill-worker="wrk_kill_me"]')!);
    await flush();
    await click(host.querySelector<HTMLElement>("[data-kill-confirm]")!);
    await flush();

    expect(mock.killCalls).toHaveLength(1);
    expect(mock.killCalls[0]!.worker_id).toBe("wrk_kill_me");
    expect(mock.killCalls[0]!.force).toBe(true);
    expect(host.querySelector('[data-worker-id="wrk_kill_me"] [data-worker-state="killed"]')!.textContent).toBe("Killed");
  });

  it("renders Korean translations when locale is ko", async () => {
    const worker = sampleWorker({ worker_id: "wrk_ko", task: "TASK-KO", health: "stalled" });
    const mock = createMockSupervisor(runningStatus([worker], [sampleAlert({ seq: 7 })]));
    const host = await mount(
      <I18nProvider locale="ko">
        <SupervisorView transport={mock.transport} />
      </I18nProvider>,
    );
    await flush();

    expect(host.querySelector("[data-supervisor-pill]")!.textContent).toBe("실행 중");
    expect(host.querySelector("[data-supervisor-autostart]")!.textContent).toBe("자동 시작 켜짐");
    expect(host.querySelector("[data-supervisor-mcp]")!.textContent).toContain("oah mcp serve");
    expect(host.querySelector('[data-worker-health="stalled"]')!.textContent).toBe("응답 없음");
    expect(host.querySelector('[data-ack-alert="7"]')!.textContent).toBe("확인");
  });

  it("shows live MCP connection guidance and leases/evidence gates links when activityReader is provided", async () => {
    const fake = createFakeTransport({ project: sampleProject });
    fake.override.projectActivity = async (req) => ({
      kind: "snapshot",
      project_id: req.project_id,
      state: "ready",
      reason: null,
      truncated: false,
      sessions: [
        {
          id: "s1",
          task: "task-1",
          agent: "codex",
          worktree: "/example/wt",
          branch: "feat/x",
          created_at: "2026-12-18T00:00:00Z",
          expires_at: "2026-12-18T04:00:00Z",
          state: "active",
          scope: ["src/a.ts"],
          overlaps: [],
          worktree_available: true,
        },
      ],
      gates: [
        { id: "G1", title: "Typecheck", ledger: "reports/GATES.md", session_id: "s1", state: "passed", evidence: "ok" },
      ],
    });
    const reader = createActivityReader(fake, sampleProject.id);
    const mock = createMockSupervisor(runningStatus());
    const opened: SupervisorTarget[] = [];

    const host = await mount(
      <SupervisorView transport={mock.transport} projectId={sampleProject.id} activityReader={reader} onOpen={(target) => opened.push(target)} />,
    );
    await flush();

    expect(host.querySelector("[data-supervisor-lede]")?.textContent).toContain("oah mcp serve");
    expect(host.querySelector("[data-supervisor-autostart]")?.textContent).toBe("Auto-start on");
    expect(host.querySelector("[data-supervisor-mcp]")?.textContent).toContain("oah mcp serve");
    expect(host.querySelector("[data-supervisor-leases]")?.textContent).toContain("1 active, 0 expired.");
    expect(host.querySelector("[data-supervisor-gates]")?.textContent).toContain("1 passed, 0 failed, 0 running, 0 not run, 0 at landing.");

    await click(host.querySelector<HTMLButtonElement>("[data-supervisor-open-working]")!);
    await click(host.querySelector<HTMLButtonElement>("[data-supervisor-open-verification]")!);
    expect(opened).toEqual(["working", "verification"]);
  });

  it("branches lede and MCP guidance accurately when stopped with auto_start=false in EN and KO", async () => {
    const stoppedNoAuto: SupervisorStatusDto = {
      state: "stopped",
      disabled_code: null,
      disabled_reason: null,
      auto_start: false,
      idle_shutdown_secs: 1800,
      daemon: null,
      workers: [],
      recent_alerts: [],
    };
    const mock = createMockSupervisor(stoppedNoAuto);
    const host = await mount(<SupervisorView transport={mock.transport} />);
    await flush();

    expect(host.querySelector("[data-supervisor-pill]")?.getAttribute("data-supervisor-pill")).toBe("stopped");
    expect(host.querySelector("[data-supervisor-autostart]")?.getAttribute("data-supervisor-autostart")).toBe("off");
    expect(host.querySelector("[data-supervisor-autostart]")?.textContent).toBe("Auto-start off");
    const lede = host.querySelector("[data-supervisor-lede]")?.textContent ?? "";
    expect(lede).toContain("Auto-start is off");
    expect(lede).toContain("started manually");
    expect(lede).not.toContain("built-in auto-start daemon");
    const mcp = host.querySelector("[data-supervisor-mcp]")?.textContent ?? "";
    expect(mcp).toContain("Auto-start is off");
    expect(mcp).toContain("will not launch the daemon automatically");
    expect(mcp).toContain("[supervisor] auto_start = true");
    expect(mcp).toContain("settings.toml");
    expect(mcp).not.toContain("launches the Supervisor daemon automatically");
    await unmount();

    const koHost = await mount(
      <I18nProvider locale="ko">
        <SupervisorView transport={mock.transport} />
      </I18nProvider>,
    );
    await flush();

    expect(koHost.querySelector("[data-supervisor-autostart]")?.textContent).toBe("자동 시작 꺼짐");
    const koLede = koHost.querySelector("[data-supervisor-lede]")?.textContent ?? "";
    expect(koLede).toContain("자동 시작이 꺼져 있어");
    expect(koLede).not.toContain("내장 자동 시작 데몬");
    const koMcp = koHost.querySelector("[data-supervisor-mcp]")?.textContent ?? "";
    expect(koMcp).toContain("자동 시작이 꺼져 있어");
    expect(koMcp).toContain("자동으로 실행하지 않습니다");
    expect(koMcp).toContain("[supervisor] auto_start = true");
    expect(koMcp).toContain("settings.toml");
    expect(koMcp).not.toContain("자동으로 띄우며");
  });

  it("preserves nonzero need-attention and abandoned gate counts in SupervisorActivitySummary in EN and KO", async () => {
    const fake = createFakeTransport({ project: sampleProject });
    fake.override.projectActivity = async (req) => ({
      kind: "snapshot",
      project_id: req.project_id,
      state: "ready",
      reason: null,
      truncated: false,
      sessions: [],
      gates: [
        { id: "G1", title: "Typecheck", ledger: "reports/GATES.md", session_id: null, state: "passed", evidence: "ok" },
        { id: "G2", title: "Stale check", ledger: "reports/GATES.md", session_id: null, state: "stale", evidence: "old" },
        { id: "G3", title: "Missing ev", ledger: "reports/GATES.md", session_id: null, state: "missing-evidence", evidence: null },
        { id: "G4", title: "Invalid row", ledger: "reports/GATES.md", session_id: null, state: "invalid", evidence: null },
        { id: "G5", title: "Skipped", ledger: "reports/GATES.md", session_id: null, state: "abandoned", evidence: "deferred" },
      ],
    });
    const reader = createActivityReader(fake, sampleProject.id);
    const mock = createMockSupervisor(runningStatus());

    const enHost = await mount(
      <SupervisorView transport={mock.transport} projectId={sampleProject.id} activityReader={reader} />,
    );
    await flush();
    const enGates = enHost.querySelector("[data-supervisor-gates]")?.textContent ?? "";
    expect(enGates).toContain("1 passed, 0 failed, 0 running, 0 not run, 0 at landing.");
    expect(enGates).toContain("3 need attention.");
    expect(enGates).toContain("1 abandoned, not counted as passed.");
    await unmount();

    const koReader = createActivityReader(fake, sampleProject.id);
    const koHost = await mount(
      <I18nProvider locale="ko">
        <SupervisorView transport={mock.transport} projectId={sampleProject.id} activityReader={koReader} />
      </I18nProvider>,
    );
    await flush();
    const koGates = koHost.querySelector("[data-supervisor-gates]")?.textContent ?? "";
    expect(koGates).toContain("통과 1개, 실패 0개, 실행 중 0개, 미실행 0개, 착지 때 실행 0개.");
    expect(koGates).toContain("3개는 확인이 필요합니다.");
    expect(koGates).toContain("1개는 포기 기록이라 통과로 세지 않습니다.");
  });

  it("debounces event-triggered status refreshes and filters/resets alerts per projectId", async () => {
    vi.useFakeTimers();
    try {
      const alertA = sampleAlert({ seq: 10, project_id: "proj-a", worker_id: "wrk_a", summary: "Alert for proj-a" });
      const alertB = sampleAlert({ seq: 20, project_id: "proj-b", worker_id: "wrk_b", summary: "Alert for proj-b" });
      const mock = createMockSupervisor(
        runningStatus([sampleWorker({ worker_id: "wrk_a", project_id: "proj-a" })], [alertA]),
      );

      let setProjectExternal: ((p: string | null) => void) | null = null;
      function Harness() {
        const [projectId, setProjectId] = useState<string | null>("proj-a");
        setProjectExternal = setProjectId;
        return <SupervisorView transport={mock.transport} projectId={projectId} />;
      }

      const host = await mount(<Harness />);
      await flush();

      expect(host.querySelector('[data-alert-seq="10"]')).not.toBeNull();
      const initialCalls = vi.mocked(mock.transport.supervisorStatus).mock.calls.length;

      // Incoming alert from a different project must be ignored and not trigger refresh.
      await emit(() => mock.emitEvent(alertB));
      expect(host.querySelector('[data-alert-seq="20"]')).toBeNull();
      await emit(() => {
        vi.advanceTimersByTime(300);
      });
      expect(vi.mocked(mock.transport.supervisorStatus).mock.calls.length).toBe(initialCalls);

      // Burst of matching events should debounce into a single supervisorStatus call.
      await emit(() => {
        mock.emitEvent(sampleAlert({ seq: 11, project_id: "proj-a", worker_id: "wrk_a" }));
        mock.emitEvent(sampleAlert({ seq: 12, project_id: "proj-a", worker_id: "wrk_a" }));
        mock.emitEvent(sampleAlert({ seq: 13, project_id: "proj-a", worker_id: "wrk_a" }));
      });
      expect(vi.mocked(mock.transport.supervisorStatus).mock.calls.length).toBe(initialCalls);
      await emit(() => {
        vi.advanceTimersByTime(200);
      });
      expect(vi.mocked(mock.transport.supervisorStatus).mock.calls.length).toBe(initialCalls + 1);

      // Switching projectId resets previous alerts and loads the new project's alerts.
      mock.setStatus(
        runningStatus([sampleWorker({ worker_id: "wrk_b", project_id: "proj-b" })], [alertB]),
      );
      await emit(() => setProjectExternal!("proj-b"));
      expect(host.querySelector('[data-alert-seq="10"]')).toBeNull();
      expect(host.querySelector('[data-alert-seq="11"]')).toBeNull();
      expect(host.querySelector('[data-alert-seq="20"]')).not.toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("matches live events against canonical status.project_id for worktrees and renders dash for lease-tracked pid", async () => {
    const leaseWorker = sampleWorker({
      worker_id: "wrk_lease_1",
      origin: "external",
      multiplexer: "orca",
      external_id: "lease:abc123",
      project_id: "canonical-repo-id",
      task: "style-reference-pipeline",
      pid: null,
    });
    const detail: WorkerDetail = {
      summary: leaseWorker,
      cwd: "~/orca/workspaces/sample/style-reference-pipeline",
      worktree: "~/orca/workspaces/sample/style-reference-pipeline",
      scope: ["repo"],
      last_note: null,
      alerts: [],
    };
    const mock = createMockSupervisor(
      { ...runningStatus([leaseWorker]), project_id: "canonical-repo-id" },
      { wrk_lease_1: detail },
    );

    const host = await mount(
      <I18nProvider locale="en">
        <SupervisorView transport={mock.transport} projectId="worktree-folder-id" />
      </I18nProvider>,
    );
    await flush();

    // Live event keyed by canonical repo project_id matches even when UI opened a linked worktree.
    await emit(() =>
      mock.emitEvent(
        sampleAlert({
          seq: 77,
          project_id: "canonical-repo-id",
          worker_id: "wrk_lease_1",
          task: "style-reference-pipeline",
        }),
      ),
    );
    expect(host.querySelector('[data-alert-seq="77"]')).not.toBeNull();

    // Inspector shows em-dash for lease-tracked workers with no single PID.
    await click(host.querySelector('[data-inspect-worker="wrk_lease_1"]')!);
    await flush();
    const drawer = host.querySelector('[data-supervisor-drawer="wrk_lease_1"]');
    expect(drawer?.textContent).toContain("—");
  });

  it("collapses acknowledged watchdog alerts by default and shows only unacknowledged alerts at top level", async () => {
    const ackedAlert = sampleAlert({ seq: 11, acked: true, summary: "Old expired lease" });
    const unackedAlert = sampleAlert({ seq: 12, acked: false, summary: "Active scope violation" });
    const mock = createMockSupervisor(runningStatus([], [unackedAlert, ackedAlert]));

    const host = await mount(
      <I18nProvider locale="ko">
        <SupervisorView transport={mock.transport} />
      </I18nProvider>,
    );
    await flush();

    // Unacknowledged alert is visible in the main list.
    const mainList = host.querySelector('[data-supervisor-alert-list]')!;
    expect(mainList.querySelector('[data-alert-seq="12"]')).not.toBeNull();
    expect(mainList.querySelector('[data-alert-seq="11"]')).toBeNull();

    // Acknowledged alert is collapsed inside <details data-supervisor-acked-alerts> by default.
    const details = host.querySelector<HTMLDetailsElement>('[data-supervisor-acked-alerts]')!;
    expect(details.open).toBe(false);
    expect(details.querySelector("summary")?.textContent).toContain("확인된 과거 알림 (1건)");
    expect(details.querySelector('[data-alert-seq="11"]')).not.toBeNull();

    // Acknowledge the remaining alert -> unacknowledged empty note appears, both sit in collapsed details.
    await click(host.querySelector<HTMLElement>('[data-ack-alert="12"]')!);
    await flush();
    expect(host.querySelector('[data-supervisor-unacked-empty]')?.textContent).toContain(
      "미확인 워치독 알림이 없습니다.",
    );
    expect(details.querySelector("summary")?.textContent).toContain("확인된 과거 알림 (2건)");
  });
});
