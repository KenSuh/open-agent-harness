import { afterEach, describe, expect, it } from "vitest";
import { App } from "../src/App";
import type { JevDeviceReply } from "../src/jevContract";
import { button, click, emit, mount, projectButton, settingsTab, unmount } from "./support/dom";
import { createFakeTransport, sampleJevReply, sampleProject } from "./support/fakeTransport";

afterEach(unmount);

const fixture = "test-key-from-clipboard";
const field = () => document.getElementById("jev-api-key") as HTMLInputElement | null;
const feedback = () => document.querySelector(".jev-key-feedback")?.textContent;

function keyStore(storesKey = true) {
  const transport = createFakeTransport();
  let present = false;
  transport.override.deviceJevAction = async (input) => {
    if (storesKey && input.kind === "store-key") present = true;
    if (input.kind === "delete-key") present = false;
    const { project_id, ...reply } = sampleJevReply("", input.kind);
    return { ...reply, action: input.kind, ...(input.kind === "key-state"
      ? { key_state: { device: present ? "present" : "missing", environment: false } }
      : {}) };
  };
  return transport;
}

async function enterKey(text: string) {
  const input = field()!;
  await emit(() => {
    input.value = text;
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  return input;
}

async function settings(transport = keyStore()) {
  await mount(<App transport={transport} />);
  await click(button("Settings"));
  await settingsTab("jev");
  return transport;
}

describe("Jev API key in app Settings", () => {
  it("saves without a project, confirms readback and shares state with a project opened later", async () => {
    const t = await settings();
    expect(t.jevRequests).toEqual([]);
    expect(document.querySelector(".project-card")).toBeNull();
    expect(button("Save API key").disabled).toBe(true);
    const input = await enterKey("  " + fixture + " ");
    expect(input.type).toBe("password");
    expect(input.autocomplete).toBe("off");
    await click(button("Save API key"));
    expect(input.value).toBe("");
    expect(field()).toBeNull();
    expect(feedback()).toMatch(/Saved and confirmed/);
    expect(document.body.innerHTML).not.toContain(fixture);
    const keyRequests = () => t.deviceJevRequests.filter((request) => !request.kind.startsWith("auto-"));
    expect(keyRequests()).toEqual([{ kind: "key-state" }, { kind: "store-key", key: fixture }, { kind: "key-state" }]);
    expect(t.deviceJevRequests.filter((request) => request.kind.startsWith("auto-"))).toEqual([{ kind: "auto-status" }]);
    t.override.projectOpenDialog = async () => sampleProject;
    await click(projectButton());
    await click(button("Project Settings"));
    await click(button("Review Jev Approvals"));
    expect(document.getElementById("project-tool-jev-controls")?.textContent).toContain("A key is stored on this device.");
    // The first project leads into its first setup, so the status reads are Project Tools' summary and Manage's.
    expect(t.jevRequests).toEqual([
      { project_id: sampleProject.id, input: { kind: "status" } },
      { project_id: sampleProject.id, input: { kind: "status" } },
    ]);
  });

  it("shows the official key page link only while no key is saved", async () => {
    const t = await settings();
    const link = () => document.querySelector<HTMLAnchorElement>("[data-jev-key-signup] a");
    expect(link()?.getAttribute("href")).toBe("https://console.typesafe.ai/keys");
    expect(link()?.textContent).toBe("https://console.typesafe.ai/keys");
    expect(document.querySelector("[data-jev-key-signup]")?.textContent).toContain("Sign up or sign in, create an API key, paste it here, save it, then use Check connection.");
    await enterKey(fixture);
    await click(button("Save API key"));
    expect(link()).toBeNull();
    await click(button("Remove API key…"));
    await click(button("Remove key"));
    expect(link()?.getAttribute("href")).toBe("https://console.typesafe.ai/keys");
    const language = document.getElementById("ui-language") as HTMLSelectElement;
    await emit(() => {
      language.value = "ko";
      language.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(document.querySelector("[data-jev-key-signup]")?.textContent).toContain("아래 주소에서 가입하거나 로그인해");
    expect(t.jevRequests).toEqual([]);
  });

  it("keeps the link off for locked and error key stores", async () => {
    for (const device of ["locked", "denied", "unsupported", "error"] as const) {
      const t = createFakeTransport();
      t.override.deviceJevAction = async (input) => {
        const { project_id, ...reply } = sampleJevReply("", input.kind);
        return { ...reply, action: input.kind, ...(input.kind === "key-state" ? { key_state: { device, environment: false } } : {}) };
      };
      await settings(t);
      expect(document.querySelector("[data-jev-key-signup]")).toBeNull();
      await unmount();
    }
  });

  it("keeps the status missing when a success acknowledgment has no stored key", async () => {
    const t = await settings(keyStore(false));
    await enterKey(fixture);
    await click(button("Save API key"));
    expect(t.deviceJevRequests.at(-1)).toEqual({ kind: "key-state" });
    expect(feedback()).toMatch(/could not verify/);
    expect(document.querySelector(".jev-key-state")?.textContent).toMatch(/No API key saved/);
    expect(field()?.value).toBe("");
  });

  it("rejects an oversized key before handing it to the device store", async () => {
    const t = await settings();
    const input = await enterKey("a".repeat(1025));
    await click(button("Save API key"));
    expect(t.deviceJevRequests.map((request) => request.kind).filter((kind) => !kind.startsWith("auto-"))).toEqual(["key-state"]);
    expect(input.value).toBe("");
    expect(feedback()).toContain("1,024");
  });

  it("sends one connection check only after confirmation and never enables a project", async () => {
    const t = await settings();
    await enterKey(fixture);
    await click(button("Save API key"));
    await click(button("Check connection"));
    expect(t.deviceJevRequests.at(-1)).toEqual({ kind: "prepare-test" });
    expect(t.deviceJevRequests.some((request) => request.kind === "test")).toBe(false);
    expect(document.querySelector('[aria-label="Confirm Jev connection check"]')?.textContent).toContain("no project data");
    await click(button("Send test request"));
    expect(t.deviceJevRequests.filter((request) => request.kind === "test")).toEqual([{ kind: "test", token: "v1:probe:fake-token" }]);
    expect(feedback()).toContain("Connection verified");
    expect(t.jevRequests).toEqual([]);
  });

  it("reports an unavailable device key store during the connection check", async () => {
    const t = await settings();
    const reply = t.override.deviceJevAction!;
    t.override.deviceJevAction = (input) => input.kind === "test"
      ? Promise.resolve({ action: "test", ok: false, status: "key-store-unavailable" })
      : reply(input);
    await enterKey(fixture);
    await click(button("Save API key"));
    await click(button("Check connection"));
    await click(button("Send test request"));
    expect(feedback()).toBe("The device key store is unavailable. Check the key store and try again.");
    const language = document.getElementById("ui-language") as HTMLSelectElement;
    await emit(() => {
      language.value = "ko";
      language.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(feedback()).toBe("기기의 키 저장소를 사용할 수 없습니다. 저장소 상태를 확인한 뒤 다시 시도하세요.");
  });

  it("reports provider rejection and confirms key removal separately", async () => {
    const t = await settings();
    const reply = t.override.deviceJevAction!;
    t.override.deviceJevAction = (input) => input.kind === "test"
      ? Promise.resolve({ action: "test", ok: false, status: "unauthorized" })
      : reply(input);
    await enterKey(fixture);
    await click(button("Save API key"));
    await click(button("Check connection"));
    await click(button("Send test request"));
    expect(feedback()).toContain("TypeSafe rejected the API key");
    await click(button("Replace API key"));
    const input = await enterKey(fixture);
    await click(button("Cancel"));
    expect(input.value).toBe("");
    await click(button("Remove API key…"));
    expect(t.deviceJevRequests.some((request) => request.kind === "delete-key")).toBe(false);
    await click(button("Remove key"));
    expect(feedback()).toContain("The API key was removed");
    expect(t.deviceJevRequests.at(-1)).toEqual({ kind: "key-state" });
  });

  it("rejects an unexpected key in a response", async () => {
    const t = keyStore();
    const reply: JevDeviceReply & { key: string } = { action: "key-state", ok: true, status: "ok", key: fixture };
    t.override.deviceJevAction = async () => reply;
    await settings(t);
    expect(feedback()).toMatch(/could not confirm the result/);
    expect(document.body.innerHTML).not.toContain(fixture);
  });
});
