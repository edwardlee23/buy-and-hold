import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, test, vi } from "vitest";
import { cardLayout } from "./Cards";
import { moveIndex, visibleRange } from "./list";
import { defaultWidth } from "./Table";
import {
    cellOf,
    menuGroups,
    sampleDetails,
    sampleGameActions,
    sampleRows,
    sampleStats,
    sampleUi,
} from "./test/backend";
import { enter, start } from "./test/start";

test("builds only the rows near the visible range", async () => {
    await start(sampleUi({ count: "共 5000 款" }), sampleRows(5000)); // cjk-ok: zh-TW sample state
    const rows = screen.getAllByRole("row");
    expect(rows.length).toBeGreaterThan(5);
    expect(rows.length).toBeLessThan(60);
    expect(screen.getByRole("grid").getAttribute("aria-rowcount")).toBe("5001");
});

test("the visible range does not go past the list", () => {
    expect(visibleRange(0, 500, 5000)).toEqual([0, 18]);
    expect(visibleRange(5000, 500, 5000)).toEqual([92, 118]);
    expect(visibleRange(249_500, 500, 5000)).toEqual([4982, 5000]);
    // After filtering the list is shorter, and the scroll position has not caught up yet.
    expect(visibleRange(249_500, 500, 3)).toEqual([3, 3]);
    expect(visibleRange(0, 500, 0)).toEqual([0, 0]);
});

test("texts from Steam are shown as plain text", async () => {
    const rows = sampleRows(1);
    const evil = '<img src="x" onerror="alert(1)">';
    if (rows[0]) rows[0].c[0] = evil;
    await start(sampleUi(), rows);
    expect(screen.getByRole("gridcell", { name: evil })).toBeTruthy();
    expect(document.querySelector("img[onerror]")).toBeNull();
});

test("a click on a column title sends the field and the Shift state", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("button", { name: "分數" })); // cjk-ok: zh-TW wording
    await user.keyboard("{Shift>}");
    await user.click(screen.getByRole("button", { name: "時數" })); // cjk-ok: zh-TW wording
    await user.keyboard("{/Shift}");
    expect(backend.actions()).toEqual([
        { type: "header", field: "Score", shift: false },
        { type: "header", field: "Playtime", shift: true },
    ]);
    expect(screen.getByRole("button", { name: "評價 ↓1" })).toBeTruthy(); // cjk-ok: zh-TW wording
});

test("moving, reversing, removing and adding sort levels", async () => {
    const { backend, user } = await start();
    const first = within(screen.getByRole("group", { name: "好評%" })); // cjk-ok: zh-TW wording
    await user.click(first.getByTitle("往後移")); // cjk-ok: zh-TW wording
    await user.click(first.getByTitle("切換方向")); // cjk-ok: zh-TW wording
    await user.click(first.getByTitle("移除這一層")); // cjk-ok: zh-TW wording
    await user.click(screen.getByRole("button", { name: "+ 加一層" })); // cjk-ok: zh-TW wording
    const panel = screen.getByRole("button", { name: "+ 加一層" }).nextElementSibling; // cjk-ok: zh-TW wording
    await user.click(within(panel as HTMLElement).getByRole("button", { name: "分數" })); // cjk-ok: zh-TW wording
    const second = within(screen.getByRole("group", { name: "名稱" })); // cjk-ok: zh-TW wording
    await user.click(second.getByTitle("往前移")); // cjk-ok: zh-TW wording
    expect(backend.actions()).toEqual([
        { type: "move_sort", field: "Rating", forward: false },
        { type: "flip_sort", field: "Rating" },
        { type: "remove_sort", field: "Rating" },
        { type: "add_sort", field: "Score" },
        { type: "move_sort", field: "Name", forward: true },
    ]);
});

test("fast typing sends only the last search text, and the screen does not jump back to old values", async () => {
    const { backend } = await start();
    const input = screen.getByRole("searchbox", { name: "搜尋名稱" }) as HTMLInputElement; // cjk-ok: zh-TW wording
    // Without a pause for a timer in between, however slow the computer is.
    for (const letter of "portal") enter(input, letter);
    // Background fetching also updates the state while typing.
    await act(() => backend.changed(false));
    expect(input.value).toBe("portal");
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    expect(backend.actions()[0]).toMatchObject({
        type: "filter",
        filter: { name_query: "portal" },
    });

    // A backend value (for example after switching views) replaces it when it arrives.
    const ui = sampleUi();
    backend.state.ui = { ...ui, filter: { ...ui.filter, name_query: "half" } };
    await act(() => backend.changed(false));
    await waitFor(() => expect(input.value).toBe("half"));
});

test("an old state from before sending, arriving while typing, drops no characters of the search text", async () => {
    const { backend } = await start();
    const input = screen.getByRole("searchbox", { name: "搜尋名稱" }) as HTMLInputElement; // cjk-ok: zh-TW wording
    backend.state.ui.progress = "Fetching 3/9";
    const release = backend.hold("get_rows");
    await act(() => backend.changed(true));
    enter(input, "por");
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    await act(async () => release());
    await screen.findByText("Fetching 3/9");
    enter(input, "tal");
    expect(input.value).toBe("portal");
    await waitFor(() => expect(backend.actions()).toHaveLength(2));
    expect(backend.state.ui.filter.name_query).toBe("portal");
});

test("of two sends in a row, only the result of the last can replace the input", async () => {
    const { backend } = await start();
    const input = screen.getByRole("searchbox", { name: "搜尋名稱" }) as HTMLInputElement; // cjk-ok: zh-TW wording
    const release = backend.hold("act");
    enter(input, "por");
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    enter(input, "tal");
    await act(async () => release());
    await act(() => backend.changed(false));
    expect(input.value).toBe("portal");
    await waitFor(() => expect(backend.state.ui.filter.name_query).toBe("portal"));
    expect(input.value).toBe("portal");
});

test("numeric conditions: checking brings a default value, and a number out of range reverts to the old value", async () => {
    const ui = sampleUi();
    const { backend, user } = await start({ ...ui, filter: { ...ui.filter, min_rating: 80 } });
    await user.click(screen.getByRole("button", { name: "更多篩選…" })); // cjk-ok: zh-TW wording
    const input = screen.getByRole("spinbutton", { name: "好評率至少（%）" }) as HTMLInputElement; // cjk-ok: zh-TW wording
    fireEvent.change(input, { target: { value: "300" } });
    fireEvent.blur(input);
    expect(input.value).toBe("80");
    await user.click(screen.getByRole("checkbox", { name: "價格至多 NT$" })); // cjk-ok: zh-TW wording
    await waitFor(() =>
        expect(backend.actions()).toEqual([
            { type: "filter", filter: { min_rating: 80 } },
            { type: "filter", filter: { price_max: 300 } },
        ]),
    );
});

test("rows are fetched again only on a change notice", async () => {
    const { backend } = await start();
    const before = backend.count("get_rows");
    backend.state.ui = sampleUi({ progress: "Fetching 3/9" });
    await act(() => backend.changed(false));
    await screen.findByText("Fetching 3/9");
    expect(backend.count("get_rows")).toBe(before);
    backend.state.rows = sampleRows(1);
    await act(() => backend.changed(true));
    await waitFor(() => expect(screen.queryByText("Game 2")).toBeNull());
});

test("after reading the list fails, the next update reads the list again", async () => {
    const { backend } = await start();
    const reply = backend.replies.get_rows;
    backend.replies.get_rows = () => {
        throw "reading failed";
    };
    backend.state.rows = sampleRows(1);
    await act(() => backend.changed(true));
    expect((await screen.findByRole("alert")).textContent).toContain("reading failed");
    backend.replies.get_rows = reply;
    await act(() => backend.changed(false));
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
    expect(screen.queryByText("Game 2")).toBeNull();
});

