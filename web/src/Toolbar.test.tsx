import { act, screen, waitFor } from "@testing-library/react";
import { expect, test } from "vitest";
import { sampleUi } from "./test/backend";
import { start } from "./test/start";

test("switching accounts and fetching again", async () => {
    const { backend, user } = await start();
    await user.selectOptions(screen.getByRole("combobox", { name: "帳號：" }), "Account B"); // cjk-ok: zh-TW wording
    await user.click(screen.getByRole("button", { name: "重新抓取" })); // cjk-ok: zh-TW wording
    expect(backend.actions()).toEqual([{ type: "account", id: 2 }, { type: "refresh" }]);
});

test("saving, reverting, renaming and deleting views", async () => {
    const ui = sampleUi();
    const { backend, user } = await start({ ...ui, view: { ...ui.view, modified: true } });
    await user.click(screen.getByRole("button", { name: "檢視：Backlog" })); // cjk-ok: zh-TW wording
    await user.click(screen.getByRole("button", { name: "儲存" })); // cjk-ok: zh-TW wording
    await user.click(screen.getByRole("button", { name: "還原" })); // cjk-ok: zh-TW wording
    await user.type(screen.getByRole("textbox", { name: "檢視名稱" }), "New name"); // cjk-ok: zh-TW wording
    await user.click(screen.getByRole("button", { name: "重新命名" })); // cjk-ok: zh-TW wording
    await user.click(screen.getByRole("button", { name: "刪除" })); // cjk-ok: zh-TW wording
    expect(backend.actions()).toEqual([
        { type: "view", action: "Save" },
        { type: "view", action: "Revert" },
        { type: "view", action: { Rename: "New name" } },
        { type: "view", action: "Delete" },
    ]);
});

test.each([
    "另存新檢視", // cjk-ok: zh-TW wording
    "重新命名", // cjk-ok: zh-TW wording
])("%s: a refused name stays, and is cleared only on success", async (button) => {
    const { backend, user } = await start();
    const saved = backend.replies.act as (args: Record<string, unknown>) => unknown;
    await user.click(screen.getByRole("button", { name: "檢視：Backlog" })); // cjk-ok: zh-TW wording
    const input = screen.getByRole("textbox", { name: "檢視名稱" }) as HTMLInputElement; // cjk-ok: zh-TW wording
    backend.replies.act = () => ({ version: backend.version(), ok: false });
    await user.type(input, "Acclaimed");
    await user.click(screen.getByRole("button", { name: button }));
    await user.type(input, "2");
    expect(input.value).toBe("Acclaimed2");
    backend.replies.act = saved;
    const release = backend.hold("act");
    await user.click(screen.getByRole("button", { name: button }));
    await user.type(input, "3");
    await act(async () => release());
    expect(input.value).toBe("Acclaimed23");
    await user.click(screen.getByRole("button", { name: button }));
    await waitFor(() => expect(input.value).toBe(""));
    expect(backend.actions()).toHaveLength(3);
    expect(screen.queryByRole("alert")).toBeNull();
});

test("deleting the API key", async () => {
    const { backend, user } = await start(sampleUi({ has_key: true }));
    backend.replies.delete_key = () => undefined;
    await user.click(screen.getByRole("button", { name: "API key…" }));
    await user.click(screen.getByRole("button", { name: "刪除" })); // cjk-ok: zh-TW wording
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(backend.count("delete_key")).toBe(1);
    expect(backend.count("set_key")).toBe(0);
});

test("a click outside the drop-down panel closes it, a click inside does not", async () => {
    const { user } = await start();
    await user.click(screen.getByRole("button", { name: "更多篩選…" })); // cjk-ok: zh-TW wording
    await user.click(screen.getByRole("heading", { name: "狀態" })); // cjk-ok: zh-TW wording
    expect(screen.getByRole("checkbox", { name: "已安裝" })).toBeTruthy(); // cjk-ok: zh-TW wording
    await user.click(screen.getByText("共 2 款")); // cjk-ok: zh-TW wording
    expect(screen.queryByRole("checkbox", { name: "已安裝" })).toBeNull(); // cjk-ok: zh-TW wording
});

test("clicking the current view: not sent again when unchanged, back to the saved state when changed", async () => {
    const ui = sampleUi();
    const { backend, user } = await start(ui);
    const pick = async () => {
        await user.click(screen.getByRole("button", { name: /^檢視：/ })); // cjk-ok: zh-TW wording
        await user.click(screen.getByRole("button", { name: "Backlog" }));
    };
    await pick();
    expect(screen.queryByRole("button", { name: "Backlog" })).toBeNull();
    expect(backend.actions()).toEqual([]);
    backend.state.ui.view.modified = true;
    backend.state.ui.view.title = "檢視：Backlog（已修改）"; // cjk-ok: zh-TW sample state
    await act(() => backend.changed(false));
    await screen.findByRole("button", { name: "檢視：Backlog（已修改）" }); // cjk-ok: zh-TW wording
    await pick();
    expect(backend.actions()).toEqual([{ type: "view", action: { Switch: "Backlog" } }]);
});
