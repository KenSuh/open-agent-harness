// 한국어: 선택한 에이전트의 설치·업데이트·모델 선택 패널 — 사람이 누를 때만 설치·업데이트·모델 저장을 요청하고, 결과와 실패를 그 카드 안에 글자로 보인다. 명령 출력은 보이지 않는다.
import { useEffect, useId } from "react";
import type { AgentMaintenanceReason, AgentMaintenanceResult, AgentStatusDto, ErrorDto } from "./contract";
import { rich, useT, type MessageId, type Translate } from "./i18n";
import type { Transport } from "./transport/types";
import {
  checkUpdate,
  currentUpdate,
  installOrUpdate,
  listModels,
  saveModel,
  selectModel,
  useAgentWork,
  type AgentWorkStore,
  type InstallVerification,
  type NextAction,
  type Pending,
} from "./agentWork";

/** Core's bounded reasons, in a sentence each. A reason this window does not know gets a plain sentence, not core's text. */
const MAINTENANCE_REASON: Record<AgentMaintenanceReason, MessageId> = {
  "manager-unavailable": "No supported installation method for this agent was found on this computer.",
  "distribution-unverified": "OAH could not confirm an official distribution for this agent.",
  installed: "The agent is already installed.",
  "not-installed": "The agent is not installed.",
  "update-check-failed": "Checking for an update did not finish.",
  "update-offer-stale": "This update offer is no longer current. Choose Check again to see whether an update is available.",
  "installer-failed": "The installer did not finish, so nothing was confirmed.",
  "install-unconfirmed": "The installer finished. OAH could not confirm the expected installation. Use Rescan agents to check again.",
  "models-unavailable": "This agent does not offer a model list OAH can read.",
  "model-list-failed": "Reading the model list did not finish.",
  "model-write-unavailable": "This agent has no supported setting OAH can save a model to.",
  "model-save-failed": "The model choice could not be saved.",
  "operation-in-progress": "Another install or update is running. Try again when it ends.",
};

function reasonText(result: AgentMaintenanceResult, t: Translate): string {
  const id = result.reason ? MAINTENANCE_REASON[result.reason] : undefined;
  return id ? t(id) : t("The request did not finish.");
}

/** A refused or failed request: what it means, and core's code as it came. */
function ErrorLine({ error }: { error: ErrorDto }) {
  const t = useT();
  return <>{rich(t("The request did not finish ({code})."), { code: <span translate="no">{error.code}</span> })}</>;
}

const version = (value: string) => <span translate="no">{value}</span>;

function UpdateLine({ agent, state }: { agent: AgentStatusDto; state: Pending<AgentMaintenanceResult> }) {
  const t = useT();
  switch (state.status) {
    case "idle":
      return <>{t("Updates have not been checked.")}</>;
    case "running":
      return <>{t("Checking for updates…")}</>;
    case "error":
      return <ErrorLine error={state.error} />;
    case "answered": {
      const result = state.value;
      const current = result.current_version ?? agent.version;
      if (result.state === "available" && result.available_version) {
        const available = version(result.available_version);
        return <>
          {current
            ? rich(t("Update available: {available} (installed: {current})."), { available, current: version(current) })
            : rich(t("Update available: {available}."), { available })}
          {result.update_offer?.mode === "homebrew-current" && <> {t("Homebrew installs the version it offers when the update runs.")}</>}
        </>;
      }
      if (result.state === "up-to-date") {
        return current ? <>{rich(t("Up to date ({current})."), { current: version(current) })}</> : <>{t("Up to date.")}</>;
      }
      if (result.reason === "update-offer-stale") return <>{reasonText(result, t)}</>;
      if (result.state === "unavailable") return <>{t("Updates cannot be checked here.")} {reasonText(result, t)}</>;
      return <>{t("The update check did not finish.")} {reasonText(result, t)}</>;
    }
  }
}