test("updates received while reading fails are not missed", async () => {
    const { backend } = await start();
    const reply = backend.replies.get_rows;
    let fail = () => {};
    backend.replies.get_rows = () =>
        new Promise((_, reject) => {
            fail = () => reject("reading failed");
        });
    await act(() => backend.changed(true));
    backend.replies.get_rows = reply;
    backend.state.rows = sampleRows(1);
    await act(() => backend.changed(false));
    await act(async () => fail());
    await waitFor(() => expect(screen.queryByText("Game 2")).toBeNull());
    expect(screen.queryByRole("alert")).toBeNull();
});

test("a collection that cannot be picked shows the reason; picking one sends it", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("button", { name: "收藏：所有收藏" })); // cjk-ok: zh-TW wording
    const disabled = screen.getByRole("button", { name: /合作/ }) as HTMLButtonElement; // cjk-ok: Steam collection sample
    expect(disabled.disabled).toBe(true);
    expect(disabled.title).toBe("需要 API key"); // cjk-ok: zh-TW sample state
    await user.click(screen.getByRole("button", { name: "解謎" })); // cjk-ok: Steam collection sample
    expect(backend.actions()).toEqual([{ type: "collection", choice: { One: "uc-1" } }]);
});

test("views: switching, saving as new, and no saving without changes", async () => {
    const { backend, user } = await start();
    const open = () => user.click(screen.getByRole("button", { name: "檢視：Backlog" })); // cjk-ok: zh-TW wording
    await open();
    expect((screen.getByRole("button", { name: "儲存" }) as HTMLButtonElement).disabled).toBe(true); // cjk-ok: zh-TW wording
    await user.type(screen.getByRole("textbox", { name: "檢視名稱" }), "New view"); // cjk-ok: zh-TW wording
    await user.click(screen.getByRole("button", { name: "另存新檢視" })); // cjk-ok: zh-TW wording
    await user.click(screen.getByRole("button", { name: "Acclaimed" }));
    expect(backend.actions()).toEqual([
        { type: "view", action: { SaveAs: "New view" } },
        { type: "view", action: { Switch: "Acclaimed" } },
    ]);
});

test("context menu actions", async () => {
    const { backend, user } = await start();
    const menu = async (name: string) => {
        fireEvent.contextMenu(screen.getByRole("gridcell", { name: "Game 2" }));
        await user.click(screen.getByRole("menuitem", { name }));
        expect(screen.queryByRole("menu")).toBeNull();
    };
    await menu("強制更新這一款"); // cjk-ok: zh-TW wording
    await menu("在 Steam 應用程式開啟"); // cjk-ok: zh-TW wording
    await menu("在瀏覽器開啟商店頁"); // cjk-ok: zh-TW wording
    expect(backend.actions()).toEqual([
        { type: "force", id: 2 },
        { type: "open_steam", id: 2 },
        { type: "open_store", id: 2 },
    ]);
    await menu("編輯註記…"); // cjk-ok: zh-TW wording
    expect(await screen.findByRole("dialog", { name: "編輯註記：Game 2" })).toBeTruthy(); // cjk-ok: zh-TW wording
});

test("the context menu lists Steam's actions exactly as the back end offers them", async () => {
    const { backend, user } = await start();
    backend.replies.get_game_actions = ({ id }) => (id === 2 ? sampleGameActions() : []);
    fireEvent.contextMenu(screen.getByRole("gridcell", { name: "Game 2" }));
    const menu = screen.getByRole("menu");
    const own = [
        "編輯註記…", // cjk-ok: zh-TW wording
        "加入佇列", // cjk-ok: zh-TW wording
        "強制更新這一款", // cjk-ok: zh-TW wording
        "在 Steam 應用程式開啟", // cjk-ok: zh-TW wording
        "在瀏覽器開啟商店頁", // cjk-ok: zh-TW wording
    ];
    await waitFor(() =>
        expect(menuGroups(menu)).toEqual([
            own,
            ...sampleGameActions().map((g) => g.map((i) => i.label)),
        ]),
    );
    expect(backend.args("get_game_actions")).toEqual([{ id: 2 }]);
    await user.click(within(menu).getByRole("menuitem", { name: "解除安裝" })); // cjk-ok: zh-TW wording
    expect(screen.queryByRole("menu")).toBeNull();
    expect(backend.actions()).toEqual([{ type: "game", id: 2, action: "uninstall" }]);
    // A game the back end offers nothing for has only the app's own items, and no line.
    fireEvent.contextMenu(screen.getByRole("gridcell", { name: "Game 1" }));
    await waitFor(() => expect(backend.args("get_game_actions")).toHaveLength(2));
    expect(menuGroups(screen.getByRole("menu"))).toEqual([own]);
});

test("scrolling inside a long context menu keeps it open; scrolling elsewhere closes it", async () => {
    await start();
    fireEvent.contextMenu(screen.getByRole("gridcell", { name: "Game 2" }));
    fireEvent.scroll(screen.getByRole("menu"));
    expect(screen.queryByRole("menu")).toBeTruthy();
    fireEvent.scroll(document);
    expect(screen.queryByRole("menu")).toBeNull();
});

test("a double click on a row edits notes, and closing the dialog sends text not saved yet", async () => {
    const { backend, user } = await start();
    await user.dblClick(screen.getByRole("gridcell", { name: "Game 1" }));
    const dialog = await screen.findByRole("dialog");
    const input = within(dialog).getByRole("textbox");
    // While an input method composes, the pause sends nothing, however slowly the clicks go: only
    // closing the dialog can send it. setup.ts ends the composition after the test.
    fireEvent.compositionStart(input);
    await user.click(within(dialog).getByRole("radio", { name: "想玩" })); // cjk-ok: zh-TW wording
    await user.type(input, "Fun");
    expect(backend.actions()).toEqual([]);
    await user.click(within(dialog).getByRole("button", { name: "關閉" })); // cjk-ok: zh-TW wording
    await waitFor(() =>
        expect(backend.actions()).toEqual([
            {
                type: "save_note",
                account: 1,
                id: 1,
                change: { status: "want", text: "Fun" },
                editor: expect.any(Number),
            },
        ]),
    );
});

test("notes dialog: after saving the screen updates and the typed text stays", async () => {
    const { backend, user } = await start();
    await user.dblClick(screen.getByRole("gridcell", { name: "Game 1" }));
    const input = within(await screen.findByRole("dialog")).getByRole("textbox");
    enter(input, "Fun");
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    backend.state.ui.progress = "Fetching 3/9";
    await act(() => backend.changed(false));
    await screen.findByText("Fetching 3/9");
    expect((input as HTMLTextAreaElement).value).toBe("Fun");
});

test("switching accounts closes the notes dialog of the previous account", async () => {
    const { backend, user } = await start();
    await user.dblClick(screen.getByRole("gridcell", { name: "Game 1" }));
    await screen.findByRole("dialog");
    backend.state.ui = sampleUi({ account: 2 });
    await act(() => backend.changed(true));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
});

test("switching accounts and back does not reopen the notes dialog by itself", async () => {
    const { backend, user } = await start();
    await user.dblClick(screen.getByRole("gridcell", { name: "Game 1" }));
    const dialog = within(await screen.findByRole("dialog"));
    enter(dialog.getByRole("textbox"), "New text");
    for (const account of [2, 1]) {
        backend.state.ui = sampleUi({ account, progress: `Account ${account}` });
        await act(() => backend.changed(true));
        await screen.findByText(`Account ${account}`);
        expect(screen.queryByRole("dialog")).toBeNull();
    }
    expect(backend.actions()).toMatchObject([{ type: "save_note", change: { text: "New text" } }]);
});

