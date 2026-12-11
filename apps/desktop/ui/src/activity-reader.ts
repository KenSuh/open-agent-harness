import { badReply, type ActivitySnapshotDto } from "./projectActivity";
import type { Transport } from "./transport/types";

export function createActivityReader(transport: Transport, projectId: string | null) {
  let last: ActivitySnapshotDto | undefined;
  let pending: Promise<ActivitySnapshotDto> | undefined;
  let recheck: Promise<ActivitySnapshotDto> | undefined;

  function startRead(id: string): Promise<ActivitySnapshotDto> {
    pending = transport.projectActivity({ project_id: id, input: { kind: "snapshot" } }).then((reply) => {
      if (reply.kind !== "snapshot" || reply.project_id !== id) throw badReply();
      last = reply.state === "ready" ? reply : undefined;
      return reply;
    }).catch((error: unknown) => {
      last = undefined;
      throw error;
    }).finally(() => {
      pending = undefined;
    });
    return pending;
  }

  return {
    previous: () => last,
    read(force = false): Promise<ActivitySnapshotDto> {
      if (projectId === null) return Promise.reject(badReply());
      if (recheck) return recheck;
      if (!pending) return startRead(projectId);
      if (!force) return pending;

      const startRecheck = () => {
        recheck = undefined;
        return startRead(projectId);
      };
      recheck = pending.then(startRecheck, startRecheck);
      return recheck;
    },
  };
}

export type ActivityReader = ReturnType<typeof createActivityReader>;
