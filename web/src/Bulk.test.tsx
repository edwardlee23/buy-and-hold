import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { expect, test, vi } from "vitest";
import { sampleRows, sampleUi } from "./test/backend";
import { start } from "./test/start";
import type { Layout } from "./types";

const five = (layout: Layout = "Table") => start(sampleUi({ layout }), sampleRows(5));
const game = (id: number) => document.getElementById(`game-${id}`) as HTMLElement;
/** 畫面上標成選取的遊戲。 */
const picked = () =>
    [...document.querySelectorAll('[id^="game-"][aria-selected="true"]')].map((e) =>
        Number(e.id.slice(5)),
    );
const ctrl = (id: number) => fireEvent.click(game(id), { ctrlKey: true });
const shift = (id: number) => fireEvent.click(game(id), { shiftKey: true });
const status = () => screen.getByRole("status").textContent;
const list = () => document.querySelector(".table, .cards") as HTMLElement;
const focus = () => act(() => list().focus());

test.each(["Table", "Cards"] as const)("%s：Ctrl 加入或移出，Shift 選範圍", async (layout) => {
    // jsdom 沒有版面，給高度才會建立全部的卡片。
    vi.spyOn(Element.prototype, "clientHeight", "get").mockReturnValue(4000);
    await five(layout);
    expect(list().getAttribute("aria-multiselectable")).toBe("true");
    expect(status()).toBe("");
    ctrl(2);
    expect(picked()).toEqual([2]);
    expect(status()).toBe("");
    ctrl(4);
    expect(picked()).toEqual([2, 4]);
    expect(status()).toBe("已選 2 款");
    expect(screen.queryByRole("complementary")).toBeNull();
    ctrl(2);
    expect(picked()).toEqual([4]);
    // 起點是最後一次用 Ctrl 點的那一款，改選別的範圍時不變。
    shift(5);
    expect(picked()).toEqual([2, 3, 4, 5]);
    shift(1);
    expect(picked()).toEqual([1, 2]);
    vi.restoreAllMocks();
});

test("沒有起點時 Shift 只選那一款；一般點擊回到單選並開詳細面板", async () => {
    await five();
    shift(3);
    expect(picked()).toEqual([3]);
    shift(5);
    fireEvent.click(game(1));
    expect(picked()).toEqual([1]);
    expect(await screen.findByRole("complementary")).toBeTruthy();
});

test("Shift 點擊不選取文字，焦點仍移到清單；之前選的文字不影響", async () => {
    await five();
    ctrl(1);
    expect(fireEvent.mouseDown(game(3), { shiftKey: true })).toBe(false);
    expect(document.activeElement).toBe(list());
    expect(fireEvent.mouseDown(game(3))).toBe(true);
    vi.spyOn(window, "getSelection").mockReturnValue({ isCollapsed: false } as Selection);
    shift(3);
    expect(picked()).toEqual([1, 2, 3]);
    vi.restoreAllMocks();
});

test("按住 Ctrl 或 Shift 連點不會開註記視窗", async () => {
    const { backend } = await five();
    fireEvent.doubleClick(game(1), { ctrlKey: true });
    fireEvent.doubleClick(game(1), { shiftKey: true });
    fireEvent.doubleClick(game(2));
    await screen.findByRole("dialog");
    expect(backend.args("get_note")).toEqual([{ id: 2 }]);
});

test("鍵盤：Shift＋方向鍵選範圍，Ctrl＋A 全選，方向鍵回到單選", async () => {
    const { user } = await five();
    focus();
    await user.keyboard("{ArrowDown}{Shift>}{ArrowDown}{ArrowDown}{/Shift}");
    expect(picked()).toEqual([1, 2, 3]);
    expect(list().getAttribute("aria-activedescendant")).toBe("game-3");
    await user.keyboard("{Shift>}{ArrowUp}{/Shift}");
    expect(picked()).toEqual([1, 2]);
    await user.keyboard("{Control>}a{/Control}");
    expect(picked()).toEqual([1, 2, 3, 4, 5]);
    expect(status()).toBe("已選 5 款");
    await user.keyboard("{ArrowDown}");
    expect(picked()).toEqual([3]);
});

test("在輸入欄按 Ctrl＋A 不會全選遊戲", async () => {
    const { user } = await five();
    await user.click(screen.getByRole("searchbox"));
    await user.keyboard("{Control>}a{/Control}");
    expect(picked()).toEqual([]);
    fireEvent.click(game(1));
    await user.click(await screen.findByRole("textbox", { name: "備註" }));
    await user.keyboard("{Control>}a{/Control}");
    expect(picked()).toEqual([1]);
});

test("Esc 先取消多選，再按一次才關詳細面板", async () => {
    const { user } = await five();
    fireEvent.click(game(2));
    await screen.findByRole("complementary");
    focus();
    await user.keyboard("{Control>}a{/Control}{Escape}");
    expect(picked()).toEqual([2]);
    expect(screen.getByRole("complementary")).toBeTruthy();
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("complementary")).toBeNull();
});