test("notes that cannot be read show the reason", async () => {
    const { backend, user } = await start();
    const reply = backend.replies.get_note;
    backend.replies.get_note = () => {
        throw "notes not read, cannot edit";
    };
    const edit = async () => {
        fireEvent.contextMenu(screen.getByRole("gridcell", { name: "Game 1" }));
        await user.click(screen.getByRole("menuitem", { name: "編輯註記…" })); // cjk-ok: zh-TW wording
    };
    await edit();
    expect((await screen.findByRole("alert")).textContent).toContain("notes not read, cannot edit");
    backend.replies.get_note = reply;
    await edit();
    await screen.findByRole("dialog");
    expect(screen.queryByRole("alert")).toBeNull();
});

test("opening the edit dialog with an unsaved comment in the details panel saves it before reading", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const input = await screen.findByRole("textbox", { name: "備註" }); // cjk-ok: zh-TW wording
    const release = backend.hold("act");
    enter(input, "Fun");
    await user.dblClick(screen.getByRole("gridcell", { name: "Game 1" }));
    expect(backend.actions()).toMatchObject([{ type: "save_note", change: { text: "Fun" } }]);
    expect(backend.count("get_note")).toBe(0);
    await act(async () => release());
    await screen.findByRole("dialog");
});

test("API key: a wrong format stays in the dialog, a saved key closes it", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("button", { name: "API key…" }));
    const input = screen.getByLabelText("輸入新的 key") as HTMLInputElement; // cjk-ok: zh-TW wording
    expect(input.type).toBe("password");
    backend.replies.set_key = () => {
        throw "wrong format: expected 32 hex characters";
    };
    await user.type(input, "abc{Enter}");
    expect((await screen.findByRole("alert")).textContent).toContain("wrong format");
    backend.replies.set_key = () => undefined;
    await user.click(screen.getByRole("button", { name: "儲存" })); // cjk-ok: zh-TW wording
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(backend.args("set_key")).toEqual([{ key: "abc" }, { key: "abc" }]);
});

/** Presses Enter on a new key, and closes the dialog while the save is under way. */
const closeDuringSave = async (save: () => void) => {
    const { backend, user } = await start(sampleUi({ lang: "en" }));
    let finish = () => {};
    const saving = new Promise<void>((done) => {
        finish = done;
    });
    backend.replies.set_key = () => saving.then(save);
    const press = (name: string) => user.click(screen.getByRole("button", { name }));
    await press("API key…");
    await user.type(screen.getByLabelText("Enter a new key"), "abc{Enter}");
    await press("Cancel");
    return { backend, press, finish: () => act(async () => finish()) };
};
const refuse = () => {
    throw "wrong format";
};

test.each([
    ["Settings…", "Settings"],
    ["API key…", "Steam Web API key"],
])("a key saved late closes no other dialog: %s", async (button, name) => {
    const { press, finish } = await closeDuringSave(() => undefined);
    await press(button);
    await finish();
    expect(screen.getByRole("dialog", { name })).toBeTruthy();
    expect(screen.queryByRole("alert")).toBeNull();
});

test("a key refused after its dialog was closed is reported until closed or a key is saved", async () => {
    const { backend, press, finish } = await closeDuringSave(refuse);
    await press("Settings…");
    await finish();
    const settings = screen.getByRole("dialog", { name: "Settings" });
    const messages = within(screen.getByRole("region", { name: "Messages" }));
    expect(messages.getByRole("alert").textContent).toContain("wrong format");
    // The window that is open covers the message, so an action done there must not remove it.
    const updates = within(settings).getByRole("checkbox", { name: /updates/ });
    await act(async () => fireEvent.click(updates));
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    await act(() => backend.changed(false));
    expect(messages.getByRole("alert").textContent).toContain("wrong format");
    await press("Close");
    await press("Close this message");
    expect(screen.queryByRole("alert")).toBeNull();
});

test("saving a key removes the message about an earlier one", async () => {
    const { backend, press, finish } = await closeDuringSave(refuse);
    await finish();
    expect(screen.getByRole("alert").textContent).toContain("wrong format");
    backend.replies.set_key = () => undefined;
    await press("API key…");
    await press("Save");
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(screen.queryByRole("alert")).toBeNull();
});

test("the error bar can be closed", async () => {
    const { backend, user } = await start(
        sampleUi({ errors: ["network error (×2)"], dropped: "1 earlier error left out" }),
    );
    for (const b of screen.getAllByRole("button", { name: "關閉" })) await user.click(b); // cjk-ok: zh-TW wording
    expect(backend.actions()).toEqual([
        { type: "dismiss_dropped" },
        { type: "dismiss_error", line: "network error (×2)" },
    ]);
});

test("a notice changes a status that is always there, and can be closed", async () => {
    const notice = "Desktop shortcut created: D:\\Desktop\\Game 1.url";
    const { backend, user } = await start();
    const header = within(screen.getByRole("banner"));
    const status = header.getByRole("status");
    expect(status.textContent).toBe("");
    // style.css hides the message area only while it is empty, so Tab does not stop there.
    const messages = document.querySelector(".errors") as HTMLElement;
    expect(messages.matches(":empty")).toBe(true);
    const close = { name: "關閉這則訊息" }; // cjk-ok: zh-TW wording
    expect(header.queryByRole("button", close)).toBeNull();
    backend.state.ui.notice = notice;
    await act(() => backend.changed(false));
    await waitFor(() => expect(status.textContent).toBe(notice));
    expect(header.getByRole("status")).toBe(status);
    expect(messages.matches(":empty")).toBe(true);
    expect(screen.queryByRole("alert")).toBeNull();
    await user.click(header.getByRole("button", close));
    expect(backend.actions()).toEqual([{ type: "dismiss_notice" }]);
});

test("errors, failed actions and restore results share one region that scrolls by keyboard", async () => {
    const { backend, user } = await start(sampleUi({ errors: ["network error"] }));
    backend.replies.act = () => {
        throw new Error("no response");
    };
    await user.click(screen.getByRole("button", { name: "卡片" })); // cjk-ok: zh-TW wording
    const failure = await screen.findByText(/操作失敗/); // cjk-ok: zh-TW wording
    const area = screen.getByRole("region", { name: "訊息" }); // cjk-ok: zh-TW wording
    expect(area.contains(failure)).toBe(true);
    expect(area.contains(screen.getByText("network error"))).toBe(true);
    expect(area.tabIndex).toBe(0);
});

test("score settings: sliders, presets and tag preferences", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("button", { name: "分數設定…" })); // cjk-ok: zh-TW wording
    fireEvent.change(screen.getByRole("slider", { name: /好評/ }), { target: { value: "9" } }); // cjk-ok: zh-TW wording
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    await user.click(screen.getByRole("button", { name: "口碑優先" })); // cjk-ok: zh-TW wording
    await user.click(screen.getByRole("button", { name: "移除動作" })); // cjk-ok: Steam tag sample
    await user.selectOptions(screen.getByRole("combobox", { name: "加入標籤" }), "獨立"); // cjk-ok: Steam tag sample
    expect(backend.actions()).toEqual([
        { type: "weight", index: 0, value: 9 },
        { type: "preset", index: 1 },
        { type: "tag_pref", id: 19, pref: null },
        { type: "tag_pref", id: 492, pref: 1 },
    ]);
});

