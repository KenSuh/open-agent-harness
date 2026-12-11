// 한국어: 선 아이콘 — Fable 시안의 직접 그린 아이콘 묶음(24 격자, 잉크 선)을 그대로 옮겨 오고 이름으로 쓴다.
import type { CSSProperties } from "react";

/** Each icon's path data, from the Fable mock's sprite (drawn for OAH; see assets/ATTRIBUTION.md). */
const PATHS = {
  "check": "<path d=\"M5 12.5l4.5 4.5L19 7.5\"/>",
  "alert": "<path d=\"M12 6.5v7M12 17.2v.3\"/>",
  "x": "<path d=\"M6.5 6.5l11 11M17.5 6.5l-11 11\"/>",
  "minus": "<path d=\"M6.5 12h11\"/>",
  "dots": "<path d=\"M6 12h.01M12 12h.01M18 12h.01\"/>",
  "ring": "<path d=\"M12 5.5a6.5 6.5 0 1 0 0 13a6.5 6.5 0 1 0 0-13\"/>",
  "clock": "<path d=\"M12 4a8 8 0 1 0 0 16a8 8 0 1 0 0-16M12 8v4.5l3 2\"/>",
  "refresh": "<path d=\"M20 11a8 8 0 0 0-14.3-4.3L4 8.5M4 4.5v4h4M4 13a8 8 0 0 0 14.3 4.3l1.7-1.8M20 19.5v-4h-4\"/>",
  "external": "<path d=\"M14 5h5v5M19 5l-8 8M11 7H6.5A1.5 1.5 0 0 0 5 8.5v9A1.5 1.5 0 0 0 6.5 19h9a1.5 1.5 0 0 0 1.5-1.5V13\"/>",
  "copy": "<path d=\"M10.5 9h8A1.5 1.5 0 0 1 20 10.5v8a1.5 1.5 0 0 1-1.5 1.5h-8A1.5 1.5 0 0 1 9 18.5v-8A1.5 1.5 0 0 1 10.5 9zM5 15V6.5A1.5 1.5 0 0 1 6.5 5H15\"/>",
  "back": "<path d=\"M15 6l-6 6 6 6\"/>",
  "right": "<path d=\"M9 6l6 6-6 6\"/>",
  "home": "<path d=\"M4 11l8-7 8 7M6 10v9.5h12V10\"/>",
  "folder": "<path d=\"M3.5 7.5A1.5 1.5 0 0 1 5 6h4l2 2.5h8A1.5 1.5 0 0 1 20.5 10v8a1.5 1.5 0 0 1-1.5 1.5H5A1.5 1.5 0 0 1 3.5 18z\"/>",
  "book": "<path d=\"M4 5.5c3-1 5.5-.5 8 1 2.5-1.5 5-2 8-1V18c-3-1-5.5-.5-8 1-2.5-1.5-5-2-8-1zM12 6.5V19\"/>",
  "map": "<path d=\"M6 4.7a2.3 2.3 0 1 0 0 4.6a2.3 2.3 0 1 0 0-4.6M18 4.7a2.3 2.3 0 1 0 0 4.6a2.3 2.3 0 1 0 0-4.6M12 14.7a2.3 2.3 0 1 0 0 4.6a2.3 2.3 0 1 0 0-4.6M7 9.1l3.9 5.9M17 9.1l-3.9 5.9M8.3 7h7.4\"/>",
  "lock": "<path d=\"M6.5 11h11A1.5 1.5 0 0 1 19 12.5v6a1.5 1.5 0 0 1-1.5 1.5h-11A1.5 1.5 0 0 1 5 18.5v-6A1.5 1.5 0 0 1 6.5 11zM8 11V8a4 4 0 0 1 8 0v3\"/>",
  "clipboard": "<path d=\"M7 5h10a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2zM9 5V3.5h6V5M8.5 13l2.2 2.2L15.5 10.5\"/>",
  "flow": "<path d=\"M4.5 4h5A1.5 1.5 0 0 1 11 5.5v2A1.5 1.5 0 0 1 9.5 9h-5A1.5 1.5 0 0 1 3 7.5v-2A1.5 1.5 0 0 1 4.5 4zM14.5 15h5a1.5 1.5 0 0 1 1.5 1.5v2a1.5 1.5 0 0 1-1.5 1.5h-5a1.5 1.5 0 0 1-1.5-1.5v-2a1.5 1.5 0 0 1 1.5-1.5zM11 6.5h3a3 3 0 0 1 3 3V15\"/>",
  "search": "<path d=\"M11 5a6 6 0 1 0 0 12a6 6 0 1 0 0-12M20 20l-4.6-4.6\"/>",
  "skill": "<path d=\"M12 3.5l8 4.5-8 4.5L4 8zM4 12.5l8 4.5 8-4.5M4 16.5l8 4.5 8-4.5\"/>",
  "plug": "<path d=\"M9 3v5M15 3v5M6 8h12v3a6 6 0 0 1-12 0zM12 17v4\"/>",
  "bot": "<path d=\"M8 8h8a3 3 0 0 1 3 3v5a3 3 0 0 1-3 3H8a3 3 0 0 1-3-3v-5a3 3 0 0 1 3-3zM12 4v4M9.5 13.5h.01M14.5 13.5h.01\"/>",
  "gear": "<path d=\"M5 7h7M18.5 7h.5M5 17h.5M12 17h7M15.5 4.5a2.5 2.5 0 1 0 0 5a2.5 2.5 0 1 0 0-5M8.5 14.5a2.5 2.5 0 1 0 0 5a2.5 2.5 0 1 0 0-5\"/>",
  "key": "<path d=\"M8 11a4 4 0 1 0 0 8a4 4 0 1 0 0-8M11 12.2L19.5 3.7M16 7.2l2.6 2.6\"/>",
  "info": "<path d=\"M12 4a8 8 0 1 0 0 16a8 8 0 1 0 0-16M12 11v5M12 8h.01\"/>",
  "link": "<path d=\"M10 14a4 4 0 0 0 5.7 0l3-3A4 4 0 0 0 13 5.3l-1 1M14 10a4 4 0 0 0-5.7 0l-3 3A4 4 0 0 0 11 18.7l1-1\"/>",
  "doc": "<path d=\"M7.5 3.5H14l4 4v12.5a.5.5 0 0 1-.5.5h-10a.5.5 0 0 1-.5-.5V4a.5.5 0 0 1 .5-.5zM14 3.5v4h4M9.5 12.5h5M9.5 16h5\"/>",
  "spark": "<path d=\"M12 4l1.8 5.2L19 11l-5.2 1.8L12 18l-1.8-5.2L5 11l5.2-1.8z\"/>",
  "download": "<path d=\"M12 4v11M7.5 11l4.5 4.5 4.5-4.5M5 19.5h14\"/>",
  "stop": "<path d=\"M8.5 7h7A1.5 1.5 0 0 1 17 8.5v7a1.5 1.5 0 0 1-1.5 1.5h-7A1.5 1.5 0 0 1 7 15.5v-7A1.5 1.5 0 0 1 8.5 7z\"/>",
  "globe": "<path d=\"M12 4a8 8 0 1 0 0 16a8 8 0 1 0 0-16M4 12h16M12 4c2.6 2.8 2.6 13.2 0 16M12 4c-2.6 2.8-2.6 13.2 0 16\"/>",
  // The title bar's window launchers: three linked notes, and a table with one link leaving it.
  "note-graph": "<path d=\"M12 3.6a2.3 2.3 0 1 0 0 4.6a2.3 2.3 0 1 0 0-4.6M5.3 15.4a2.3 2.3 0 1 0 0 4.6a2.3 2.3 0 1 0 0-4.6M18.7 13.4a2.3 2.3 0 1 0 0 4.6a2.3 2.3 0 1 0 0-4.6M10.9 8l-4.5 7.5M13.3 7.9l4.2 5.6M7.6 17.4l8.8-1.6\"/>",
  "database": "<path d=\"M4 6.2a6 2.2 0 1 0 12 0a6 2.2 0 1 0-12 0M4 6.2v11.4a6 2.2 0 0 0 12 0V6.2M4 11.9a6 2.2 0 0 0 12 0M16 14.6h2.2M20.2 12.8a1.8 1.8 0 1 0 0 3.6a1.8 1.8 0 1 0 0-3.6\"/>",
} as const;

export type IconName = keyof typeof PATHS;

/** A decorative line icon: the text beside it carries the meaning. */
export function Icon({ name, size = 18, className, style }: { name: IconName; size?: number; className?: string; style?: CSSProperties }) {
  return (
    <svg
      className={className ? "i " + className : "i"}
      style={style}
      width={size}
      height={size}
      viewBox="0 0 24 24"
      aria-hidden="true"
      focusable="false"
      dangerouslySetInnerHTML={{ __html: PATHS[name] }}
    />
  );
}