test("Esc 只關掉開著的選單，或焦點所在的詳細面板", async () => {
    const { user } = await five();
    fireEvent.click(game(2));
    const note = await screen.findByRole("textbox", { name: "備註" });
    ctrl(3);
    fireEvent.contextMenu(game(3));
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("menu")).toBeNull();
    expect(picked()).toEqual([2, 3]);
    await waitFor(() => expect(screen.getByRole("textbox", { name: "備註" })).not.toBe(note));
    await user.click(screen.getByRole("textbox", { name: "備註" }));
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("complementary")).toBeNull();
    expect(picked()).toEqual([2, 3]);
});

test("按鈕取消多選後焦點回到清單", async () => {
    const { user } = await five();
    ctrl(1);
    ctrl(2);
    await user.click(screen.getByRole("button", { name: "取消多選" }));
    expect(picked()).toEqual([2]);
    expect(document.activeElement).toBe(list());
});

test("不在清單裡的移出選取，再出現也不會選回來", async () => {
    const { backend } = await five();
    const all = backend.state.rows;
    ctrl(1);
    ctrl(2);
    ctrl(3);
    backend.state.rows = all.slice(1);
    await act(() => backend.changed(true));
    await waitFor(() => expect(status()).toBe("已選 2 款"));
    backend.state.rows = all;
    await act(() => backend.changed(true));
    await waitFor(() => expect(game(1)).toBeTruthy());
    expect(picked()).toEqual([2, 3]);
});

test("單選的遊戲被篩掉後再按 Ctrl 加選，不會留著看不見的那一款", async () => {
    const { backend } = await five();
    ctrl(1);
    backend.state.rows = backend.state.rows.slice(1);
    await act(() => backend.changed(true));
    await waitFor(() => expect(game(1)).toBeNull());
    ctrl(2);
    expect(status()).toBe("");
    ctrl(3);
    expect(status()).toBe("已選 2 款");
});

test("切換表格與卡片後選取保留，換帳號後回到單選", async () => {
    const { backend } = await five();
    ctrl(2);
    ctrl(1);
    backend.state.ui.layout = "Cards";
    await act(() => backend.changed(false));
    await screen.findByRole("listbox");
    expect(status()).toBe("已選 2 款");
    expect(picked()).toContain(1);
    backend.state.ui.account = 2;
    await act(() => backend.changed(true));
    await waitFor(() => expect(status()).toBe(""));
});

test("看過款數並按下套用才送出，沒選的欄位不送", async () => {
    const { backend, user } = await five();
    ctrl(1);
    ctrl(3);
    const open = () => user.click(screen.getByRole("button", { name: "設定狀態與自評…" }));
    const dialog = () => within(screen.getByRole("dialog", { name: "設定 2 款的狀態與自評" }));
    const pick = (group: string, name: string) =>
        user.click(
            within(dialog().getByRole("group", { name: group })).getByRole("radio", { name }),
        );
    const submit = () => dialog().getByRole("button", { name: "套用到 2 款" }) as HTMLButtonElement;

    await open();
    expect(submit().disabled).toBe(true);
    await pick("狀態", "想玩");
    await user.click(dialog().getByRole("button", { name: "取消" }));
    expect(backend.actions()).toEqual([]);

    await open();
    expect(submit().disabled).toBe(true);
    await pick("狀態", "想玩");
    await user.click(submit());
    expect(screen.queryByRole("dialog")).toBeNull();
    await open();
    await pick("自評", "未設定");
    await user.click(submit());
    await open();
    await pick("狀態", "未設定");
    await pick("自評", "★★★★");
    await pick("狀態", "不改");
    await user.click(submit());
    const sent = { type: "bulk_note", account: 1, ids: [1, 3] };
    await waitFor(() =>
        expect(backend.args("act").map((a) => JSON.parse(JSON.stringify(a.action)))).toEqual([
            { ...sent, change: { status: "want" } },
            { ...sent, change: { rating: null } },
            { ...sent, change: { rating: 4 } },
        ]),
    );
});

test("視窗開著時選取變少，款數跟著變；換帳號就關閉", async () => {
    const { backend, user } = await five();
    ctrl(1);
    ctrl(2);
    ctrl(3);
    await user.click(screen.getByRole("button", { name: "設定狀態與自評…" }));
    backend.state.rows = backend.state.rows.slice(1);
    await act(() => backend.changed(true));
    expect(await screen.findByRole("button", { name: "套用到 2 款" })).toBeTruthy();
    backend.state.ui.account = 2;
    await act(() => backend.changed(true));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    ctrl(4);
    ctrl(5);
    expect(screen.queryByRole("dialog")).toBeNull();
});