test("the current preset is matched by id and shown by its label", async () => {
    const ui = sampleUi();
    ui.score.presets = [
        { id: "balanced", label: "acclaimed" },
        { id: "acclaimed", label: "Well reviewed" },
    ];
    ui.score.preset = "acclaimed";
    const { user } = await start(ui);
    await user.click(screen.getByRole("button", { name: "分數設定…" })); // cjk-ok: zh-TW wording
    expect(screen.getByRole("button", { name: "Well reviewed", pressed: true })).toBeTruthy();
    expect(screen.getByRole("button", { name: "acclaimed", pressed: false })).toBeTruthy();
    expect(screen.getByText("目前：Well reviewed")).toBeTruthy(); // cjk-ok: zh-TW wording
});

test("a thumbnail that fails to load shows the reason, and is tried again when the version changes", async () => {
    const { backend } = await start(sampleUi(), sampleRows(1));
    const button = screen.getByRole("button", { name: "在 Steam 收藏庫開啟Game 1" }); // cjk-ok: zh-TW wording
    const image = () => button.querySelector("img");
    fireEvent.error(image() as HTMLImageElement);
    expect(button.textContent).toBe("…");
    backend.state.rows = sampleRows(1).map((r) => ({ ...r, x: true }));
    await act(() => backend.changed(true));
    await waitFor(() => expect(button.textContent).toBe("無資料")); // cjk-ok: zh-TW wording
    backend.state.rows = sampleRows(1).map((r) => ({ ...r, t: 1 }));
    await act(() => backend.changed(true));
    await waitFor(() => expect(image()?.src).toBe("http://thumb.localhost/1?v=1"));
});

test("statistics: shows the day recording began, the daily chart and the most played games", async () => {
    const { user } = await start();
    await user.click(screen.getByRole("button", { name: "統計…" })); // cjk-ok: zh-TW wording
    const dialog = within(await screen.findByRole("dialog", { name: "近 30 天遊玩統計" })); // cjk-ok: zh-TW wording
    expect(await dialog.findByText(/從 2026-12-01\s*開始記錄/)).toBeTruthy(); // cjk-ok: zh-TW wording
    expect(dialog.queryByText(/含更早/)).toBeNull(); // cjk-ok: zh-TW wording
    const chart = dialog.getByRole("img", { name: /最多的是 2026-12-16，2.5 小時/ }); // cjk-ok: zh-TW wording
    expect(dialog.getByText("最多：12/16，2.5 小時")).toBeTruthy(); // cjk-ok: zh-TW wording
    const bars = [...chart.querySelectorAll("span")].map((b) => b.style.height);
    expect(bars).toEqual(["40%", "0%", "100%"]);
    await user.hover(chart.children[0] as HTMLElement);
    expect(dialog.getByText("12/14：1.0 小時")).toBeTruthy(); // cjk-ok: zh-TW wording
    expect(dialog.getAllByRole("listitem")).toHaveLength(2);
});

test("statistics: explains when hours may include time before the last 30 days", async () => {
    const { backend, user } = await start();
    backend.replies.get_stats = () => ({ ...sampleStats(), earlier: true });
    await user.click(screen.getByRole("button", { name: "統計…" })); // cjk-ok: zh-TW wording
    expect(await screen.findByText(/標示「含更早」的時數/)).toBeTruthy(); // cjk-ok: zh-TW wording
});

test("statistics: explains when there is no record yet", async () => {
    const { backend, user } = await start();
    backend.replies.get_stats = () => ({
        ...sampleStats(),
        since: null,
        recorded: false,
        bars: [],
        games: [],
    });
    await user.click(screen.getByRole("button", { name: "統計…" })); // cjk-ok: zh-TW wording
    expect(await screen.findByText(/還沒有紀錄/)).toBeTruthy(); // cjk-ok: zh-TW wording
});

test("price column: marks the lowest ever, and the tooltip says from which day it was recorded", async () => {
    const rows = sampleRows(2);
    const hint = "記錄以來最低：NT$ 80（2026-12-10）\n從 2026-12-01 開始記錄"; // cjk-ok: zh-TW wording
    if (rows[0]) Object.assign(rows[0], { s: "史低（記錄以來）", h: hint }); // cjk-ok: zh-TW sample state
    for (const r of rows) r.c[cellOf("price")] = "NT$ 80";
    await start(sampleUi(), rows);
    const cells = screen.getAllByRole("gridcell", { name: /NT\$ 80/ });
    expect(cells.map((c) => c.textContent)).toEqual(["史低（記錄以來）NT$ 80", "NT$ 80"]); // cjk-ok: zh-TW wording
    expect(cells.map((c) => c.title)).toEqual([`NT$ 80\n${hint}`, "NT$ 80"]);
});

test("card mode: with 5,000 games only the cards near the visible range are built, in the same order as the table", async () => {
    const { backend, user } = await start(sampleUi({ count: "共 5000 款" }), sampleRows(5000)); // cjk-ok: zh-TW sample state
    await user.click(screen.getByRole("button", { name: "卡片" })); // cjk-ok: zh-TW wording
    expect(backend.actions()).toEqual([{ type: "layout", layout: "Cards" }]);
    backend.state.ui = sampleUi({ count: "共 5000 款", layout: "Cards" }); // cjk-ok: zh-TW sample state
    await act(() => backend.changed(false));
    const list = within(await screen.findByRole("listbox", { name: "遊戲清單" })); // cjk-ok: zh-TW wording
    const cards = list.getAllByRole("option");
    expect(cards.length).toBeGreaterThan(0);
    expect(cards.length).toBeLessThan(60);
    expect(cards[0]?.getAttribute("aria-setsize")).toBe("5000");
    expect(cards.map((c) => c.title).slice(0, 2)).toEqual(["Game 1", "Game 2"]);
    expect(screen.queryByRole("grid")).toBeNull();
});

test("a hidden column is left out of the table", async () => {
    const ui = sampleUi();
    const hidden = ui.columns.findIndex((c) => c.id === "updated");
    ui.columns = ui.columns.map((c) => ({ ...c, shown: c.id !== "updated" }));
    await start(ui);
    const titles = screen.getAllByRole("columnheader").map((h) => h.textContent ?? "");
    expect(titles).toHaveLength(ui.columns.length - 1);
    expect(titles).not.toContain(ui.columns[hidden]?.title);
    const tracks = screen.getByRole("grid").style.getPropertyValue("--columns").split(" ");
    expect(tracks).toHaveLength(ui.columns.length - 1);
    const row = screen.getAllByRole("row")[1];
    expect(row?.querySelectorAll("[role=gridcell]")).toHaveLength(ui.columns.length - 1);
});

test("the score cell keeps its number as the name and draws a bar of how full it is", async () => {
    const rows = sampleRows(2);
    if (rows[1]) {
        rows[1].c[1] = "無資料"; // cjk-ok: zh-TW sample state
        delete rows[1].p;
    }
    await start(sampleUi(), rows);
    const scored = screen.getByRole("gridcell", { name: "72" });
    expect(scored.classList).toContain("score");
    const bar = scored.querySelector(".score-bar");
    expect(bar?.getAttribute("aria-hidden")).toBe("true");
    expect((bar?.firstChild as HTMLElement | null)?.style.width).toBe("72%");
    const unscored = screen.getByRole("gridcell", { name: "無資料" }); // cjk-ok: zh-TW sample state
    expect(unscored.querySelector(".score-bar")).toBeNull();
});