function OperationLine({ agent, action, state, verification }: {
  agent: AgentStatusDto;
  action: "install" | "update";
  state: Pending<AgentMaintenanceResult>;
  verification: InstallVerification | null;
}) {
  const t = useT();
  if (state.status === "idle") return null;
  if (state.status === "running") {
    return <>{action === "install" ? t("Installing {name}…", { name: agent.name }) : t("Updating {name}…", { name: agent.name })}</>;
  }
  if (state.status === "error") return <ErrorLine error={state.error} />;
  const result = state.value;
  if (result.reason === "install-unconfirmed") {
    return <>{reasonText(result, t)}</>;
  }
  if (result.state !== "done") {
    const lead = action === "install" ? t("The install did not finish.") : t("The update did not finish.");
    return <>{lead} {reasonText(result, t)}</>;
  }
  const finished = action === "install" ? t("The installer finished.") : t("The update finished.");
  if (!verification || verification.status === "running") {
    return <>{finished} {t("OAH is checking {name} on this computer again.", { name: agent.name })}</>;
  }
  if (verification.status === "found") {
    const current = verification.version ?? result.current_version;
    return current
      ? <>{finished} {rich(t("A new check found {name} on this computer: {version}."), { name: agent.name, version: version(current) })}</>
      : <>{finished} {t("A new check found {name} on this computer.", { name: agent.name })}</>;
  }
  if (verification.status === "missing") {
    return <>{finished} {t("A new check did not find {name} on this computer.", { name: agent.name })}</>;
  }
  return <>{finished} {t("The follow-up check did not finish. Use Rescan agents to check again.")}</>;
}

function operationTone(state: Pending<AgentMaintenanceResult> | undefined, verification?: InstallVerification | null): string {
  if (verification?.status === "running") return "neutral";
  if (verification?.status === "missing" || verification?.status === "failed") return "bad";
  if (!state || state.status === "idle" || state.status === "running") return "neutral";
  if (state.status === "error") return "bad";
  return state.value.state === "done" || state.value.state === "up-to-date"
    ? "good" : state.value.state === "unavailable" ? "neutral" : "bad";
}

function ModelChoice({ agent, store, transport, primary }: {
  agent: AgentStatusDto;
  store: AgentWorkStore;
  transport: Transport;
  primary: boolean;
}) {
  const t = useT();
  const work = useAgentWork(store, agent.id);
  const pickerId = useId();
  const noteId = useId();
  const models = work.models;
  const save = work.save;
  const saving = save?.state.status === "running";
  const read = () => void listModels(store, transport, agent.id);
  if (models.status === "idle") {
    return (
      <div className="model-choice">
        <p className="muted" id={noteId}>{t("Lists the models {name} offers. Nothing changes until you choose Use this model.", { name: agent.name })}</p>
        <button type="button" aria-describedby={noteId} onClick={read}>{t("Show models")}</button>
      </div>
    );
  }
  if (models.status === "running") return <div className="model-choice"><p role="status">{t("Reading the model list…")}</p></div>;
  if (models.status === "error") {
    return (
      <div className="model-choice">
        <p role="status" className="maintenance-line" data-tone="bad"><ErrorLine error={models.error} /></p>
        <button type="button" onClick={read}>{t("Read the models again")}</button>
      </div>
    );
  }
  const answer = models.value;
  if (answer.state !== "ready") {
    return (
      <div className="model-choice">
        <p role="status" className="maintenance-line" data-tone={answer.state === "unavailable" ? "neutral" : "bad"}>{reasonText(answer, t)}</p>
        <button type="button" onClick={read}>{t("Read the models again")}</button>
      </div>
    );
  }
  const list = answer.models ?? [];
  const current = answer.current_model ?? "";
  const picked = work.selection;
  const canSave = answer.model_configurable !== false;
  const blocked = saving || picked === "" || picked === current || !canSave;
  const saveLine = (() => {
    if (!save) return null;
    if (save.state.status === "running") return t("Saving the model choice…");
    if (save.state.status === "error") return <ErrorLine error={save.state.error} />;
    if (save.state.status === "answered") {
      return save.state.value.state === "done"
        ? rich(t("Saved {model} in {name}'s user settings."), { name: agent.name, model: <code translate="no">{save.state.value.current_model ?? save.model}</code> })
        : reasonText(save.state.value, t);
    }
    return null;
  })();
  return (
    <div className="model-choice" data-models={list.length}>
      <p data-fact="current-model">
        {current
          ? rich(t("Current model: {model}"), { model: <code translate="no">{current}</code> })
          : t("{name} did not report a current model.", { name: agent.name })}
      </p>
      {list.length === 0 ? (
        <p>{t("{name} returned no models.", { name: agent.name })}</p>
      ) : (
        <div className="model-picker">
          <label htmlFor={pickerId}>{t(canSave ? "Model for {name}" : "Models reported by {name}", { name: agent.name })}</label>
          <select id={pickerId} value={picked} translate="no" disabled={saving}
            onChange={(event) => selectModel(store, agent.id, event.currentTarget.value)}>
            <option value="" disabled>{t("Choose a model")}</option>
            {list.map((model) => (
              <option key={model.id} value={model.id}>
                {model.recommended ? t("{model} (recommended)", { model: model.id }) : model.id}
              </option>
            ))}
          </select>
          {canSave && <button type="button" className={primary ? "agent-primary" : undefined} aria-disabled={blocked ? "true" : undefined}
            onClick={() => {
              if (!blocked) void saveModel(store, transport, agent.id, picked);
            }}>
            {t("Use this model")}
          </button>}
        </div>
      )}
      <p role="status" className="maintenance-line" data-tone={operationTone(save?.state)}>
        {saveLine ?? (!canSave
          ? t("This agent has no supported setting OAH can save a model to.")
          : list.length > 0 && picked !== "" && picked === current ? t("This is the current model.") : "")}
      </p>
      <button type="button" className="link-button" onClick={read} disabled={saving}>{t("Read the models again")}</button>
    </div>
  );
}

