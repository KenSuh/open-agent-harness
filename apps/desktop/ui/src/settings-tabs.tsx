// 한국어: 앱 설정의 탭(일반·Jev·Gemini 연결) — 처음 연 탭만 그리고 읽으며, 한 번 연 탭은 설정을 떠날 때까지 그대로 두어 입력 중인 값과 연결 승인을 지킨다.
import { useEffect, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import { useT, type MessageId } from "./i18n";

export type SettingsTab = "general" | "jev" | "gemini";

const TABS: ReadonlyArray<{ readonly id: SettingsTab; readonly label: MessageId }> = [
  { id: "general", label: "General" },
  { id: "jev", label: "Jev" },
  { id: "gemini", label: "Gemini connection" },
];

/** A request to bring one part of a tab into view, such as the Jev key; a new `seq` is a new request. */
export interface SettingsFocus {
  readonly target: string;
  readonly seq: number;
}

/**
 * The Settings page as tabs. A tab's panel contents are mounted the first time it is chosen, so opening Settings reads only the
 * chosen tab. Once mounted it stays, hidden, until Settings is left: a key being typed and a connection being
 * approved survive a look at another tab, and leaving Settings drops them.
 */
export function SettingsTabs({ tab, onTab, focus, panels }: {
  tab: SettingsTab;
  onTab: (tab: SettingsTab) => void;
  focus: SettingsFocus | null;
  panels: Record<SettingsTab, () => ReactNode>;
}) {
  const t = useT();
  const [visited, setVisited] = useState<ReadonlySet<SettingsTab>>(() => new Set([tab]));
  if (!visited.has(tab)) setVisited(new Set(visited).add(tab));
  const tabs = useRef<Partial<Record<SettingsTab, HTMLButtonElement | null>>>({});
  const handled = useRef(0);

  useEffect(() => {
    if (!focus || focus.seq === handled.current) return;
    handled.current = focus.seq;
    const target = document.getElementById(focus.target);
    // A request for one control (the update's install button) lands on it while it can be pressed; otherwise on its part.
    const holder = target instanceof HTMLButtonElement && !target.disabled ? target : target?.closest<HTMLElement>("section") ?? target;
    if (!holder) return;
    if (!holder.hasAttribute("tabindex")) holder.tabIndex = -1;
    holder.scrollIntoView?.({ block: "start" });
    holder.focus({ preventScroll: true });
  }, [focus, tab]);

  const move = (event: KeyboardEvent<HTMLButtonElement>, index: number) => {
    const last = TABS.length - 1;
    const next = event.key === "ArrowRight" ? (index === last ? 0 : index + 1)
      : event.key === "ArrowLeft" ? (index === 0 ? last : index - 1)
      : event.key === "Home" ? 0
      : event.key === "End" ? last
      : null;
    if (next === null) return;
    event.preventDefault();
    const id = TABS[next]!.id;
    onTab(id);
    tabs.current[id]?.focus();
  };

  return (
    <div className="settings-tabs">
      <div className="settings-tablist" role="tablist" aria-label={t("Settings")}>
        {TABS.map((item, index) => (
          <button
            key={item.id}
            ref={(node) => {
              tabs.current[item.id] = node;
            }}
            type="button"
            role="tab"
            id={`settings-tab-${item.id}`}
            aria-selected={item.id === tab}
            aria-controls={`settings-panel-${item.id}`}
            tabIndex={item.id === tab ? 0 : -1}
            data-settings-tab={item.id}
            onClick={() => onTab(item.id)}
            onKeyDown={(event) => move(event, index)}
          >
            {t(item.label)}
          </button>
        ))}
      </div>
      {/* Every panel is in place, so each tab's aria-controls names a real element; only a visited one has contents. */}
      {TABS.map((item) => (
        <div
          key={item.id}
          role="tabpanel"
          id={`settings-panel-${item.id}`}
          aria-labelledby={`settings-tab-${item.id}`}
          className="settings-panel"
          data-settings-panel={item.id}
          data-visited={visited.has(item.id) ? "" : undefined}
          hidden={item.id !== tab}
        >
          {visited.has(item.id) ? panels[item.id]() : null}
        </div>
      ))}
    </div>
  );
}