test("the reviews cell is coloured by its rating class, and plain without one", async () => {
    const rows = sampleRows(3);
    if (rows[1]) {
        rows[1].c[3] = "35% · Mostly Negative (40 reviews)";
        rows[1].r = "negative";
    }
    if (rows[2]) {
        rows[2].c[3] = "Need more user reviews (4 reviews)";
        delete rows[2].r;
    }
    await start(sampleUi(), rows);
    const positive = screen.getByRole("gridcell", { name: "95% · 極度好評（1,234 則）" }); // cjk-ok: zh-TW sample state
    expect(positive.className).toBe("review-positive");
    const negative = screen.getByRole("gridcell", { name: /Mostly Negative/ });
    expect(negative.className).toBe("review-negative");
    const unrated = screen.getByRole("gridcell", { name: /Need more/ });
    expect(unrated.className).toBe("");
    // Other cells never take a rating colour.
    expect(screen.getAllByRole("gridcell", { name: "2026-11-02" })[0]?.className).toBe("");
});

test("dragging to resize a column saves the width, which stays after switching the display", async () => {
    const { backend, user } = await start();
    const width = (title: RegExp) => {
        const titles = screen.getAllByRole("columnheader").map((h) => h.textContent ?? "");
        const columns = screen.getByRole("grid").style.getPropertyValue("--columns").split(" ");
        return columns[titles.findIndex((t) => title.test(t))];
    };
    const drag = (title: RegExp, by: number) => {
        const grip = screen.getByRole("columnheader", { name: title }).querySelector(".grip");
        fireEvent.pointerDown(grip as Element, { clientX: 100 });
        fireEvent.pointerMove(grip as Element, { clientX: 100 + by / 2 });
        fireEvent.pointerMove(grip as Element, { clientX: 100 + by });
        fireEvent(grip as Element, new Event("lostpointercapture"));
        fireEvent.pointerMove(grip as Element, { clientX: 900 });
    };
    expect(width(/^名稱/)).toBe("260px"); // cjk-ok: zh-TW wording
    drag(/^名稱/, 100); // cjk-ok: zh-TW wording
    drag(/^時數/, -500); // cjk-ok: zh-TW wording
    expect(width(/^名稱/)).toBe("360px"); // cjk-ok: zh-TW wording
    expect(width(/^時數/)).toBe("50px"); // cjk-ok: zh-TW wording
    for (const [label, layout] of [
        ["卡片", "Cards"], // cjk-ok: zh-TW wording
        ["表格", "Table"], // cjk-ok: zh-TW wording
    ] as const) {
        await user.click(screen.getByRole("button", { name: label }));
        backend.state.ui.layout = layout;
        await act(() => backend.changed(false));
        await screen.findByRole(layout === "Table" ? "grid" : "listbox");
    }
    expect(width(/^名稱/)).toBe("360px"); // cjk-ok: zh-TW wording
    expect(width(/^時數/)).toBe("50px"); // cjk-ok: zh-TW wording
    expect(backend.actions().map((a) => a.type)).toEqual(["column_widths", "layout", "layout"]);
});

test.each([
    [640, 300, "-88px"],
    [1400, 300, "0px"],
])("panels stay left of the window's right edge: width %s", async (windowWidth, left, shift) => {
    vi.spyOn(document.documentElement, "clientWidth", "get").mockReturnValue(windowWidth);
    vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(420);
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue(
        new DOMRect(left, 0, 100, 20),
    );
    const { user } = await start();
    await user.click(screen.getByRole("button", { name: "更多篩選…" })); // cjk-ok: zh-TW wording
    expect(document.querySelector<HTMLElement>(".panel")?.style.left).toBe(shift);
    vi.restoreAllMocks();
});

test("card size depends on the width", () => {
    expect(cardLayout(0, 76).columns).toBe(1);
    expect(cardLayout(699, 76).columns).toBe(2);
    expect(cardLayout(700, 76)).toMatchObject({ columns: 3, cardWidth: 220 });
});

test("arrow key moves do not go past the list", () => {
    expect(moveIndex("ArrowDown", -1, 10, 3)).toBe(0);
    expect(moveIndex("ArrowDown", 1, 10, 3)).toBe(4);
    expect(moveIndex("ArrowDown", 8, 10, 3)).toBe(9);
    expect(moveIndex("ArrowUp", 1, 10, 3)).toBe(0);
    expect(moveIndex("ArrowRight", 2, 10, 3)).toBe(3);
    expect(moveIndex("ArrowRight", 2, 10, 1)).toBeNull();
    expect(moveIndex("End", 2, 10, 1)).toBe(9);
    expect(moveIndex("ArrowDown", -1, 0, 1)).toBeNull();
    expect(moveIndex("a", 2, 10, 1)).toBeNull();
});

test.each(["Table", "Cards"] as const)("keyboard use: %s", async (layout) => {
    const { user } = await start(sampleUi({ layout }), sampleRows(5));
    const list = screen.getByRole(layout === "Table" ? "grid" : "listbox", { name: "遊戲清單" }); // cjk-ok: zh-TW wording
    act(() => list.focus());
    await user.keyboard("{Enter}");
    expect(screen.queryByRole("complementary")).toBeNull();
    await user.keyboard("{ArrowDown}{ArrowDown}");
    expect(list.getAttribute("aria-activedescendant")).toBe("game-2");
    await user.keyboard("{Enter}");
    await screen.findByRole("complementary", { name: "詳細資料：Game 2" }); // cjk-ok: zh-TW wording
    await user.keyboard("{ArrowDown}");
    await screen.findByRole("complementary", { name: "詳細資料：Game 3" }); // cjk-ok: zh-TW wording
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("complementary")).toBeNull();
    expect(document.activeElement).toBe(list);
});

test.each(["Table", "Cards"] as const)("keyboard use of the context menu: %s", async (layout) => {
    const { user } = await start(sampleUi({ layout }), sampleRows(5));
    const list = screen.getByRole(layout === "Table" ? "grid" : "listbox", { name: "遊戲清單" }); // cjk-ok: zh-TW wording
    act(() => list.focus());
    await user.keyboard("{ArrowDown}");
    const open = () => fireEvent.contextMenu(document.querySelector("#game-2") as HTMLElement);
    const focused = () => document.activeElement?.textContent;
    open();
    expect(focused()).toBe("編輯註記…"); // cjk-ok: zh-TW wording
    for (const [key, name] of [
        ["ArrowDown", "加入佇列"], // cjk-ok: zh-TW wording
        ["ArrowUp", "編輯註記…"], // cjk-ok: zh-TW wording
        ["ArrowUp", "在瀏覽器開啟商店頁"], // cjk-ok: zh-TW wording
        ["ArrowDown", "編輯註記…"], // cjk-ok: zh-TW wording
        ["End", "在瀏覽器開啟商店頁"], // cjk-ok: zh-TW wording
        ["Home", "編輯註記…"], // cjk-ok: zh-TW wording
    ]) {
        await user.keyboard(`{${key}}`);
        expect(focused()).toBe(name);
    }
    expect(list.getAttribute("aria-activedescendant")).toBe("game-1");

    for (const close of [
        () => user.keyboard("{Escape}"),
        () => user.keyboard("{Tab}"),
        () => user.keyboard("{ArrowDown}{Enter}"),
        () => fireEvent.scroll(list),
        () => fireEvent.pointerDown(document.body),
    ]) {
        if (!screen.queryByRole("menu")) open();
        await close();
        expect(screen.queryByRole("menu")).toBeNull();
        expect(document.activeElement).toBe(list);
    }
    await user.keyboard("{ArrowDown}");
    expect(list.getAttribute("aria-activedescendant")).toBe("game-2");
});