test("右鍵點在選取內可以改全部，項目寫明款數；點在外面只管那一款", async () => {
    const { user } = await five();
    const items = () => screen.getAllByRole("menuitem").map((e) => e.textContent);
    ctrl(1);
    ctrl(2);
    fireEvent.contextMenu(game(4));
    expect(items()[0]).toBe("編輯註記…");
    expect(items()).toHaveLength(4);
    await user.keyboard("{Escape}");
    fireEvent.contextMenu(game(2));
    expect(items()).toEqual([
        "設定 2 款的狀態與自評…",
        "編輯這一款的註記…",
        "強制更新這一款",
        "在 Steam 應用程式開啟這一款",
        "在瀏覽器開啟這一款的商店頁",
    ]);
    await user.keyboard("{Enter}");
    expect(screen.getByRole("dialog", { name: "設定 2 款的狀態與自評" })).toBeTruthy();
});

test("沒存成時視窗與選好的欄位都留著，可以再按一次", async () => {
    const { backend, user } = await five();
    const saved = backend.replies.act as (args: Record<string, unknown>) => unknown;
    ctrl(1);
    ctrl(2);
    await user.click(screen.getByRole("button", { name: "設定狀態與自評…" }));
    await user.click(screen.getByRole("radio", { name: "想玩" }));
    const submit = () => screen.getByRole("button", { name: "套用到 2 款" }) as HTMLButtonElement;
    backend.replies.act = () => ({ version: backend.version(), ok: false });
    const release = backend.hold("act");
    await user.dblClick(submit());
    await act(async () => release());
    await waitFor(() => expect(submit().disabled).toBe(false));
    expect(backend.actions()).toHaveLength(1);
    expect((screen.getByRole("radio", { name: "想玩" }) as HTMLInputElement).checked).toBe(true);
    backend.replies.act = saved;
    await user.click(submit());
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(backend.actions()).toHaveLength(2);
});

test("鍵盤所在的遊戲被篩掉後，取消多選或選範圍都不會選到它", async () => {
    const { backend, user } = await five();
    const all = backend.state.rows;
    const show = async (rows: typeof all, gone: boolean) => {
        backend.state.rows = rows;
        await act(() => backend.changed(true));
        await waitFor(() => expect(game(3) === null).toBe(gone));
    };
    for (const id of [1, 2, 3]) ctrl(id);
    await show([...all.slice(0, 2), ...all.slice(3)], true);
    expect(status()).toBe("已選 2 款");
    focus();
    await user.keyboard("{Escape}");
    await show(all, false);
    expect(picked()).toEqual([]);

    for (const id of [1, 2, 3]) ctrl(id);
    await show([...all.slice(0, 2), ...all.slice(3)], true);
    await show(all, false);
    shift(5);
    expect(picked()).toEqual([5]);
});

test("快速 Ctrl 點兩下同一列：選取後又取消，不會選取文字", async () => {
    await five();
    const down = { ctrlKey: true, detail: 2 };
    expect(fireEvent.mouseDown(game(2), down)).toBe(false);
    expect(document.activeElement).toBe(list());
    ctrl(2);
    // 先前選取的文字還在時，也不當成拖曳選字。
    vi.spyOn(window, "getSelection").mockReturnValue({ isCollapsed: false } as Selection);
    ctrl(2);
    expect(picked()).toEqual([]);
    vi.restoreAllMocks();
});

test("卡片：右鍵點在選取外只管那一款，點在選取內可以開設定視窗；Shift 點擊不選取文字", async () => {
    vi.spyOn(Element.prototype, "clientHeight", "get").mockReturnValue(4000);
    const { user } = await five("Cards");
    ctrl(1);
    ctrl(2);
    expect(fireEvent.mouseDown(game(3), { shiftKey: true })).toBe(false);
    fireEvent.contextMenu(game(4));
    expect(screen.queryByRole("menuitem", { name: /設定 \d+ 款/ })).toBeNull();
    await user.keyboard("{Escape}");
    fireEvent.contextMenu(game(2));
    await user.click(screen.getByRole("menuitem", { name: "設定 2 款的狀態與自評…" }));
    expect(screen.getByRole("dialog", { name: "設定 2 款的狀態與自評" })).toBeTruthy();
    vi.restoreAllMocks();
});

test("Ctrl＋Shift＋A 不全選，Alt＋方向鍵不移動選取", async () => {
    const { user } = await five();
    ctrl(2);
    focus();
    await user.keyboard("{Control>}{Shift>}a{/Shift}{/Control}{Alt>}{ArrowDown}{/Alt}");
    expect(picked()).toEqual([2]);
});

test("焦點在工具列或組字中按 Esc，不取消多選", async () => {
    await five();
    ctrl(1);
    ctrl(2);
    fireEvent.keyDown(screen.getByRole("searchbox"), { key: "Escape" });
    fireEvent.keyDown(list(), { key: "Escape", isComposing: true });
    expect(picked()).toEqual([1, 2]);
    fireEvent.keyDown(list(), { key: "Escape" });
    expect(picked()).toEqual([2]);
});