export interface MaintenanceProps {
  agent: AgentStatusDto;
  store: AgentWorkStore;
  transport: Transport;
  /** The selected card's one prominent action, so this panel knows whether its button carries it. */
  next: NextAction;
  onChecked: () => void;
}

export function AgentMaintenance({ agent, store, transport, next, onChecked }: MaintenanceProps) {
  const t = useT();
  const titleId = useId();
  const work = useAgentWork(store, agent.id);
  const { installed } = agent;
  const op = work.operation;
  const busy = op?.state.status === "running" || op?.verification?.status === "running";
  useEffect(() => {
    if (agent.installed && !busy && currentUpdate(agent, store.get(agent.id)).status === "idle") {
      void checkUpdate(store, transport, agent);
    }
  }, [agent, busy, store, transport]);

  const update = currentUpdate(agent, work);
  const available = update.status === "answered" && update.value.state === "available" ? update.value : null;
  const offer = available?.available_version && available.update_offer
    ? { ...available.update_offer, version: available.available_version } : null;
  const failedInstall = op?.action === "install" && op.state.status !== "running"
    && !(op.state.status === "answered" && op.state.value.state === "done");

  return (
    <section className="agent-maintenance" aria-labelledby={titleId} data-maintenance={agent.id}>
      <h3 id={titleId}>{t("Install and update")}</h3>
      {installed ? (
        <div className="maintenance-row">
          <p className="maintenance-line" role="status" data-fact="update">
            <UpdateLine agent={agent} state={update} />
          </p>
          <div className="maintenance-actions">
            {offer ? (
              <button type="button" className={next === "update" ? "agent-primary" : undefined} aria-disabled={busy ? "true" : undefined}
                data-action="update"
                onClick={() => void installOrUpdate(store, transport, { agent: agent.id, action: "update", update_offer: offer.id }, onChecked)}>
                {offer.mode === "homebrew-current"
                  ? t("Update using Homebrew")
                  : rich(t("Update to {version}"), { version: version(offer.version) })}
              </button>
            ) : null}
            <button type="button" className={next === "update" && !offer ? "agent-primary" : undefined}
              disabled={update.status === "running" || busy} onClick={() => void checkUpdate(store, transport, agent)}>
              {update.status === "idle" ? t("Check for updates") : t("Check again")}
            </button>
          </div>
        </div>
      ) : (
        <div className="maintenance-row">
          <p className="muted">{t("OAH can run the official installer for {name} on this computer. It installs only when you choose Install.", { name: agent.name })}</p>
          <div className="maintenance-actions">
            <button type="button" className={next === "install" ? "agent-primary" : undefined} aria-disabled={busy ? "true" : undefined}
              data-action="install"
              onClick={() => void installOrUpdate(store, transport, { agent: agent.id, action: "install" }, onChecked)}>
              {failedInstall ? t("Try installing again") : t("Install {name}", { name: agent.name })}
            </button>
          </div>
        </div>
      )}
      <p className="maintenance-line" role="status" data-fact="operation" data-tone={operationTone(op?.state, op?.verification)}>
        {op ? <OperationLine agent={agent} action={op.action} state={op.state} verification={op.verification} /> : null}
      </p>
      {installed ? <ModelChoice agent={agent} store={store} transport={transport} primary={next === "use-model"} /> : null}
    </section>
  );
}