test("however a dialog is closed, focus goes back to where it was", async () => {
    const { backend, user } = await start();
    backend.replies.set_key = () => undefined;
    const opener = screen.getByRole("button", { name: "API key…" });
    for (const close of [
        () => user.click(screen.getByRole("button", { name: "關閉" })), // cjk-ok: zh-TW wording
        () => user.click(screen.getByRole("button", { name: "取消" })), // cjk-ok: zh-TW wording
        () => user.type(screen.getByLabelText("輸入新的 key"), "abc{Enter}"), // cjk-ok: zh-TW wording
        () => act(() => (screen.getByRole("dialog") as HTMLDialogElement).close()),
    ]) {
        await user.click(opener);
        expect(screen.getByRole("dialog").contains(document.activeElement)).toBe(true);
        await close();
        await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
        expect(document.activeElement).toBe(opener);
    }
});

test("after picking in a drop-down menu, focus goes back to the button", async () => {
    const { user } = await start();
    const button = screen.getByRole("button", { name: "收藏：所有收藏" }); // cjk-ok: zh-TW wording
    await user.click(button);
    await user.click(screen.getByRole("button", { name: "解謎" })); // cjk-ok: Steam collection sample
    expect(screen.queryByRole("button", { name: "解謎" })).toBeNull(); // cjk-ok: Steam collection sample
    expect(document.activeElement).toBe(button);
});

test("details panel: clicking a tag adds it to the filter, clicking again removes it; notes are edited in place", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const panel = within(await screen.findByRole("complementary"));
    expect(panel.getByText("無資料")).toBeTruthy(); // cjk-ok: zh-TW wording
    await user.click(panel.getByRole("button", { name: "獨立" })); // cjk-ok: Steam tag sample
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    const ui = sampleUi();
    backend.state.ui = { ...ui, filter: { ...ui.filter, tag_ids: [19, 492] } };
    await act(() => backend.changed(false));
    const tag = await panel.findByRole("button", { name: "獨立", pressed: true }); // cjk-ok: Steam tag sample
    await user.click(tag);
    await waitFor(() =>
        expect(backend.actions()).toEqual([
            { type: "filter_item", item: { tag_ids: 492 }, on: true },
            { type: "filter_item", item: { tag_ids: 492 }, on: false },
        ]),
    );
    await user.click(panel.getByRole("radio", { name: "★★★" }));
    await waitFor(() => expect(backend.actions()).toHaveLength(3));
    expect(backend.actions()[2]).toEqual({
        type: "save_note",
        account: 1,
        id: 1,
        change: { rating: 3 },
        editor: expect.any(Number),
    });
});

test("details panel: an excluded tag can be told apart, and one click includes it", async () => {
    const ui = sampleUi();
    ui.filter.tag_excluded = [492];
    const { backend, user } = await start(ui);
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const panel = within(await screen.findByRole("complementary"));
    await user.click(panel.getByRole("button", { name: "獨立（已排除）", pressed: false })); // cjk-ok: zh-TW wording
    expect(panel.getByRole("button", { name: "獨立", pressed: true })).toBeTruthy(); // cjk-ok: Steam tag sample
    await waitFor(() =>
        expect(backend.actions()).toEqual([
            { type: "filter_item", item: { tag_ids: 492 }, on: true },
        ]),
    );
});

test("details panel: closes when the game is not in the list; with a menu open, Esc closes only the menu", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    await screen.findByRole("complementary");
    await user.click(screen.getByRole("button", { name: "更多篩選…" })); // cjk-ok: zh-TW wording
    await user.keyboard("{Escape}");
    expect(screen.getByRole("complementary")).toBeTruthy();
    backend.replies.get_details = () => null;
    await act(() => backend.changed(true));
    await waitFor(() => expect(screen.queryByRole("complementary")).toBeNull());
});

test("a click on the thumbnail only opens the game in the Steam library, not the details panel", async () => {
    const { backend, user } = await start();
    const thumb = screen.getByRole("button", { name: "在 Steam 收藏庫開啟Game 1" }); // cjk-ok: zh-TW wording
    expect(thumb.title).toBe("點擊在 Steam 收藏庫開啟這款遊戲"); // cjk-ok: zh-TW wording
    await user.click(thumb);
    expect(backend.actions()).toEqual([{ type: "open_thumb", id: 1 }]);
    expect(screen.queryByRole("complementary")).toBeNull();
});

test("the thumbnail of a game not owned says it opens the store page", async () => {
    const rows = sampleRows(2).map((r) => (r.id === 2 ? { ...r, w: true } : r));
    const { backend, user } = await start(sampleUi(), rows);
    expect(screen.getByRole("button", { name: "在 Steam 收藏庫開啟Game 1" })).toBeTruthy(); // cjk-ok: zh-TW wording
    const thumb = screen.getByRole("button", { name: "在 Steam 應用程式開啟Game 2" }); // cjk-ok: zh-TW wording
    expect(thumb.title).toBe("點擊在 Steam 應用程式開啟商店頁"); // cjk-ok: zh-TW wording
    await user.click(thumb);
    expect(backend.actions()).toEqual([{ type: "open_thumb", id: 2 }]);
});

test("details panel: a comment of only whitespace is saved as empty without touching the text being typed; changes made elsewhere update it", async () => {
    const { backend, user } = await start();
    const reply = (text: string) => {
        backend.replies.get_details = () => {
            const d = sampleDetails(1);
            if (d.note) d.note.note.text = text;
            return { ...d, version: backend.version() };
        };
        return act(() => backend.changed(true));
    };
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const input = (await screen.findByRole("textbox", { name: "備註" })) as HTMLTextAreaElement; // cjk-ok: zh-TW wording
    await user.type(input, "{Enter}");
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    const before = backend.count("get_details");
    await reply("");
    await waitFor(() => expect(backend.count("get_details")).toBe(before + 1));
    expect(input.value).toBe("\n");
    await reply("Imported comment");
    await waitFor(() => expect(input.value).toBe("Imported comment"));
});

test("details panel: old data from before sending, arriving while typing, drops no characters of the comment", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const input = (await screen.findByRole("textbox", { name: "備註" })) as HTMLTextAreaElement; // cjk-ok: zh-TW wording
    const before = backend.count("get_details");
    const release = backend.hold("get_details");
    await act(() => backend.changed(true));
    await waitFor(() => expect(backend.count("get_details")).toBe(before + 1));
    enter(input, "por");
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    await act(async () => release());
    enter(input, "tal");
    expect(input.value).toBe("portal");
    await waitFor(() => expect(backend.actions()).toHaveLength(2));
    expect(backend.actions()[1]).toMatchObject({ type: "save_note", change: { text: "portal" } });
});

test("two tags clicked in a row before the state updates are both added to the filter", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const panel = within(await screen.findByRole("complementary"));
    await user.click(panel.getByRole("button", { name: "動作" })); // cjk-ok: Steam tag sample
    await user.click(panel.getByRole("button", { name: "獨立" })); // cjk-ok: Steam tag sample
    expect(panel.getAllByRole("button", { pressed: true })).toHaveLength(2);
    await waitFor(() => expect(backend.state.ui.filter.tag_ids).toEqual([19, 492]));
});

test("clicking a tag before the search text is sent keeps both conditions", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const panel = within(await screen.findByRole("complementary"));
    await user.type(screen.getByRole("searchbox", { name: "搜尋名稱" }), "a"); // cjk-ok: zh-TW wording
    await user.click(panel.getByRole("button", { name: "動作" })); // cjk-ok: Steam tag sample
    await waitFor(() => expect(backend.state.ui.filter.name_query).toBe("a"));
    await waitFor(() => expect(backend.state.ui.filter.tag_ids).toEqual([19]));
    await new Promise((done) => setTimeout(done, 200));
    expect(backend.state.ui.filter).toMatchObject({ name_query: "a", tag_ids: [19] });
});

