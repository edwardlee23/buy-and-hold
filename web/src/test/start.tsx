import { fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { App } from "../App";
import { fakeBackend, sampleRows, sampleUi } from "./backend";

/** Opens the main screen with a fake backend. */
export async function start(ui = sampleUi(), rows = sampleRows(2)) {
    const backend = fakeBackend(ui, rows);
    const user = userEvent.setup();
    render(<App />);
    await screen.findByText(ui.loading ? "載入中…" : ui.count); // cjk-ok: zh-TW wording
    return { backend, user };
}

/**
 * Adds text to a field in one step. Typed key by key on a busy computer, the pause that sends the
 * input could come between two keys, and a test that counts the sends would fail.
 */
export function enter(field: HTMLElement, text: string) {
    const { value } = field as HTMLInputElement | HTMLTextAreaElement;
    fireEvent.change(field, { target: { value: value + text } });
}
