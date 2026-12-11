import { badReply, type ActivitySnapshotDto } from "./projectActivity";
import type { Transport } from "./transport/types";

const RECENT_READ_MS = 5000;

export function createActivityReader(transport: Transport, projectId: string | null) {
  let last: { readonly value: ActivitySnapshotDto; readonly readAt: number } | undefined;
  let pending: Promise<ActivitySnapshotDto> | undefined;

  return {
    previous: () => last?.value,
    read(force = false): Promise<ActivitySnapshotDto> {
      if (projectId === null) return Promise.reject(badReply());
      if (pending) return pending;
      if (!force && last && performance.now() - last.readAt < RECENT_READ_MS) {
        return Promise.resolve(last.value);
      }
      pending = transport.projectActivity({ project_id: projectId, input: { kind: "snapshot" } }).then((reply) => {
        if (reply.kind !== "snapshot" || reply.project_id !== projectId) throw badReply();
        last = reply.state === "ready" ? { value: reply, readAt: performance.now() } : undefined;
        return reply;
      }).catch((error: unknown) => {
        last = undefined;
        throw error;
      }).finally(() => {
        pending = undefined;
      });
      return pending;
    },
  };
}

export type ActivityReader = ReturnType<typeof createActivityReader>;