test("two sort levels removed in a row before the state updates are both removed", async () => {
    const ui = sampleUi();
    ui.sort.push({ field: "Score", label: "分數", descending: true, direction: "由高到低" }); // cjk-ok: zh-TW sample state
    const { backend, user } = await start(ui);
    for (const name of [
        "好評%", // cjk-ok: zh-TW wording
        "名稱", // cjk-ok: zh-TW wording
    ]) {
        const layer = within(screen.getByRole("group", { name }));
        await user.click(layer.getByTitle("移除這一層")); // cjk-ok: zh-TW wording
    }
    expect(backend.state.ui.sort.map((k) => k.field)).toEqual(["Score"]);
});

test("clearing conditions not sent yet: they do not come back after the clear", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("button", { name: "更多篩選…" })); // cjk-ok: zh-TW wording
    await user.click(screen.getByRole("checkbox", { name: "已安裝" })); // cjk-ok: zh-TW wording
    await user.click(screen.getByRole("button", { name: "清除這些篩選" })); // cjk-ok: zh-TW wording
    await user.click(screen.getByRole("checkbox", { name: "特價中" })); // cjk-ok: zh-TW wording
    await waitFor(() => expect(backend.state.ui.filter.on_sale_only).toBe(true));
    expect(backend.state.ui.filter.installed_only).toBe(false);
    await act(() => backend.changed(false));
    const installed = screen.getByRole("checkbox", { name: "已安裝" }) as HTMLInputElement; // cjk-ok: zh-TW wording
    await waitFor(() => expect(installed.checked).toBe(false));
});

test("actions are sent one by one in the order they were made", async () => {
    const { backend, user } = await start();
    const release = backend.hold("act");
    await user.click(screen.getByRole("button", { name: "卡片" })); // cjk-ok: zh-TW wording
    await user.click(screen.getByRole("button", { name: "表格" })); // cjk-ok: zh-TW wording
    expect(backend.actions()).toEqual([{ type: "layout", layout: "Cards" }]);
    await act(async () => release());
    expect(backend.actions()[1]).toEqual({ type: "layout", layout: "Table" });
});

test.each([
    ["好評率至少", "%", 80, "300", 80], // cjk-ok: zh-TW wording
    ["好評率至少", "%", 80, "45", 45], // cjk-ok: zh-TW wording
    ["遊玩時數至少", "小時", null, "999999", 1], // cjk-ok: zh-TW wording
    ["遊玩時數至少", "小時", null, "2.5", 1], // cjk-ok: zh-TW wording
])(
    "numeric condition typed one character at a time: %s (%s), old value %s, typed %s",
    async (label, unit, from, text, result) => {
        const key = label === "好評率至少" ? "min_rating" : "hours_min"; // cjk-ok: zh-TW wording
        const ui = sampleUi();
        const { backend } = await start({ ...ui, filter: { ...ui.filter, [key]: from } });
        // Each character waits until it is sent.
        const user = userEvent.setup({ delay: 200 });
        await user.click(screen.getByRole("button", { name: "更多篩選…" })); // cjk-ok: zh-TW wording
        if (from === null) await user.click(screen.getByRole("checkbox", { name: label }));
        const name = `${label}（${unit}）`; // cjk-ok: zh-TW wording
        const input = screen.getByRole("spinbutton", { name }) as HTMLInputElement;
        await user.clear(input);
        await user.type(input, text);
        expect(input.value).toBe(text);
        await waitFor(() => expect(backend.state.ui.filter[key]).toBe(result));
        await user.tab();
        await act(() => backend.changed(false));
        await waitFor(() => expect(input.value).toBe(String(result)));
        expect(backend.state.ui.filter[key]).toBe(result);
    },
    20_000,
);

test("nothing is sent during Zhuyin composition, only after it ends", async () => {
    const { backend } = await start();
    const input = screen.getByRole("searchbox", { name: "搜尋名稱" }) as HTMLInputElement; // cjk-ok: zh-TW wording
    fireEvent.compositionStart(input);
    fireEvent.change(input, { target: { value: "ㄇ" } }); // cjk-ok: Zhuyin input sample
    await new Promise((done) => setTimeout(done, 400));
    expect(backend.actions()).toEqual([]);
    expect(input.value).toBe("ㄇ"); // cjk-ok: Zhuyin input sample
    fireEvent.change(input, { target: { value: "馬" } }); // cjk-ok: Zhuyin input sample
    fireEvent.compositionEnd(input);
    await waitFor(
        () => expect(backend.actions()).toEqual([{ type: "filter", filter: { name_query: "馬" } }]), // cjk-ok: Zhuyin input sample
    );
});

test("when the window closes, input is sent first, then the backend is told to close", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const input = await screen.findByRole("textbox", { name: "備註" }); // cjk-ok: zh-TW wording
    const release = backend.hold("act");
    fireEvent.compositionStart(input);
    fireEvent.change(input, { target: { value: "Last line" } });
    await act(() => backend.closing());
    expect(backend.actions()).toMatchObject([{ type: "save_note", change: { text: "Last line" } }]);
    expect(backend.count("finish_close")).toBe(0);
    await act(async () => release());
    await waitFor(() => expect(backend.count("finish_close")).toBe(1));
});

test("before an update, input still being composed is sent, and the result is reported once it is saved", async () => {
    const { backend } = await start();
    const search = screen.getByRole("searchbox", { name: "搜尋名稱" }); // cjk-ok: zh-TW wording
    const release = backend.hold("act");
    fireEvent.compositionStart(search);
    fireEvent.change(search, { target: { value: "half" } });
    await act(() => backend.flush());
    expect(backend.actions()).toEqual([{ type: "filter", filter: { name_query: "half" } }]);
    expect(backend.count("flushed")).toBe(0);
    await act(async () => release());
    await waitFor(() => expect(backend.args("flushed")).toEqual([{ ok: true }]));
    expect(backend.count("finish_close")).toBe(0);
});

test("before an update, input the backend did not take is reported and stays", async () => {
    const { backend } = await start();
    backend.replies.act = () => ({ version: backend.version(), ok: false });
    const search = screen.getByRole("searchbox", { name: "搜尋名稱" }) as HTMLInputElement; // cjk-ok: zh-TW wording
    enter(search, "half");
    await act(() => backend.flush());
    await waitFor(() => expect(backend.args("flushed")).toEqual([{ ok: false }]));
    expect(search.value).toBe("half");
});

test("before an update, input whose send failed is sent again", async () => {
    const { backend } = await start();
    const saved = backend.replies.act;
    backend.replies.act = () => ({ version: backend.version(), ok: false });
    const search = screen.getByRole("searchbox", { name: "搜尋名稱" }) as HTMLInputElement; // cjk-ok: zh-TW wording
    fireEvent.change(search, { target: { value: "half" } });
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    await act(async () => {});
    backend.replies.act = saved;
    await act(() => backend.flush());
    await waitFor(() => expect(backend.args("flushed")).toEqual([{ ok: true }]));
    const filter = { type: "filter", filter: { name_query: "half" } };
    expect(backend.actions()).toEqual([filter, filter]);
});

