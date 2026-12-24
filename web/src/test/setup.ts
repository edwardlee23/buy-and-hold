import { clearMocks, mockConvertFileSrc } from "@tauri-apps/api/mocks";
import { cleanup, configure } from "@testing-library/react";
import { afterEach, beforeEach, vi } from "vitest";
import { setLang } from "../i18n";

// findBy and waitFor wait this long before failing: on a busy machine one second is not enough.
configure({ asyncUtilTimeout: 5000 });

// The same language as in the sample state (backend.ts).
beforeEach(() => setLang("zh-TW"));

// The addresses of images as on Windows; api.test.ts has those of the other systems.
beforeEach(() => mockConvertFileSrc("windows"));

// Unmount first (which unsubscribes from events), then remove the fake IPC.
afterEach(async () => {
    cleanup();
    // A test may leave an input method composing (useDraft.ts records it for the whole page). End
    // it, and drop the send it schedules, so it does not fire during the next test.
    vi.useFakeTimers({ toFake: ["setTimeout"] });
    document.dispatchEvent(new CompositionEvent("compositionend"));
    vi.clearAllTimers();
    vi.useRealTimers();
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
Element.prototype.scrollIntoView = () => {};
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
