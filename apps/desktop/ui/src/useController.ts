// 한국어: 화면 상태와 동작(열기·새로고침·취소·설정 저장)을 한 곳에 모은 컨트롤러 훅. 제품 데이터는 전송 계층 응답만 쓴다.
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type {
  AppInfoDto,
  ErrorDto,
  NoticeDto,
  Progress,
  ProjectDto,
  RefreshDto,
  SettingsDto,
  SettingsEdit,
  TaskEvent,
  TaskStateName,
  Theme,
} from "./contract";
import { successMessage } from "./confirmation";
import {
  i18nFor,
  languageChoiceOf,
  resolveLocale,
  systemLanguages,
  type LanguageChoice,
  type MessageId,
  type MessageParams,
} from "./i18n";
import { toErrorDto, type Transport } from "./transport/types";
import { useAgents } from "./useAgents";
import { useSkillConfirmations, type CompletedOperation } from "./useApply";

/** The last press of Retry CLI setup: idle, running, or refused with core's error (cleared by the next press). */
export type CliRetry = { phase: "idle" | "busy" } | { phase: "error"; error: ErrorDto };

export type Load<T> =
  | { status: "loading" }
  | { status: "ready"; value: T }
  | { status: "error"; error: ErrorDto };

export interface RefreshTask {
  id: string | null;
  state: TaskStateName;
  progress: Progress | null;
}

export interface Toast {
  key: number;
  level: "info" | "warning" | "error";
  text: string;
  hint?: string | null;
}

type StoredToast = Toast & { readonly operation?: CompletedOperation };

const TOAST_MS = 6000;

/** One entry per notice id; a later list updates an earlier entry in place. */
function mergeNotices(...lists: ReadonlyArray<readonly NoticeDto[]>): NoticeDto[] {
  const byId = new Map<string, NoticeDto>();
  for (const list of lists) for (const notice of list) byId.set(notice.id, notice);
  return [...byId.values()];
}

