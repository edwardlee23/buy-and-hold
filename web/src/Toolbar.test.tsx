import { act, screen, waitFor } from "@testing-library/react";
import { expect, test } from "vitest";
import { sampleUi } from "./test/backend";
import { start } from "./test/start";

test("切換帳號與重新抓取", async () => {
    const { backend, user } = await start();
    await user.selectOptions(screen.getByRole("combobox", { name: "帳號：" }), "帳號乙");
    await user.click(screen.getByRole("button", { name: "重新抓取" }));
    expect(backend.actions()).toEqual([{ type: "account", id: 2 }, { type: "refresh" }]);
});

test("檢視的儲存、還原、重新命名與刪除", async () => {
    const ui = sampleUi();
    const { backend, user } = await start({ ...ui, view: { ...ui.view, modified: true } });
    await user.click(screen.getByRole("button", { name: "檢視：清庫存" }));
    await user.click(screen.getByRole("button", { name: "儲存" }));
    await user.click(screen.getByRole("button", { name: "還原" }));
    await user.type(screen.getByRole("textbox", { name: "檢視名稱" }), "新名稱");
    await user.click(screen.getByRole("button", { name: "重新命名" }));
    await user.click(screen.getByRole("button", { name: "刪除" }));
    expect(backend.actions()).toEqual([
        { type: "view", action: "Save" },
        { type: "view", action: "Revert" },
        { type: "view", action: { Rename: "新名稱" } },
        { type: "view", action: "Delete" },
    ]);
});

test.each(["另存新檢視", "重新命名"])("%s：被拒絕時留著名稱，成功才清空", async (button) => {
    const { backend, user } = await start();
    const saved = backend.replies.act as (args: Record<string, unknown>) => unknown;
    await user.click(screen.getByRole("button", { name: "檢視：清庫存" }));
    const input = screen.getByRole("textbox", { name: "檢視名稱" }) as HTMLInputElement;
    backend.replies.act = () => ({ version: backend.version(), ok: false });
    await user.type(input, "口碑");
    await user.click(screen.getByRole("button", { name: button }));
    await user.type(input, "二");
    expect(input.value).toBe("口碑二");
    backend.replies.act = saved;
    const release = backend.hold("act");
    await user.click(screen.getByRole("button", { name: button }));
    await user.type(input, "三");
    await act(async () => release());
    expect(input.value).toBe("口碑二三");
    await user.click(screen.getByRole("button", { name: button }));
    await waitFor(() => expect(input.value).toBe(""));
    expect(backend.actions()).toHaveLength(3);
    expect(screen.queryByRole("alert")).toBeNull();
});

test("刪除 API key", async () => {
    const { backend, user } = await start(sampleUi({ has_key: true }));
    backend.replies.delete_key = () => undefined;
    await user.click(screen.getByRole("button", { name: "API key…" }));
    await user.click(screen.getByRole("button", { name: "刪除" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(backend.count("delete_key")).toBe(1);
    expect(backend.count("set_key")).toBe(0);
});

test("點下拉面板外面會關閉，點裡面不會", async () => {
    const { user } = await start();
    await user.click(screen.getByRole("button", { name: "更多篩選…" }));
    await user.click(screen.getByRole("heading", { name: "狀態" }));
    expect(screen.getByRole("checkbox", { name: "已安裝" })).toBeTruthy();
    await user.click(screen.getByText("共 2 款"));
    expect(screen.queryByRole("checkbox", { name: "已安裝" })).toBeNull();
});

test("點目前的檢視：沒有修改時不重送，有修改時回到存檔的樣子", async () => {
    const ui = sampleUi();
    const { backend, user } = await start(ui);
    const pick = async () => {
        await user.click(screen.getByRole("button", { name: /^檢視：/ }));
        await user.click(screen.getByRole("button", { name: "清庫存" }));
    };
    await pick();
    expect(screen.queryByRole("button", { name: "清庫存" })).toBeNull();
    expect(backend.actions()).toEqual([]);
    backend.state.ui.view.modified = true;
    backend.state.ui.view.title = "檢視：清庫存（已修改）";
    await act(() => backend.changed(false));
    await screen.findByRole("button", { name: "檢視：清庫存（已修改）" });
    await pick();
    expect(backend.actions()).toEqual([{ type: "view", action: { Switch: "清庫存" } }]);
});
