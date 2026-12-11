import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useT } from "./i18n";
import { Lifecycle, type LifecycleActivity, type LifecycleQuitState } from "./lifecycle";
import { preparationLabel, usePreparation } from "./project-setup";
import { overallOf, type ProjectSetup } from "./projectSetup";
import type { LifecycleTransport } from "./transport/lifecycle";
import type { Transport } from "./transport/types";
import type { useController } from "./useController";

const ATTENTION_STATES = new Set<string>(["stale", "missing-evidence", "invalid"]);

async function readActivity(transport: Transport, projectId: string | null): Promise<LifecycleActivity | null> {
  if (projectId === null) return null;
  try {
    const data = await transport.projectActivity({ project_id: projectId, input: { kind: "snapshot" } });
    if (data.kind !== "snapshot" || data.project_id !== projectId || data.state !== "ready" || data.truncated) {
      return null;
    }
    if (data.gates.some(({ state }) => state === "unavailable")) return null;
    return {
      active: data.sessions.filter(({ state }) => state === "active").length,
      running: data.gates.filter(({ state }) => state === "running").length,
      failed: data.gates.filter(({ state }) => state === "failed").length,
      pending: data.gates.filter(({ state }) => state === "pending").length,
      landing: data.gates.filter(({ state }) => state === "landing").length,
      attention: data.gates.filter(({ state }) => ATTENTION_STATES.has(state)).length,
    };
  } catch {
    return null;
  }
}

export function DesktopLifecycle({ controller, setup, projectName, transport, native, onObscureChange }: {
  controller: ReturnType<typeof useController>;
  setup: ProjectSetup;
  projectName: string | null;
  transport: Transport;
  native: LifecycleTransport;
  onObscureChange: (obscured: boolean) => void;
}) {
  const t = useT();
  const { agents: { agents }, confirmations: { selection }, info, settings, projectRevision } = controller;
  const { project: projectId, generation } = selection;
  const prep = usePreparation(setup, projectId);
  const [read, setRead] = useState<{ generation: number; activity: LifecycleActivity | null } | null>(null);
  const current = useRef(selection);
  useLayoutEffect(() => {
    current.current = { project: projectId, generation };
  }, [projectId, generation]);
  useEffect(() => {
    if (projectId === null) return;
    let live = true;
    void readActivity(transport, projectId).then((activity) => {
      if (live) setRead({ generation, activity });
    });
    return () => { live = false; };
  }, [transport, projectId, generation]);
  const snapshot = read?.generation === generation ? read : null;
  const prepareState = overallOf(prep);
  const boot = info.status === "loading" || settings.status === "loading" || agents.status === "loading"
    || projectRevision === 0
    || (projectId !== null && (!snapshot || !prep || prepareState === "checking"));

  const loadQuitState = async (): Promise<LifecycleQuitState> => {
    const { generation, project } = current.current;
    const [writing, activity, recent] = await Promise.allSettled([
      native.isWriting(),
      readActivity(transport, project),
      transport.projectRecent(),
    ]);
    const same = current.current.generation === generation && current.current.project === project;
    return {
      writing: writing.status === "fulfilled" ? writing.value : null,
      activity: same && activity.status === "fulfilled" ? activity.value : null,
      nextProject: same && recent.status === "fulfilled" && recent.value[0]?.id === project ? projectName : null,
    };
  };

  return (
    <Lifecycle
      version={info.status === "ready" ? info.value.version : null}
      boot={boot}
      project={projectName === null ? null : { name: projectName, restored: true }}
      agents={agents.status === "ready" ? {
        installed: agents.value.filter(({ installed }) => installed).length, total: agents.value.length,
      } : null}
      preparation={prep ? preparationLabel(prep, t) : null}
      activity={snapshot?.activity ?? null}
      onCloseRequest={native.onCloseRequest}
      loadQuitState={loadQuitState}
      closeApp={native.closeApp}
      onObscureChange={onObscureChange}
    />
  );
}
