import { clearMocks } from "@tauri-apps/api/mocks";
import { cleanup } from "@testing-library/react";
import { afterEach, beforeEach, vi } from "vitest";
import { setLang } from "../i18n";

// The same language as in the sample state (backend.ts).
beforeEach(() => setLang("zh-TW"));

// Unmount first (which unsubscribes from events), then remove the fake IPC.
afterEach(async () => {
    cleanup();
    await new Promise((done) => setTimeout(done));
    clearMocks();
});

// jsdom lacks these features.
vi.stubGlobal(
    "ResizeObserver",
    class {
        observe() {}
        disconnect() {}
    },
);
HTMLElement.prototype.setPointerCapture = () => {};
const openers = new WeakMap<HTMLDialogElement, Element | null>();
HTMLDialogElement.prototype.showModal = function showModal() {
    openers.set(this, document.activeElement);
    this.open = true;
    this.querySelector<HTMLElement>("button, input")?.focus();
};
// As in a browser: focus goes back to the element focused before it opened, and the close event
// comes later.
HTMLDialogElement.prototype.close = function close() {
    if (!this.open) return;
    this.open = false;
    (openers.get(this) as HTMLElement | null)?.focus();
    setTimeout(() => this.dispatchEvent(new Event("close")));
};
