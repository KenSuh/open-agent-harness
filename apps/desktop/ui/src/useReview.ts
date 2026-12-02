// 한국어: Explore 검토 상태 훅 — 스킬 폴더는 start_review 로, 저장소 링크는 start_skill_discovery 로 보내고 작업 채널의 이벤트를 한 실행에만 귀속시킨다. 링크가 이름 붙인 브랜치·태그·커밋은 core 에 그대로 넘겨 기본 브랜치 커밋인지 확인받는다.
import { useCallback, useEffect, useRef, useState } from "react";
import type { ErrorDto, Progress, ReviewResultDto, SkillCandidatesDto, TaskEvent } from "./contract";
import { toErrorDto, type Transport } from "./transport/types";

export interface ReviewTarget {
  repo: string;
  path: string;
  /**
   * The branch, tag or commit a pasted link named, or the commit a repository listing was made at. Core reviews it
   * only when it is the default branch's current commit; absent, the default branch is reviewed.
   */
  ref?: string | null;
}

/** A repository to look for skill folders in. */
export interface RepositoryTarget {
  repo: string;
  ref: string | null;
}

export type ReviewState =
  | { phase: "idle" }
  | { phase: "running"; target: ReviewTarget; id: string | null; progress: Progress | null; cancelling: boolean }
  | { phase: "done"; target: ReviewTarget; result: ReviewResultDto }
  | { phase: "failed"; target: ReviewTarget; error: ErrorDto }
  | { phase: "cancelled"; target: ReviewTarget };

export type DiscoveryState =
  | { phase: "idle" }
  | { phase: "running"; target: RepositoryTarget; id: string | null; progress: Progress | null; cancelling: boolean }
  | { phase: "done"; target: RepositoryTarget; found: SkillCandidatesDto }
  | { phase: "failed"; target: RepositoryTarget; error: ErrorDto }
  | { phase: "cancelled"; target: RepositoryTarget };

/** `owner/repo/folder` (the folder may be nested), or the reason the text is not that shape. */
export function parseTarget(input: string): { ok: true; target: ReviewTarget } | { ok: false; message: string } {
  const text = input.trim();
  const parts = text.split("/");
  if (parts.length < 3 || parts.some((part) => part === "" || /\s/.test(part))) {
    return { ok: false, message: "Enter a GitHub skill folder as owner/repo/folder, for example owner/repo/skills/my-skill." };
  }
  return { ok: true, target: { repo: parts.slice(0, 2).join("/"), path: parts.slice(2).join("/") } };
}

export function useReview(transport: Transport) {
  const [state, setState] = useState<ReviewState>({ phase: "idle" });
  const [discovery, setDiscovery] = useState<DiscoveryState>({ phase: "idle" });
  const [cancelError, setCancelError] = useState<ErrorDto | null>(null);
  const run = useRef(0);
  const running = useRef(false);

  // Events that arrive after the page is gone belong to no run.
  useEffect(
    () => () => {
      run.current += 1;
    },
    [],
  );

  /** Reviews one skill folder. A folder picked from a repository listing keeps that listing on screen. */
  const submit = useCallback(
    async (target: ReviewTarget, fromListing = false) => {
      if (running.current) return; // one review or listing at a time
      const mine = ++run.current;
      const owns = () => run.current === mine;
      let settled = false;
      running.current = true;
      if (!fromListing) setDiscovery({ phase: "idle" });
      setState({ phase: "running", target, id: null, progress: null, cancelling: false });
      const finish = (next: ReviewState): void => {
        if (settled || !owns()) return;
        settled = true;
        running.current = false;
        setState(next);
      };
      const onEvent = (event: TaskEvent<ReviewResultDto>) => {
        switch (event.event) {
          case "progress":
            if (!settled && owns()) {
              setState((s) => (s.phase === "running" ? { ...s, progress: event.data } : s));
            }
            break;
          case "done":
            finish({ phase: "done", target, result: event.data });
            break;
          case "failed":
            finish({ phase: "failed", target, error: event.data });
            break;
          case "cancelled":
            finish({ phase: "cancelled", target });
            break;
        }
      };
      try {
        const { repo, path, ref } = target;
        const id = await transport.startReview({ spec: ref ? { repo, path, ref } : { repo, path } }, onEvent);
        // The terminal event may arrive before this response; the id is still the task's id.
        if (!settled && owns()) setState((s) => (s.phase === "running" ? { ...s, id } : s));
      } catch (error) {
        finish({ phase: "failed", target, error: toErrorDto(error) });
      }
    },
    [transport],
  );

  /** Lists a repository's skill folders. With exactly one in a complete, unlimited listing, reviews it at the listed commit. */
  const discover = useCallback(
    async (target: RepositoryTarget) => {
      if (running.current) return;
      const mine = ++run.current;
      const owns = () => run.current === mine;
      let settled = false;
      running.current = true;
      setState({ phase: "idle" });
      setDiscovery({ phase: "running", target, id: null, progress: null, cancelling: false });
      const finish = (next: DiscoveryState): boolean => {
        if (settled || !owns()) return false;
        settled = true;
        running.current = false;
        setDiscovery(next);
        return true;
      };
      const onEvent = (event: TaskEvent<SkillCandidatesDto>) => {
        switch (event.event) {
          case "progress":
            if (!settled && owns()) {
              setDiscovery((s) => (s.phase === "running" ? { ...s, progress: event.data } : s));
            }
            break;
          case "done": {
            const found = event.data;
            // A listing that may be missing folders offers its one folder as a choice instead, and a repository that is
            // also a plugin waits for the person to choose between the plugin and the folder.
            const plugin = (found.plugin_agents ?? []).length > 0;
            const only = found.candidates.length === 1 && !found.incomplete && !found.limited && !plugin ? found.candidates[0] : undefined;
            // The review is pinned to the listed commit, so it reviews the folder the listing showed or nothing.
            if (finish({ phase: "done", target, found }) && only !== undefined) {
              void submit({ repo: found.repo, path: only, ref: found.commit }, true);
            }
            break;
          }
          case "failed":
            finish({ phase: "failed", target, error: event.data });
            break;
          case "cancelled":
            finish({ phase: "cancelled", target });
            break;
        }
      };
      try {
        const { repo, ref } = target;
        const id = await transport.startSkillDiscovery(ref ? { repo, ref } : { repo }, onEvent);
        if (!settled && owns()) setDiscovery((s) => (s.phase === "running" ? { ...s, id } : s));
      } catch (error) {
        finish({ phase: "failed", target, error: toErrorDto(error) });
      }
    },
    [transport, submit],
  );

  const cancel = useCallback(async () => {
    const reviewing = state.phase === "running";
    const active = reviewing ? state : discovery.phase === "running" ? discovery : null;
    if (active === null || active.id === null || active.cancelling) return;
    const { id } = active;
    const mine = run.current;
    const mark = (cancelling: boolean) => {
      if (reviewing) setState((s) => (s.phase === "running" ? { ...s, cancelling } : s));
      else setDiscovery((s) => (s.phase === "running" ? { ...s, cancelling } : s));
    };
    mark(true);
    try {
      await transport.taskCancel(id);
    } catch (error) {
      if (run.current !== mine || !running.current) return; // a rejection belongs to the task that started it
      mark(false);
      // A failed cancel leaves the task running; say why next to it.
      setCancelError(toErrorDto(error));
    }
  }, [state, discovery, transport]);

  useEffect(() => {
    if (state.phase !== "running" && discovery.phase !== "running") setCancelError(null);
  }, [state.phase, discovery.phase]);

  return { state, discovery, submit, discover, cancel, cancelError };
}