test("before an update, input whose send failed does not replace what was typed after it", async () => {
    const { backend } = await start();
    const saved = backend.replies.act;
    backend.replies.act = () => ({ version: backend.version(), ok: false });
    const search = screen.getByRole("searchbox", { name: "搜尋名稱" }) as HTMLInputElement; // cjk-ok: zh-TW wording
    fireEvent.change(search, { target: { value: "old" } });
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    await act(async () => {});
    backend.replies.act = saved;
    fireEvent.change(search, { target: { value: "new" } });
    await act(() => backend.flush());
    await waitFor(() => expect(backend.args("flushed")).toEqual([{ ok: true }]));
    expect(backend.actions().slice(1)).toEqual([{ type: "filter", filter: { name_query: "new" } }]);
    expect(search.value).toBe("new");
});

test("when the window closes, input whose send failed is not sent again once newer input was saved", async () => {
    const { backend } = await start();
    const saved = backend.replies.act;
    backend.replies.act = () => ({ version: backend.version(), ok: false });
    const search = screen.getByRole("searchbox");
    fireEvent.change(search, { target: { value: "old" } });
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    await act(async () => {});
    backend.replies.act = saved;
    fireEvent.change(search, { target: { value: "new" } });
    // Saved before the window closes: while it still waited, it alone would hold back the old text.
    await waitFor(() => expect(backend.actions()).toHaveLength(2));
    await act(async () => {});
    await act(() => backend.closing());
    await waitFor(() => expect(backend.count("finish_close")).toBe(1));
    expect(backend.actions()).toEqual([
        { type: "filter", filter: { name_query: "old" } },
        { type: "filter", filter: { name_query: "new" } },
    ]);
});

test("before an update, input whose send failed and is refused again is reported and stays", async () => {
    const { backend } = await start();
    backend.replies.act = () => ({ version: backend.version(), ok: false });
    const search = screen.getByRole("searchbox", { name: "搜尋名稱" }) as HTMLInputElement; // cjk-ok: zh-TW wording
    fireEvent.change(search, { target: { value: "half" } });
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    await act(async () => {});
    await act(() => backend.flush());
    await waitFor(() => expect(backend.args("flushed")).toEqual([{ ok: false }]));
    expect(backend.actions()).toHaveLength(2);
    expect(search.value).toBe("half");
});

test("before an update, input typed while the sends are waited for is reported unsaved", async () => {
    const { backend } = await start();
    const search = screen.getByRole("searchbox", { name: "搜尋名稱" }) as HTMLInputElement; // cjk-ok: zh-TW wording
    const release = backend.hold("act");
    fireEvent.change(search, { target: { value: "half" } });
    await act(() => backend.flush());
    expect(backend.actions()).toHaveLength(1);
    fireEvent.change(search, { target: { value: "halfway" } });
    await act(async () => release());
    // Every send that was waited for was saved; only the check of the field knows of the new input.
    await waitFor(() => expect(backend.args("flushed")).toEqual([{ ok: false }]));
    expect(search.value).toBe("halfway");
});

test("before an update, an action still under way is waited for and its failure reported", async () => {
    const { backend, user } = await start();
    backend.replies.act = () => ({ version: backend.version(), ok: false });
    const release = backend.hold("act");
    await user.click(screen.getByRole("button", { name: "卡片" })); // cjk-ok: zh-TW wording
    expect(backend.actions()).toHaveLength(1);
    await act(() => backend.flush());
    expect(backend.count("flushed")).toBe(0);
    await act(async () => release());
    await waitFor(() => expect(backend.args("flushed")).toEqual([{ ok: false }]));
});

test("before an update, a failure is reported also when an action made after it is saved", async () => {
    const { backend, user } = await start(sampleUi({ lang: "en" }));
    const saved = backend.replies.act;
    backend.replies.act = () => ({ version: backend.version(), ok: false });
    const release = backend.hold("act");
    await user.click(screen.getByRole("button", { name: "Cards" }));
    await act(() => backend.flush());
    // Made while the first is waited for, so it is waited for in a round of its own.
    await user.click(screen.getByRole("button", { name: "Table" }));
    backend.replies.act = saved;
    await act(async () => release());
    await waitFor(() => expect(backend.args("flushed")).toEqual([{ ok: false }]));
    expect(backend.actions()).toHaveLength(2);
});

test("before an update with nothing to send, all is reported saved at once", async () => {
    const { backend } = await start();
    await act(() => backend.flush());
    await waitFor(() => expect(backend.args("flushed")).toEqual([{ ok: true }]));
    expect(backend.actions()).toEqual([]);
});

test("an action that cannot reach the backend shows the reason, which goes after the next success", async () => {
    const { backend, user } = await start();
    const saved = backend.replies.act;
    backend.replies.act = () => {
        throw "connection lost";
    };
    await user.click(screen.getByRole("button", { name: "重新抓取" })); // cjk-ok: zh-TW wording
    expect((await screen.findByRole("alert")).textContent).toContain("connection lost");
    backend.replies.act = saved;
    await user.click(screen.getByRole("button", { name: "重新抓取" })); // cjk-ok: zh-TW wording
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
});

test("conditions not applied for now show an explanation", async () => {
    await start(sampleUi({ note: "已安裝：還沒讀到，暫不套用" })); // cjk-ok: zh-TW sample state
    expect(screen.getByText("已安裝：還沒讀到，暫不套用")).toBeTruthy(); // cjk-ok: zh-TW wording
});

test("switching accounts with the statistics dialog open fetches the statistics again", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("button", { name: "統計…" })); // cjk-ok: zh-TW wording
    await screen.findByText("Game 1", { selector: "dialog *" });
    backend.replies.get_stats = () => ({
        ...sampleStats(),
        games: [{ id: 9, name: "A game of another account", value: 5, text: "0.1 小時" }], // cjk-ok: zh-TW sample state
    });
    backend.state.ui.account = 2;
    await act(() => backend.changed(true));
    expect(await screen.findByText("A game of another account")).toBeTruthy();
});

test("a column is wider when its title needs it; the Chinese titles fit", async () => {
    await start();
    const columns = screen.getByRole("grid").style.getPropertyValue("--columns");
    expect(columns).toBe(
        "96px 260px 72px 240px 220px 100px 100px 120px 90px 150px 95px 120px 90px 90px 140px 190px 72px",
    );
    expect(defaultWidth("achievements", "Errungenschaften")).toBe(172);
    expect(defaultWidth("score", "점수")).toBe(72); // cjk-ok: ko wording
});

test("a column without a saved width makes room for a longer title; a chosen width stays", async () => {
    const chosen: Record<string, number> = { last_played: 95, achievements: 70 };
    const german = new Map([
        ["score", "Punkte"],
        ["last_played", "Zuletzt gespielt"],
        ["achievements", "Errungenschaften"],
    ]);
    const ui = sampleUi({ lang: "de" });
    ui.columns = ui.columns.map((c) => ({
        ...c,
        title: german.get(c.id) ?? c.title,
        width: chosen[c.id] ?? null,
    }));
    const { backend } = await start(ui);
    const columns = () => screen.getByRole("grid").style.getPropertyValue("--columns");
    expect(columns()).toBe(
        "96px 260px 92px 240px 220px 100px 100px 120px 90px 150px 95px 70px 90px 90px 140px 190px 72px",
    );

    const name = screen.getByRole("columnheader", { name: /^名稱/ }); // cjk-ok: zh-TW wording
    const grip = name.querySelector(".grip") as Element;
    fireEvent.pointerDown(grip, { clientX: 100 });
    fireEvent.pointerMove(grip, { clientX: 140 });
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    const widths = { name: 300, last_played: 95, achievements: 70 };
    expect(backend.actions()).toEqual([{ type: "column_widths", widths }]);
    expect(columns()).toBe(
        "96px 300px 92px 240px 220px 100px 100px 120px 90px 150px 95px 70px 90px 90px 140px 190px 72px",
    );
});
