import { act, screen } from "@testing-library/react";
import { expect, test } from "vitest";
import { start } from "./test/start";

test("讀取期間的通知合併成一次，不會同時有兩個請求", async () => {
    const { backend } = await start();
    const before = backend.count("get_ui");
    backend.state.ui.progress = "舊的進度";
    const release = backend.hold("get_ui");
    await act(() => backend.changed(false));
    backend.state.ui.progress = "新的進度";
    await act(() => backend.changed(false));
    await act(() => backend.changed(false));
    expect(backend.count("get_ui")).toBe(before + 1);
    await act(async () => release());
    await screen.findByText("新的進度");
    expect(backend.count("get_ui")).toBe(before + 2);
});