export function useController(transport: Transport) {
  const [info, setInfo] = useState<Load<AppInfoDto>>({ status: "loading" });
  const [settings, setSettings] = useState<Load<SettingsDto>>({ status: "loading" });
  const [{ project, projectRevision }, setProjectRead] = useState<{ project: ProjectDto | null; projectRevision: number }>({
    project: null,
    projectRevision: 0,
  });
  const [projectBusy, setProjectBusy] = useState(false);
  const [eventNotices, setEventNotices] = useState<NoticeDto[]>([]);
  const [refresh, setRefresh] = useState<RefreshTask | null>(null);
  const [toasts, setToasts] = useState<StoredToast[]>([]);
  /** A language choice the settings store did not keep: it is used until the app closes, with the reason. */
  const [sessionLanguage, setSessionLanguage] = useState<{ choice: LanguageChoice; error: ErrorDto } | null>(null);
  /** The newest language choice while its save is on the way; it is what the screen shows until that save answers. */
  const [pendingLanguage, setPendingLanguage] = useState<LanguageChoice | null>(null);
  const languageSave = useRef(0);
  const settingsWrites = useRef<Promise<void>>(Promise.resolve());
  const toastKey = useRef(0);
  const refreshRunning = useRef(false);
  const refreshRun = useRef(0);
  const projectRef = useRef<ProjectDto | null>(null);
  const selectionRef = useRef(0);
  const [selectionGeneration, setSelectionGeneration] = useState(0);
  const projectReads = useRef(0);
  /** Counts settings reads and answered settings saves: a read is used only while it is still the newest of them. */
  const settingsReads = useRef(0);

  const language: LanguageChoice =
    pendingLanguage
    ?? sessionLanguage?.choice
    ?? (settings.status === "ready" ? languageChoiceOf(settings.value.ui.language) : "auto");
  const locale = resolveLocale(language, systemLanguages());
  // Messages made in callbacks use the language on screen when they are made.
  const say = useRef(i18nFor(locale).t);
  useEffect(() => {
    say.current = i18nFor(locale).t;
  }, [locale]);

  const pushToast = useCallback((toast: Omit<StoredToast, "key">) => {
    const key = ++toastKey.current;
    // An identical message already on screen is not stacked again.
    setToasts((current) => {
      const sameMessage = (item: StoredToast) => item.text === toast.text && item.level === toast.level;
      if (!toast.operation && current.some(sameMessage)) return current;
      return [...current.filter((item) => !sameMessage(item)), { ...toast, key }];
    });
    window.setTimeout(() => {
      setToasts((current) => current.filter((item) => item.key !== key));
    }, TOAST_MS);
  }, []);

  const notifySkill = useCallback(
    (operation: CompletedOperation) =>
      pushToast({ level: "info", text: say.current(...successMessage(operation.confirmation, operation.result)), operation }),
    [pushToast],
  );
  const { confirmations, inventoryRevision } = useSkillConfirmations(
    transport,
    projectRef,
    selectionRef,
    project?.id ?? null,
    selectionGeneration,
    notifySkill,
  );

  const dismissToast = useCallback((key: number) => {
    setToasts((current) => current.filter((item) => item.key !== key));
  }, []);

  const toastError = useCallback(
    (error: ErrorDto) => pushToast({ level: "error", text: `${error.code}: ${error.message}`, hint: error.hint }),
    [pushToast],
  );

  const agentNotify = useMemo(
    () => ({
      info: (id: MessageId, params?: MessageParams) => pushToast({ level: "info", text: say.current(id, params) }),
      error: toastError,
    }),
    [pushToast, toastError],
  );
  const agents = useAgents(transport, agentNotify);

  const applyProject = useCallback((project: ProjectDto | null, projectRevision: number) => {
    // A new project ID (including A to B to A) is a new selection; a same-project refresh keeps its generation.
    if (projectRef.current?.id !== project?.id) {
      selectionRef.current += 1;
      setSelectionGeneration(selectionRef.current);
    }
    projectRef.current = project;
    setProjectRead({ project, projectRevision });
  }, []);

  const readProject = useCallback(() => {
    const revision = ++projectReads.current;
    transport.projectCurrent().then(
      (next) => {
        if (revision === projectReads.current) applyProject(next, revision);
      },
      (error) => {
        if (revision === projectReads.current) toastError(toErrorDto(error));
      },
    );
  }, [transport, applyProject, toastError]);

  const notifyConfigUpgrade = useCallback((projectId: string, status: Pick<Toast, "level" | "text">) => {
    if (projectRef.current?.id !== projectId) return;
    pushToast(status);
    readProject();
  }, [pushToast, readProject]);

  /**
   * Follows one refresh task through a channel until its terminal event. A new start and a
   * restored task both go through start_refresh: core joins a running refresh and returns its id.
   */
  const followRefresh = useCallback(
    async (initial: RefreshTask) => {
      const run = ++refreshRun.current;
      const current = () => refreshRun.current === run;
      let settled = false;
      refreshRunning.current = true;
      setRefresh(initial);
      const finish = (state: TaskStateName): boolean => {
        if (settled || !current()) return false;
        settled = true;
        refreshRunning.current = false;
        setRefresh((task) => (task ? { ...task, state } : task));
        return true;
      };
      const onEvent = (event: TaskEvent<RefreshDto>) => {
        switch (event.event) {
          case "progress":
            if (!settled && current()) setRefresh((task) => (task ? { ...task, progress: event.data } : task));
            break;
          case "done":
            if (finish("done")) {
              pushToast({
                level: "info",
                text: say.current("Refreshed: {projects} project(s), {notices} notice(s).", {
                  projects: event.data.projects,
                  notices: event.data.notices,
                }),
              });
            }
            break;
          case "failed":
            if (finish("failed")) toastError(event.data);
            break;
          case "cancelled":
            if (finish("cancelled")) pushToast({ level: "info", text: say.current("Refresh cancelled.") });
            break;
        }
      };
      try {
        const id = await transport.startRefresh(onEvent);
        // The terminal event may arrive before this response; the id is still the task's id.
        if (current()) setRefresh((task) => (task ? { ...task, id } : task));
      } catch (error) {
        if (settled || !current()) return;
        settled = true;
        refreshRunning.current = false;
        setRefresh(null);
        toastError(toErrorDto(error));
      }
    },
    [transport, pushToast, toastError],
  );

  const loadInfo = useCallback(() => {
    setInfo({ status: "loading" });
    transport.appInfo().then(
      (value) => setInfo({ status: "ready", value }),
      (error) => setInfo({ status: "error", error: toErrorDto(error) }),
    );
  }, [transport]);

  // One retry of the managed hook CLI setup at a time; the native answer replaces the app information (and its notices).
  const cliRetryBusy = useRef(false);
  const [cliRetry, setCliRetry] = useState<CliRetry>({ phase: "idle" });
  const retryCliSetup = useCallback(() => {
    if (cliRetryBusy.current) return;
    cliRetryBusy.current = true;
    setCliRetry({ phase: "busy" });
    transport.retryCliSetup().then(
      (value) => {
        cliRetryBusy.current = false;
        setInfo({ status: "ready", value });
        setCliRetry({ phase: "idle" });
      },
      (error) => {
        cliRetryBusy.current = false;
        setCliRetry({ phase: "error", error: toErrorDto(error) });
      },
    );
  }, [transport]);

  const loadSettings = useCallback(() => {
    // The window can read twice at startup. A read that answers after a newer read, or after a save, holds an
    // older snapshot: used, it would put a saved choice back on screen while the settings file is right.
    const read = ++settingsReads.current;
    setSettings({ status: "loading" });
    transport.settingsGet().then(
      (value) => {
        if (read === settingsReads.current) setSettings({ status: "ready", value });
      },
      (error) => {
        if (read === settingsReads.current) setSettings({ status: "error", error: toErrorDto(error) });
      },
    );
  }, [transport]);

  useEffect(() => {
    loadInfo();
    loadSettings();
    // A reloaded webview shows tasks that are still running (C4 tasks_list) and joins the
    // running refresh so this webview receives its remaining events, including the terminal one.
    transport.tasksList().then(
      (tasks) => {
        const running = tasks.find((task) => task.kind === "refresh" && task.state === "running");
        if (running && !refreshRunning.current) {
          void followRefresh({ id: running.id, state: "running", progress: running.progress });
        }
      },
      (error) => toastError(toErrorDto(error)),
    );
  }, [transport, loadInfo, loadSettings, toastError, followRefresh]);

  useEffect(() => {
    let disposed = false;
    const unlisteners: Array<() => void> = [];
    const keep = (pending: Promise<() => void>) =>
      pending.then(
        (unlisten) => (disposed ? unlisten() : unlisteners.push(unlisten)),
        (error) => toastError(toErrorDto(error)),
      );
    keep(
      transport.onNotice((notice) => {
        setEventNotices((current) => mergeNotices(current, [notice]));
        pushToast({ level: notice.level === "warning" ? "warning" : "info", text: notice.message, hint: notice.hint });
      }),
    );
    void keep(
      transport.onScanChanged(() => {
        // Invalidation signal only: answer by calling a read command.
        readProject();
      }),
    ).then(() => {
      // A native restore can finish before the webview subscribes. Read after installing the listener.
      if (!disposed) readProject();
    });
    return () => {
      disposed = true;
      unlisteners.forEach((unlisten) => unlisten());
    };
  }, [transport, readProject, pushToast, toastError]);

  /** Opens the folder picker; resolves the project it opened, or `null` when it was cancelled or failed. */
  const openProject = useCallback(async (): Promise<ProjectDto | null> => {
    setProjectBusy(true);
    try {
      const opened = await transport.projectOpenDialog();
      if (opened) applyProject(opened, ++projectReads.current);
      return opened ?? null;
    } catch (error) {
      toastError(toErrorDto(error));
      return null;
    } finally {
      setProjectBusy(false);
    }
  }, [transport, applyProject, toastError]);

  /**
   * Opens a project core remembers, by its stored ID only. Resolves the project, or `null` when core refused it or
   * the request failed; the refusal is shown as it came.
   */
  const openRecent = useCallback(async (id: string): Promise<ProjectDto | null> => {
    setProjectBusy(true);
    try {
      const opened = await transport.projectOpenRecent({ id });
      applyProject(opened, ++projectReads.current);
      return opened;
    } catch (error) {
      toastError(toErrorDto(error));
      return null;
    } finally {
      setProjectBusy(false);
    }
  }, [transport, applyProject, toastError]);

  const startRefresh = useCallback(async () => {
    if (refreshRunning.current) return; // one running refresh at a time
    if (!projectRef.current) {
      pushToast({ level: "info", text: say.current("Open a project folder first.") });
      return;
    }
    await followRefresh({ id: null, state: "running", progress: null });
  }, [pushToast, followRefresh]);

  const cancelRefresh = useCallback(
    async (id: string) => {
      try {
        await transport.taskCancel(id);
      } catch (error) {
        toastError(toErrorDto(error));
      }
    },
    [transport, toastError],
  );

  /**
   * Every settings write of this window goes to core one at a time, in the order it was asked for. Each answer is
   * the whole settings file, so an answer that overtook a later write would put an old value back on screen; in
   * a queue no answer can overtake another.
   */
  const writeSettings = useCallback(
    (edits: SettingsEdit[], settled: (result: { next: SettingsDto } | { error: ErrorDto }) => void): Promise<void> => {
      const write = async () => {
        try {
          const next = await transport.settingsSet(edits);
          // The answer is the whole file after this save, so a read that began before it is older.
          settingsReads.current += 1;
          setSettings({ status: "ready", value: next });
          settled({ next });
        } catch (error) {
          settled({ error: toErrorDto(error) });
        }
      };
      settingsWrites.current = settingsWrites.current.then(write, write);
      return settingsWrites.current;
    },
    [transport],
  );

  const saveSettings = useCallback(
    (edits: SettingsEdit[]) =>
      writeSettings(edits, (result) => {
        if ("error" in result) toastError(result.error);
      }),
    [writeSettings, toastError],
  );

  const setTheme = useCallback((theme: Theme) => saveSettings([{ key: "ui.theme", value: theme }]), [saveSettings]);
  const dismissQuickStart = useCallback(
    () => saveSettings([{ key: "ui.quick_start_dismissed", value: true }]),
    [saveSettings],
  );

  /**
   * Saves the language like the theme, through settings_set. The choice shows at once. A core that does not keep
   * the key refuses it or answers without it: the choice is then used for this session and the Settings page says
   * it was not saved.
   */
  const setLanguage = useCallback(
    (choice: LanguageChoice) => {
      // Only the newest choice reports a result: an earlier save that answers later says nothing about it.
      const save = ++languageSave.current;
      setPendingLanguage(choice);
      return writeSettings([{ key: "ui.language", value: choice }], (result) => {
        if (save !== languageSave.current) return;
        setPendingLanguage(null);
        if ("error" in result) {
          setSessionLanguage({ choice, error: result.error });
        } else if (result.next.ui.language === choice) {
          setSessionLanguage(null);
        } else {
          setSessionLanguage({
            choice,
            error: { code: "UI_LANGUAGE_NOT_KEPT", message: "The settings store did not keep the language.", hint: null },
          });
        }
      });
    },
    [writeSettings],
  );

  // Startup notices from app_info stay visible across project reads; ids keep one entry each.
  const notices = mergeNotices(info.status === "ready" ? info.value.notices : [], project?.notices ?? [], eventNotices);

  return {
    info,
    settings,
    project,
    projectRevision,
    projectBusy,
    notices,
    refresh,
    toasts: toasts.filter(({ operation }) => !operation || confirmations.operations[operation.confirmation.destination] === operation),
    agents,
    reloadInfo: loadInfo,
    cliRetry,
    retryCliSetup,
    reloadSettings: loadSettings,
    notifyConfigUpgrade,
    openProject,
    openRecent,
    startRefresh,
    cancelRefresh,
    setTheme,
    language,
    locale,
    languageUnsaved: sessionLanguage?.error ?? null,
    setLanguage,
    dismissQuickStart,
    dismissToast,
    confirmations,
    inventoryRevision,
  };
}
