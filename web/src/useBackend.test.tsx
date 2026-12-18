import { act, screen } from "@testing-library/react";
import { expect, test } from "vitest";
import { start } from "./test/start";

test("notices during a fetch merge into one, with never two requests at once", async () => {
    const { backend } = await start();
    const before = backend.count("get_ui");
    backend.state.ui.progress = "old progress";
    const release = backend.hold("get_ui");
    await act(() => backend.changed(false));
    backend.state.ui.progress = "new progress";
    await act(() => backend.changed(false));
    await act(() => backend.changed(false));
    expect(backend.count("get_ui")).toBe(before + 1);
    await act(async () => release());
    await screen.findByText("new progress");
    expect(backend.count("get_ui")).toBe(before + 2);
});
