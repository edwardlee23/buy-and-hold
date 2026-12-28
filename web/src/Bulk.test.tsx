import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { expect, test, vi } from "vitest";
import { sampleGameActions, sampleRows, sampleUi } from "./test/backend";
import { start } from "./test/start";
import type { Layout } from "./types";

const five = (layout: Layout = "Table") => start(sampleUi({ layout }), sampleRows(5));
const game = (id: number) => document.getElementById(`game-${id}`) as HTMLElement;
/** The games marked as selected on screen. */
const picked = () =>
    [...document.querySelectorAll('[id^="game-"][aria-selected="true"]')].map((e) =>
        Number(e.id.slice(5)),
    );
const ctrl = (id: number) => fireEvent.click(game(id), { ctrlKey: true });
const shift = (id: number) => fireEvent.click(game(id), { shiftKey: true });
const status = () => within(screen.getByRole("main")).getByRole("status").textContent;
const list = () => document.querySelector(".table, .cards") as HTMLElement;
const focus = () => act(() => list().focus());

test.each(["Table", "Cards"] as const)("%s: Ctrl toggles, Shift picks a range", async (layout) => {
    // jsdom has no layout; a height makes it build all the cards.
    vi.spyOn(Element.prototype, "clientHeight", "get").mockReturnValue(4000);
    await five(layout);
    expect(list().getAttribute("aria-multiselectable")).toBe("true");
    expect(status()).toBe("");
    ctrl(2);
    expect(picked()).toEqual([2]);
    expect(status()).toBe("");
    ctrl(4);
    expect(picked()).toEqual([2, 4]);
    expect(status()).toBe("已選 2 款"); // cjk-ok: zh-TW wording
    expect(screen.queryByRole("complementary")).toBeNull();
    ctrl(2);
    expect(picked()).toEqual([4]);
    // The anchor is the game last clicked with Ctrl, and stays when another range is picked.
    shift(5);
    expect(picked()).toEqual([2, 3, 4, 5]);
    shift(1);
    expect(picked()).toEqual([1, 2]);
    vi.restoreAllMocks();
});

test("with no anchor Shift selects only that game; a plain click goes back to one and opens the details panel", async () => {
    await five();
    shift(3);
    expect(picked()).toEqual([3]);
    shift(5);
    fireEvent.click(game(1));
    expect(picked()).toEqual([1]);
    expect(await screen.findByRole("complementary")).toBeTruthy();
});

