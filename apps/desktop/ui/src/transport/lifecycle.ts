import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { toErrorDto } from "./types";

export interface LifecycleTransport {
  onCloseRequest(listener: () => void): Promise<() => void>;
  isWriting(): Promise<boolean>;
  closeApp(): Promise<void>;
}

export const nativeLifecycle: LifecycleTransport = {
  async onCloseRequest(listener) {
    const unlisten = await listen("app-close-requested", () => {
      void invoke("app_lifecycle_ack_close", { req: {} }).catch(() => {});
      listener();
    });
    try {
      await invoke("app_lifecycle_ready", { req: {} });
    } catch (error) {
      unlisten();
      throw toErrorDto(error);
    }
    return unlisten;
  },
  async isWriting() {
    try {
      return await invoke<boolean>("app_lifecycle_writing", { req: {} });
    } catch (error) {
      throw toErrorDto(error);
    }
  },
  async closeApp() {
    try {
      await invoke("app_close", { req: {} });
    } catch (error) {
      throw toErrorDto(error);
    }
  },
};
