import { act, screen, waitFor, within } from "@testing-library/react";
import { expect, test } from "vitest";
import { sampleDetails } from "./test/backend";
import { start } from "./test/start";
import type { Action, Note, NoteChange } from "./types";

/** 開著遊戲 1 的詳細面板；後端照 NoteChange 的規則存註記，fail 時存檔失敗。 */
async function open() {
    const { backend, user } = await start();
    const control = { fail: false };
    const note: Note = { status: null, rating: null, text: "" };
    const save = (change: NoteChange) => {
        Object.assign(note, change);
        if (!note.text.trim()) note.text = "";
    };
    backend.replies.act = ({ action }) => {
        const a = action as Action;
        const ok = !control.fail;
        if (ok && (a.type === "save_note" || a.type === "bulk_note")) save(a.change);
        return { version: backend.version(), ok };
    };
    backend.replies.get_details = () => {
        const details = { ...sampleDetails(1), version: backend.version() };
        if (details.note) details.note.note = { ...note };
        return details;
    };
    backend.replies.get_note = () => ({ account: 1, id: 1, name: "遊戲 1", note: { ...note } });
    /** 等送出第 n 個動作；refresh 再讓面板重新取得資料。 */
    const sent = (n: number) => waitFor(() => expect(backend.actions()).toHaveLength(n));
    const refresh = async () => {
        const before = backend.count("get_details");
        await act(() => backend.changed(true));
        await waitFor(() => expect(backend.count("get_details")).toBe(before + 1));
        await act(async () => {});
    };
    await user.click(screen.getByRole("gridcell", { name: "遊戲 1" }));
    const panel = within(await screen.findByRole("complementary"));
    const dialog = () => within(screen.getByRole("dialog"));
    const text = panel.getByRole("textbox", { name: "備註" }) as HTMLTextAreaElement;
    const checked = (name: string) =>
        (panel.getByRole("radio", { name }) as HTMLInputElement).checked;
    const bulk = async (name: string) => {
        act(() => screen.getByRole("grid").focus());
        await user.keyboard("{Control>}a{/Control}");
        await user.click(screen.getByRole("button", { name: "設定狀態與自評…" }));
        await user.click(dialog().getByRole("radio", { name }));
        await user.click(dialog().getByRole("button", { name: "套用到 2 款" }));
    };
    return {
        backend,
        user,
        control,
        note,
        save,
        sent,
        refresh,
        panel,
        dialog,
        text,
        checked,
        bulk,
    };
}

test("沒存成的備註在註記視窗重寫過，之後改自評不會把舊的送出去", async () => {
    const { user, control, note, sent, refresh, panel, dialog, text } = await open();
    control.fail = true;
    await user.type(text, "舊");
    await sent(1);
    await refresh();
    control.fail = false;
    await user.dblClick(screen.getByRole("gridcell", { name: "遊戲 1" }));
    await screen.findByRole("dialog");
    await user.type(dialog().getByRole("textbox", { name: "備註" }), "重寫的長心得");
    await user.click(dialog().getByRole("button", { name: "關閉" }));
    await waitFor(() => expect(note.text).toBe("重寫的長心得"));
    await refresh();
    expect(text.value).toBe("重寫的長心得");
    await user.click(panel.getByRole("radio", { name: "★★" }));
    await waitFor(() => expect(note.rating).toBe(2));
    expect(note).toEqual({ status: null, rating: 2, text: "重寫的長心得" });
});

test("沒存成的狀態用多選改過，之後打備註不會把舊的送出去", async () => {
    const { user, control, note, sent, refresh, panel, text, checked, bulk } = await open();
    control.fail = true;
    await user.click(panel.getByRole("radio", { name: "想玩" }));
    await sent(1);
    control.fail = false;
    await bulk("玩到一半");
    await sent(2);
    await refresh();
    expect(checked("玩到一半")).toBe(true);
    await user.type(text, "x");
    await sent(3);
    expect(note).toEqual({ status: "playing", rating: null, text: "x" });
});