test("a Shift click selects no text and still moves focus to the list; text selected before does not matter", async () => {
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

test("repeated clicks with Ctrl or Shift held do not open the notes dialog", async () => {
    const { backend } = await five();
    fireEvent.doubleClick(game(1), { ctrlKey: true });
    fireEvent.doubleClick(game(1), { shiftKey: true });
    fireEvent.doubleClick(game(2));
    await screen.findByRole("dialog");
    expect(backend.args("get_note")).toEqual([{ id: 2 }]);
});

test("keyboard: Shift+arrow selects a range, Ctrl+A selects all, an arrow goes back to one", async () => {
    const { user } = await five();
    focus();
    await user.keyboard("{ArrowDown}{Shift>}{ArrowDown}{ArrowDown}{/Shift}");
    expect(picked()).toEqual([1, 2, 3]);
    expect(list().getAttribute("aria-activedescendant")).toBe("game-3");
    await user.keyboard("{Shift>}{ArrowUp}{/Shift}");
    expect(picked()).toEqual([1, 2]);
    await user.keyboard("{Control>}a{/Control}");
    expect(picked()).toEqual([1, 2, 3, 4, 5]);
    expect(status()).toBe("已選 5 款"); // cjk-ok: zh-TW wording
    await user.keyboard("{ArrowDown}");
    expect(picked()).toEqual([3]);
});

test("Ctrl+A in an input field does not select all games", async () => {
    const { user } = await five();
    await user.click(screen.getByRole("searchbox"));
    await user.keyboard("{Control>}a{/Control}");
    expect(picked()).toEqual([]);
    fireEvent.click(game(1));
    await user.click(await screen.findByRole("textbox", { name: "備註" })); // cjk-ok: zh-TW wording
    await user.keyboard("{Control>}a{/Control}");
    expect(picked()).toEqual([1]);
});

test("Esc first cancels the multi-selection; a second press closes the details panel", async () => {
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

test("Esc closes only the open menu, or the details panel that has focus", async () => {
    const { user } = await five();
    fireEvent.click(game(2));
    const note = await screen.findByRole("textbox", { name: "備註" }); // cjk-ok: zh-TW wording
    ctrl(3);
    fireEvent.contextMenu(game(3));
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("menu")).toBeNull();
    expect(picked()).toEqual([2, 3]);
    await waitFor(() => expect(screen.getByRole("textbox", { name: "備註" })).not.toBe(note)); // cjk-ok: zh-TW wording
    await user.click(screen.getByRole("textbox", { name: "備註" })); // cjk-ok: zh-TW wording
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("complementary")).toBeNull();
    expect(picked()).toEqual([2, 3]);
});

test("after the button cancels the multi-selection, focus goes back to the list", async () => {
    const { user } = await five();
    ctrl(1);
    ctrl(2);
    await user.click(screen.getByRole("button", { name: "取消多選" })); // cjk-ok: zh-TW wording
    expect(picked()).toEqual([2]);
    expect(document.activeElement).toBe(list());
});

test("games no longer in the list leave the selection and are not selected again when they return", async () => {
    const { backend } = await five();
    const all = backend.state.rows;
    ctrl(1);
    ctrl(2);
    ctrl(3);
    backend.state.rows = all.slice(1);
    await act(() => backend.changed(true));
    await waitFor(() => expect(status()).toBe("已選 2 款")); // cjk-ok: zh-TW wording
    backend.state.rows = all;
    await act(() => backend.changed(true));
    await waitFor(() => expect(game(1)).toBeTruthy());
    expect(picked()).toEqual([2, 3]);
});

test("Ctrl-adding after the single selected game is filtered out does not keep the hidden game", async () => {
    const { backend } = await five();
    ctrl(1);
    backend.state.rows = backend.state.rows.slice(1);
    await act(() => backend.changed(true));
    await waitFor(() => expect(game(1)).toBeNull());
    ctrl(2);
    expect(status()).toBe("");
    ctrl(3);
    expect(status()).toBe("已選 2 款"); // cjk-ok: zh-TW wording
});

test("the selection stays when switching between table and cards, and goes back to one when the account changes", async () => {
    const { backend } = await five();
    ctrl(2);
    ctrl(1);
    backend.state.ui.layout = "Cards";
    await act(() => backend.changed(false));
    await screen.findByRole("listbox");
    expect(status()).toBe("已選 2 款"); // cjk-ok: zh-TW wording
    expect(picked()).toContain(1);
    backend.state.ui.account = 2;
    await act(() => backend.changed(true));
    await waitFor(() => expect(status()).toBe(""));
});

test("sends only after the count is seen and apply is pressed, without the fields not picked", async () => {
    const { backend, user } = await five();
    ctrl(1);
    ctrl(3);
    const open = () => user.click(screen.getByRole("button", { name: "設定狀態、自評與標籤…" })); // cjk-ok: zh-TW wording
    const dialog = () =>
        within(screen.getByRole("dialog", { name: "設定 2 款的狀態、自評與標籤" })); // cjk-ok: zh-TW wording
    const pick = (group: string, name: string) =>
        user.click(
            within(dialog().getByRole("group", { name: group })).getByRole("radio", { name }),
        );
    const submit = () => dialog().getByRole("button", { name: "套用到 2 款" }) as HTMLButtonElement; // cjk-ok: zh-TW wording

    await open();
    expect(submit().disabled).toBe(true);
    await pick("狀態", "想玩"); // cjk-ok: zh-TW wording
    await user.click(dialog().getByRole("button", { name: "取消" })); // cjk-ok: zh-TW wording
    expect(backend.actions()).toEqual([]);

    await open();
    expect(submit().disabled).toBe(true);
    await pick("狀態", "想玩"); // cjk-ok: zh-TW wording
    await user.click(submit());
    expect(screen.queryByRole("dialog")).toBeNull();
    await open();
    await pick("自評", "未設定"); // cjk-ok: zh-TW wording
    await user.click(submit());
    await open();
    await pick("狀態", "未設定"); // cjk-ok: zh-TW wording
    await pick("自評", "★★★★"); // cjk-ok: zh-TW wording
    await pick("狀態", "不改"); // cjk-ok: zh-TW wording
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

test("while the dialog is open the selection only shrinks and the count follows; changing the account closes it", async () => {
    const { backend, user } = await five();
    ctrl(1);
    ctrl(2);
    ctrl(3);
    await user.click(screen.getByRole("button", { name: "設定狀態、自評與標籤…" })); // cjk-ok: zh-TW wording
    backend.state.rows = backend.state.rows.slice(1);
    await act(() => backend.changed(true));
    expect(await screen.findByRole("button", { name: "套用到 2 款" })).toBeTruthy(); // cjk-ok: zh-TW wording
    backend.state.ui.account = 2;
    await act(() => backend.changed(true));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    ctrl(4);
    ctrl(5);
    expect(screen.queryByRole("dialog")).toBeNull();
});

test("a right click inside the selection can change all, with the count in the items; outside it, only that game", async () => {
    const { user } = await five();
    const items = () => screen.getAllByRole("menuitem").map((e) => e.textContent);
    ctrl(1);
    ctrl(2);
    fireEvent.contextMenu(game(4));
    expect(items()[0]).toBe("編輯註記…"); // cjk-ok: zh-TW wording
    expect(items()).toHaveLength(5);
    await user.keyboard("{Escape}");
    fireEvent.contextMenu(game(2));
    expect(items()).toEqual([
        "設定 2 款的狀態、自評與標籤…", // cjk-ok: zh-TW wording
        "編輯這一款的註記…", // cjk-ok: zh-TW wording
        "將 2 款遊戲加入佇列", // cjk-ok: zh-TW wording
        "強制更新這一款", // cjk-ok: zh-TW wording
        "在 Steam 應用程式開啟這一款", // cjk-ok: zh-TW wording
        "在瀏覽器開啟這一款的商店頁", // cjk-ok: zh-TW wording
    ]);
    await user.keyboard("{Enter}");
    expect(screen.getByRole("dialog", { name: "設定 2 款的狀態、自評與標籤" })).toBeTruthy(); // cjk-ok: zh-TW wording
});

test("the menu for several games leaves out Steam's own actions, which act on one game", async () => {
    const { backend } = await five();
    backend.replies.get_game_actions = () => sampleGameActions();
    const uninstall = { name: "解除安裝" }; // cjk-ok: zh-TW sample state
    fireEvent.contextMenu(game(3));
    expect(await screen.findByRole("menuitem", uninstall)).toBeTruthy();
    ctrl(3);
    ctrl(2);
    fireEvent.contextMenu(game(2));
    await act(async () => {});
    expect(picked()).toEqual([2, 3]);
    expect(screen.getByRole("menu")).toBeTruthy();
    expect(screen.queryByRole("menuitem", uninstall)).toBeNull();
    expect(backend.args("get_game_actions")).toEqual([{ id: 3 }]);
});

test("when not saved, the dialog and the picked fields stay, so it can be pressed again", async () => {
    const { backend, user } = await five();
    const saved = backend.replies.act;
    ctrl(1);
    ctrl(2);
    await user.click(screen.getByRole("button", { name: "設定狀態、自評與標籤…" })); // cjk-ok: zh-TW wording
    await user.click(screen.getByRole("radio", { name: "想玩" })); // cjk-ok: zh-TW wording
    const submit = () => screen.getByRole("button", { name: "套用到 2 款" }) as HTMLButtonElement; // cjk-ok: zh-TW wording
    backend.replies.act = () => ({ version: backend.version(), ok: false });
    const release = backend.hold("act");
    await user.dblClick(submit());
    await act(async () => release());
    await waitFor(() => expect(submit().disabled).toBe(false));
    expect(backend.actions()).toHaveLength(1);
    expect((screen.getByRole("radio", { name: "想玩" }) as HTMLInputElement).checked).toBe(true); // cjk-ok: zh-TW wording
    backend.replies.act = saved;
    await user.click(submit());
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(backend.actions()).toHaveLength(2);
});

test("once the game with the keyboard is filtered out, neither cancelling nor a range selects it", async () => {
    const { backend, user } = await five();
    const all = backend.state.rows;
    const show = async (rows: typeof all, gone: boolean) => {
        backend.state.rows = rows;
        await act(() => backend.changed(true));
        await waitFor(() => expect(game(3) === null).toBe(gone));
    };
    for (const id of [1, 2, 3]) ctrl(id);
    await show([...all.slice(0, 2), ...all.slice(3)], true);
    expect(status()).toBe("已選 2 款"); // cjk-ok: zh-TW wording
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

test("a fast Ctrl double click on one row selects and then unselects it, without selecting text", async () => {
    await five();
    const down = { ctrlKey: true, detail: 2 };
    expect(fireEvent.mouseDown(game(2), down)).toBe(false);
    expect(document.activeElement).toBe(list());
    ctrl(2);
    // Even while text selected before is still there, it does not count as a drag to select text.
    vi.spyOn(window, "getSelection").mockReturnValue({ isCollapsed: false } as Selection);
    ctrl(2);
    expect(picked()).toEqual([]);
    vi.restoreAllMocks();
});

test("cards: a right click outside the selection is for that game only, inside it can open the dialog; a Shift click selects no text", async () => {
    vi.spyOn(Element.prototype, "clientHeight", "get").mockReturnValue(4000);
    const { user } = await five("Cards");
    ctrl(1);
    ctrl(2);
    expect(fireEvent.mouseDown(game(3), { shiftKey: true })).toBe(false);
    fireEvent.contextMenu(game(4));
    expect(screen.queryByRole("menuitem", { name: /設定 \d+ 款/ })).toBeNull(); // cjk-ok: zh-TW wording
    await user.keyboard("{Escape}");
    fireEvent.contextMenu(game(2));
    await user.click(screen.getByRole("menuitem", { name: "設定 2 款的狀態、自評與標籤…" })); // cjk-ok: zh-TW wording
    expect(screen.getByRole("dialog", { name: "設定 2 款的狀態、自評與標籤" })).toBeTruthy(); // cjk-ok: zh-TW wording
    vi.restoreAllMocks();
});

test("Ctrl+Shift+A does not select all, and Alt+arrow does not move the selection", async () => {
    const { user } = await five();
    ctrl(2);
    focus();
    await user.keyboard("{Control>}{Shift>}a{/Shift}{/Control}{Alt>}{ArrowDown}{/Alt}");
    expect(picked()).toEqual([2]);
});

test("Esc with focus in the toolbar or during composition does not cancel the multi-selection", async () => {
    await five();
    ctrl(1);
    ctrl(2);
    fireEvent.keyDown(screen.getByRole("searchbox"), { key: "Escape" });
    fireEvent.keyDown(list(), { key: "Escape", isComposing: true });
    expect(picked()).toEqual([1, 2]);
    fireEvent.keyDown(list(), { key: "Escape" });
    expect(picked()).toEqual([2]);
});

test("a change saved after its dialog was closed does not close the one opened since", async () => {
    const { backend, user } = await start(sampleUi({ lang: "en" }), sampleRows(5));
    ctrl(1);
    ctrl(2);
    const press = (name: string) => user.click(screen.getByRole("button", { name }));
    await press("Set status, rating and tags…");
    await user.click(screen.getAllByRole("radio", { name: "Not set" })[0] as HTMLElement);
    const release = backend.hold("act");
    await press("Apply to 2 games");
    await press("Cancel");
    await press("Set status, rating and tags…");
    await act(async () => release());
    expect(backend.actions()).toHaveLength(1);
    expect(screen.getByRole("dialog")).toBeTruthy();
});
