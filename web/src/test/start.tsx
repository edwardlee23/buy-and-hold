import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { App } from "../App";
import { fakeBackend, sampleRows, sampleUi } from "./backend";

/** 用假的後端開啟主畫面。 */
export async function start(ui = sampleUi(), rows = sampleRows(2)) {
    const backend = fakeBackend(ui, rows);
    const user = userEvent.setup();
    render(<App />);
    await screen.findByText(ui.loading ? "載入中…" : ui.count);
    return { backend, user };
}