test("存成功的狀態不再重送，面板還沒重新取得資料時也一樣", async () => {
    const { backend, user, note, sent, refresh, panel, text, checked, bulk } = await open();
    await user.click(panel.getByRole("radio", { name: "想玩" }));
    await sent(1);
    await refresh();
    await bulk("玩到一半");
    await sent(2);
    await user.type(text, "x");
    await sent(3);
    expect(backend.actions()[2]).toMatchObject({ change: { text: "x" } });
    expect(note).toEqual({ status: "playing", rating: null, text: "x" });
    await refresh();
    expect(checked("玩到一半")).toBe(true);
});

test.each([
    ["想玩", "玩到一半"],
    ["★★", "★★★★"],
])("存成功的「%s」在別處改成「%s」後，面板跟著更新", async (from, to) => {
    const { user, sent, refresh, panel, checked, bulk } = await open();
    await user.click(panel.getByRole("radio", { name: from }));
    await sent(1);
    await refresh();
    await bulk(to);
    await sent(2);
    await refresh();
    expect(checked(to)).toBe(true);
});

test("狀態與自評選「未設定」就清除", async () => {
    const { user, note, save, sent, refresh, panel, backend } = await open();
    save({ status: "want", rating: 2 });
    await refresh();
    for (const [group, field] of [
        ["狀態", "status"],
        ["自評", "rating"],
    ] as const) {
        const box = within(panel.getByRole("group", { name: group }));
        const before = backend.actions().length;
        await user.click(box.getByRole("radio", { name: "未設定" }));
        await sent(before + 1);
        expect(backend.actions().at(-1)).toMatchObject({ change: { [field]: null } });
    }
    expect(note).toEqual({ status: null, rating: null, text: "" });
});

test("前一次存成功、面板還沒更新就存檔失敗：更新後輸入仍留著，下次改動時送出", async () => {
    const { user, control, note, sent, refresh, panel, text } = await open();
    await user.type(text, "甲");
    await sent(1);
    control.fail = true;
    await user.type(text, "乙");
    await sent(2);
    // 這時後端的值從空白變成「甲」，是自己存的，不是別處改的。
    await refresh();
    expect(text.value).toBe("甲乙");
    control.fail = false;
    await user.click(panel.getByRole("radio", { name: "★★" }));
    await sent(3);
    expect(note).toEqual({ status: null, rating: 2, text: "甲乙" });
});

test("前一個欄位還在存就改下一個：不重送，前一個失敗了也留著輸入", async () => {
    const { backend, user, control, note, sent, refresh, panel, text } = await open();
    control.fail = true;
    const release = backend.hold("act");
    await user.type(text, "心得");
    await sent(1);
    await user.click(panel.getByRole("radio", { name: "★★" }));
    // 等到自評也排進去，再讓備註的存檔失敗。
    await act(() => new Promise((done) => setTimeout(done, 200)));
    control.fail = false;
    await act(async () => release());
    await sent(2);
    expect(backend.actions()[1]).toMatchObject({ change: { rating: 2 } });
    expect(note).toEqual({ status: null, rating: 2, text: "" });
    await refresh();
    expect(text.value).toBe("心得");
});

test("存檔還沒回來就繼續打字，結果回來後新打的字還在，也會送出", async () => {
    const { backend, user, note, sent, text } = await open();
    const release = backend.hold("act");
    await user.type(text, "甲");
    await sent(1);
    await user.type(text, "乙");
    await act(async () => release());
    expect(text.value).toBe("甲乙");
    await sent(2);
    expect(note.text).toBe("甲乙");
});

test("沒存成之後沒有再改，關掉面板不會自己重送", async () => {
    const { backend, user, control, sent, panel, text } = await open();
    control.fail = true;
    await user.type(text, "甲");
    await sent(1);
    await act(async () => {});
    await user.click(panel.getByRole("button", { name: "關閉" }));
    expect(screen.queryByRole("complementary")).toBeNull();
    await act(() => new Promise((done) => setTimeout(done, 50)));
    expect(backend.actions()).toHaveLength(1);
});
