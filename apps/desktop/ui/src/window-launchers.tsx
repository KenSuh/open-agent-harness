// 한국어: 제목 줄의 그래프 창 버튼 — 아이콘만 보이고 마우스·키보드 초점에서 이름 툴팁을 띄우며, 위키·DB 그래프 창을 native graph_open 으로 연다. 실패는 버튼 옆에 알린다.
import { useId, useRef, useState } from "react";
import type { ErrorDto, Theme } from "./contract";
import { Icon, type IconName } from "./icons";
import { CoreText, useI18n, type MessageId } from "./i18n";
import { toErrorDto, type GraphOpenReq, type Transport } from "./transport/types";

type GraphKind = GraphOpenReq["kind"];

const LAUNCHERS: ReadonlyArray<{ readonly kind: GraphKind; readonly icon: IconName; readonly label: MessageId }> = [
  { kind: "wiki", icon: "note-graph", label: "Wiki graph" },
  { kind: "database", icon: "database", label: "Database map" },
];

const FAILED: Record<GraphKind, MessageId> = {
  wiki: "The Wiki graph window could not open.",
  database: "The Database map window could not open.",
};

/** The main window's theme in the words the graph window takes: Auto follows the system. */
export function graphTheme(theme: Theme): GraphOpenReq["theme"] {
  return theme === "light" || theme === "dark" ? theme : "system";
}

/**
 * The two graph window buttons. Each opens its own window, or brings the open one forward; the main window, its page
 * and anything typed in it stay as they are. A failed launch is said beside the buttons until dismissed.
 */
export function WindowLaunchers({ transport, theme }: { transport: Transport; theme: Theme }) {
  const { t, locale } = useI18n();
  const [failure, setFailure] = useState<{ kind: GraphKind; error: ErrorDto } | null>(null);
  const [opening, setOpening] = useState<GraphKind | null>(null);
  const launches = useRef(0);
  const open = async (kind: GraphKind) => {
    const launch = ++launches.current;
    setFailure(null);
    setOpening(kind);
    try {
      await transport.graphOpen({ kind, locale, theme: graphTheme(theme) });
    } catch (raw) {
      if (launch === launches.current) setFailure({ kind, error: toErrorDto(raw) });
    } finally {
      if (launch === launches.current) setOpening(null);
    }
  };
  return (
    <div className="window-launchers" role="group" aria-label={t("Graph windows")}>
      {LAUNCHERS.map((item) => (
        <Launcher key={item.kind} kind={item.kind} icon={item.icon} label={t(item.label)} busy={opening === item.kind}
          onOpen={() => void open(item.kind)} />
      ))}
      {failure ? (
        <div className="launcher-error" role="alert" data-launch-failed={failure.kind}>
          <p>
            <strong>{t(FAILED[failure.kind])}</strong>{" "}
            <CoreText text={failure.error.message} />
            {failure.error.hint ? (
              <>
                {" "}
                <CoreText text={failure.error.hint} />
              </>
            ) : null}{" "}
            <span className="muted" translate="no">{failure.error.code}</span>
          </p>
          <button type="button" aria-label={t("Dismiss message")} onClick={() => setFailure(null)}>
            ×
          </button>
        </div>
      ) : null}
    </div>
  );
}

/**
 * An icon-only button named by its tooltip. The tooltip shows on hover and on keyboard focus, stays while the pointer
 * is over it, and Escape hides it without moving focus.
 */
function Launcher({ kind, icon, label, busy, onOpen }: {
  kind: GraphKind; icon: IconName; label: string; busy: boolean; onOpen: () => void;
}) {
  const tipId = useId();
  const [dismissed, setDismissed] = useState(false);
  return (
    <span className="launcher" data-tip-dismissed={dismissed ? "" : undefined} onMouseEnter={() => setDismissed(false)}>
      <button
        type="button"
        className="icon-launcher"
        id={`graph-launch-${kind}`}
        data-graph={kind}
        aria-labelledby={tipId}
        aria-busy={busy || undefined}
        onFocus={() => setDismissed(false)}
        onKeyDown={(event) => {
          if (event.key === "Escape" && !dismissed) {
            event.preventDefault();
            setDismissed(true);
          }
        }}
        onClick={onOpen}
      >
        <Icon name={icon} size={18} />
      </button>
      <span className="launcher-tip" role="tooltip" id={tipId}>
        {label}
      </span>
    </span>
  );
}
