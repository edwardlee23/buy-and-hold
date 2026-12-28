import { act, screen, waitFor, within } from "@testing-library/react";
import { expect, test } from "vitest";
import { sampleUi } from "./test/backend";
import { start } from "./test/start";

test("switching accounts and fetching again", async () => {
    const { backend, user } = await start();
    await user.selectOptions(screen.getByRole("combobox", { name: "帳號：" }), "Account B"); // cjk-ok: zh-TW wording
    await user.click(screen.getByRole("button", { name: "重新抓取" })); // cjk-ok: zh-TW wording
    expect(backend.actions()).toEqual([{ type: "account", id: 2 }, { type: "refresh" }]);
});

test("the undo button says what it takes back, and is off with nothing to undo", async () => {
    const { backend, user } = await start();
    const button = screen.getByRole("button", { name: "復原" }) as HTMLButtonElement; // cjk-ok: zh-TW wording
    expect(button.disabled).toBe(true);
    expect(button.title).toBe("沒有可以復原的註記、標籤、目標價或佇列變更"); // cjk-ok: zh-TW wording
    backend.state.ui.undo = "Status of 200 games";
    await act(() => backend.changed(false));
    await waitFor(() => expect(button.disabled).toBe(false));
    expect(button.title).toBe("復原上一次的變更（Ctrl+Z）：Status of 200 games"); // cjk-ok: zh-TW wording
    await user.click(button);
    expect(backend.actions()).toEqual([{ type: "undo" }]);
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
    const saved = backend.replies.act;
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

test("the key window says what the back end knows about the key", async () => {
    const status = ["A key is set", "It is kept only until the app closes"];
    const { user } = await start(sampleUi({ has_key: true, key_status: status }));
    await user.click(screen.getByRole("button", { name: "API key…" }));
    for (const line of status) expect(screen.getByText(line)).toBeTruthy();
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

test("what is shown, the app's commands and the filters are separate groups", async () => {
    await start();
    const group = (name: string) => screen.getByRole("group", { name });
    const shown = group("顯示內容"); // cjk-ok: zh-TW wording
    const commands = group("操作"); // cjk-ok: zh-TW wording
    const filters = group("篩選："); // cjk-ok: zh-TW wording
    expect(within(shown).getByRole("combobox", { name: "帳號：" })).toBeTruthy(); // cjk-ok: zh-TW wording
    expect(within(shown).getByRole("group", { name: "顯示方式" })).toBeTruthy(); // cjk-ok: zh-TW wording
    expect(
        within(commands)
            .getAllByRole("button")
            .map((b) => b.textContent),
    ).toEqual([
        "重新抓取", // cjk-ok: zh-TW wording
        "復原", // cjk-ok: zh-TW wording
        "分數設定…", // cjk-ok: zh-TW wording
        "備份…", // cjk-ok: zh-TW wording
        "統計…", // cjk-ok: zh-TW wording
        "API key…",
        "設定…", // cjk-ok: zh-TW wording
    ]);
    expect(within(filters).getByRole("searchbox", { name: "搜尋名稱" })).toBeTruthy(); // cjk-ok: zh-TW wording
    expect(within(filters).queryByRole("button", { name: "重新抓取" })).toBeNull(); // cjk-ok: zh-TW wording
});

test("the layout switch: only the shown mode is pressed, and the other one is sent", async () => {
    const { backend, user } = await start();
    const layout = screen.getByRole("group", { name: "顯示方式" }); // cjk-ok: zh-TW wording
    const mode = (name: string) => within(layout).getByRole("button", { name });
    expect(layout.className).toBe("segmented");
    expect(mode("表格").getAttribute("aria-pressed")).toBe("true"); // cjk-ok: zh-TW wording
    expect(mode("卡片").getAttribute("aria-pressed")).toBe("false"); // cjk-ok: zh-TW wording
    await user.click(mode("卡片")); // cjk-ok: zh-TW wording
    expect(backend.actions()).toEqual([{ type: "layout", layout: "Cards" }]);
});

test("the fetch progress is told in the filter row", async () => {
    await start(sampleUi({ progress: "Fetching 3/9" }));
    const filters = screen.getByRole("group", { name: "篩選：" }); // cjk-ok: zh-TW wording
    expect(within(filters).getByRole("status").textContent).toBe("Fetching 3/9");
});
