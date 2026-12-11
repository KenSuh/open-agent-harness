import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useT } from "./i18n";
import { Lifecycle, type LifecycleActivity, type LifecycleQuitDetails } from "./lifecycle";
import { preparationLabel, usePreparation } from "./project-setup";
import type { ProjectSetup } from "./projectSetup";
import type { ActivityReader } from "./activity-reader";
import type { LifecycleTransport } from "./transport/lifecycle";
import type { Transport } from "./transport/types";
import type { useController } from "./useController";

const ATTENTION_STATES = new Set<string>(["stale", "missing-evidence", "invalid"]);

async function readActivity(reader: ActivityReader, refresh = false): Promise<LifecycleActivity | null> {
  try {
    const data = await reader.read(refresh);
    if (data.state !== "ready" || data.truncated) return null;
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

export function DesktopLifecycle({ controller, setup, projectName, transport, native, activityReader, onObscureChange }: {
  controller: ReturnType<typeof useController>;
  setup: ProjectSetup;
  projectName: string | null;
  transport: Transport;
  native: LifecycleTransport;
  activityReader: ActivityReader;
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
    void readActivity(activityReader).then((activity) => {
      if (live) setRead({ generation, activity });
    });
    return () => { live = false; };
  }, [activityReader, projectId, generation]);
  const snapshot = read?.generation === generation ? read : null;
  const projectReading = projectRevision === 0;
  const boot = info.status === "loading" || settings.status === "loading" || projectReading;

  const readQuitDetails = async (): Promise<LifecycleQuitDetails> => {
    const { generation, project } = current.current;
    if (project === null) return { activity: null, nextProject: null };
    const [activity, recent] = await Promise.allSettled([
      readActivity(activityReader, true),
      transport.projectRecent(),
    ]);
    const same = current.current.generation === generation && current.current.project === project;
    return {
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
      startupReading={{
        agents: agents.status === "loading",
        preparation: projectReading || (projectId !== null && prep === undefined),
        activity: projectReading || (projectId !== null && snapshot === null),
      }}
      onCloseRequest={native.onCloseRequest}
      readQuitDetails={readQuitDetails}
      isWriting={native.isWriting}
      closeApp={native.closeApp}
      onObscureChange={onObscureChange}
    />
  );
}
