// 한국어: 웹뷰 진입점 — 운영 Tauri 전송 계층을 App 에 주입한다.
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { graphRoute } from "./graph-route";
import "./styles.css";

const root = document.getElementById("root");
if (!root) throw new Error("root element missing");
const renderer = createRoot(root);
const label = "__TAURI_INTERNALS__" in window ? getCurrentWindow().label : "main";
const graph = graphRoute(label, window.location.search);
if (graph) {
  document.documentElement.lang = graph.locale;
  document.documentElement.dataset.theme = graph.theme;
  void import("./graph-window").then(({ GraphWindow, nativeGraph }) => {
    renderer.render(<StrictMode><GraphWindow kind={graph.kind} locale={graph.locale} transport={nativeGraph} /></StrictMode>);
  });
} else if (label === "main") {
  void Promise.all([import("./App"), import("./transport/tauri"), import("./transport/lifecycle")])
    .then(([{ App }, { createTauriTransport }, { nativeLifecycle }]) => {
      renderer.render(<StrictMode><App transport={createTauriTransport()} lifecycle={nativeLifecycle} /></StrictMode>);
    });
}
