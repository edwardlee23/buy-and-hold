import { clearMocks } from "@tauri-apps/api/mocks";
import { cleanup } from "@testing-library/react";
import { afterEach, beforeEach, vi } from "vitest";
import { setLang } from "../i18n";

// The same language as in the sample state (backend.ts).
beforeEach(() => setLang("zh-TW"));

// 先卸載（會取消訂閱事件），再拿掉假的 IPC。
afterEach(async () => {
    cleanup();
    await new Promise((done) => setTimeout(done));
    clearMocks();
});

// jsdom 沒有這些功能。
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
// 和瀏覽器一樣：焦點還給開啟前的元素，稍後才送 close 事件。
HTMLDialogElement.prototype.close = function close() {
    if (!this.open) return;
    this.open = false;
    (openers.get(this) as HTMLElement | null)?.focus();
    setTimeout(() => this.dispatchEvent(new Event("close")));
};
