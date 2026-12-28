import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { expect, test } from "vitest";
import { menuGroups, sampleDetails, sampleGameActions, sampleUi } from "./test/backend";
import { enter, start } from "./test/start";
import type { Note } from "./types";

test("clearing all of the notes", async () => {
    const { backend, user } = await start();
    backend.replies.get_details = () => {
        const d = sampleDetails(1);
        if (d.note) d.note.note = { status: "want", rating: 3, text: "Fun", finished_on: null };
        return d;
    };
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const panel = within(await screen.findByRole("complementary"));
    await user.click(panel.getByRole("button", { name: "全部清除" })); // cjk-ok: zh-TW wording
    await waitFor(() =>
        expect(backend.actions()).toEqual([
            {
                type: "save_note",
                account: 1,
                id: 1,
                change: { status: null, rating: null, text: "", finished_on: null },
                editor: expect.any(Number),
            },
        ]),
    );
});

test("fetching the data again and Steam's other actions are icons named by their labels", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const panel = within(await screen.findByRole("complementary"));
    const force = panel.getByRole("button", { name: "強制更新" }); // cjk-ok: zh-TW wording
    expect(force.title).toBe("強制更新"); // cjk-ok: zh-TW wording
    expect(force.textContent).toBe("↻");
    const row = force.parentElement as HTMLElement;
    expect(
        within(row)
            .getAllByRole("button")
            .map((b) => b.getAttribute("aria-label") ?? b.textContent),
    ).toEqual([
        "在 Steam 開啟", // cjk-ok: zh-TW wording
        "在瀏覽器開啟", // cjk-ok: zh-TW wording
        "強制更新", // cjk-ok: zh-TW wording
        "更多 Steam 動作", // cjk-ok: zh-TW wording
    ]);
    await user.click(force);
    await waitFor(() => expect(backend.actions()).toEqual([{ type: "force", id: 1 }]));
});

test("the menu of Steam's other actions offers exactly the details' actions", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const panel = within(await screen.findByRole("complementary"));
    const more = panel.getByRole("button", { name: "更多 Steam 動作" }); // cjk-ok: zh-TW wording
    expect(more.getAttribute("aria-expanded")).toBe("false");
    await user.click(more);
    expect(more.getAttribute("aria-expanded")).toBe("true");
    const menu = screen.getByRole("menu", { name: "更多 Steam 動作" }); // cjk-ok: zh-TW wording
    // A line only between groups, none above the first.
    expect(menuGroups(menu)).toEqual(sampleGameActions().map((g) => g.map((i) => i.label)));
    expect(document.activeElement?.textContent).toBe("開始遊戲"); // cjk-ok: zh-TW wording
    // The button closes it again; Esc closes only the menu, and focus goes back to the button.
    await user.click(more);
    expect(screen.queryByRole("menu")).toBeNull();
    await user.click(more);
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("menu")).toBeNull();
    expect(screen.getByRole("complementary")).toBeTruthy();
    expect(document.activeElement).toBe(more);
    await user.click(more);
    await user.click(screen.getByRole("menuitem", { name: "開啟安裝資料夾" })); // cjk-ok: zh-TW wording
    expect(screen.queryByRole("menu")).toBeNull();
    expect(backend.actions()).toEqual([{ type: "game", id: 1, action: "open_folder" }]);
});

test("without any Steam action, there is no menu button", async () => {
    const { backend, user } = await start();
    backend.replies.get_details = () => ({ ...sampleDetails(1), actions: [] });
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const panel = within(await screen.findByRole("complementary"));
    expect(panel.getByRole("button", { name: "強制更新" })).toBeTruthy(); // cjk-ok: zh-TW wording
    expect(panel.queryByRole("button", { name: "更多 Steam 動作" })).toBeNull(); // cjk-ok: zh-TW wording
});

test("the completion is found by field id, whatever the labels say", async () => {
    const { backend, user } = await start();
    const show = (value: string) => {
        backend.replies.get_details = () => ({
            ...sampleDetails(1),
            fields: [
                { id: "playtime", label: "成就", value: "1.0 小時" }, // cjk-ok: zh-TW wording
                { id: "achievements", label: "Any text", value },
            ],
        });
    };
    show("1/3（33%）"); // cjk-ok: zh-TW wording
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const panel = within(await screen.findByRole("complementary"));
    await panel.findAllByRole("listitem");
    const before = backend.count("get_achievements");
    show("2/3（66%）"); // cjk-ok: zh-TW wording
    await act(() => backend.changed(true));
    await waitFor(() => expect(backend.count("get_achievements")).toBe(before + 1));
});

test("the achievements are read again when their names arrive in the new language", async () => {
    const { backend, user } = await start();
    const show = (achievement_lang: string) => {
        backend.replies.get_details = () => ({ ...sampleDetails(1), achievement_lang });
    };
    show("zh-TW");
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const panel = within(await screen.findByRole("complementary"));
    await panel.findAllByRole("listitem");
    const before = backend.count("get_achievements");
    await act(() => backend.changed(true));
    show("ja");
    await act(() => backend.changed(true));
    await waitFor(() => expect(backend.count("get_achievements")).toBe(before + 1));
});

test("data of the previous game arriving late does not overwrite the current one", async () => {
    const { backend, user } = await start();
    const release = backend.hold("get_details");
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    await user.click(screen.getByRole("gridcell", { name: "Game 2" }));
    await screen.findByRole("complementary", { name: "詳細資料：Game 2" }); // cjk-ok: zh-TW wording
    await act(async () => release());
    expect(screen.getByRole("complementary", { name: "詳細資料：Game 2" })).toBeTruthy(); // cjk-ok: zh-TW wording
});

test.each([
    ["the backend did not save it", (version: number) => ({ version, ok: false })],
    [
        "it never reached the backend",
        () => {
            throw "connection lost";
        },
    ],
])("when %s, the typed comment stays until a later save succeeds", async (_, fail) => {
    const { backend, user } = await start();
    const saved = backend.replies.act;
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const input = (await screen.findByRole("textbox", { name: "備註" })) as HTMLTextAreaElement; // cjk-ok: zh-TW wording
    backend.replies.act = () => fail(backend.version());
    // Pasted at once: typed key by key, a slow machine could send it in parts.
    await user.click(input);
    await user.paste("A long review");
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    /** After the row updates, the panel fetches the old contents of the backend. */
    const refresh = async () => {
        const before = backend.count("get_details");
        await act(() => backend.changed(true));
        await waitFor(() => expect(backend.count("get_details")).toBe(before + 1));
    };
    await refresh();
    expect(input.value).toBe("A long review");
    // Another action succeeding must not drop it either.
    backend.replies.act = saved;
    await user.click(screen.getByRole("button", { name: "重新抓取" })); // cjk-ok: zh-TW wording
    await refresh();
    expect(input.value).toBe("A long review");
    await user.type(input, "!");
    await waitFor(() => expect(backend.actions()).toHaveLength(3));
    expect(backend.actions()[2]).toMatchObject({ change: { text: "A long review!" } });
    await refresh();
    await waitFor(() => expect(input.value).toBe(""));
});

test("notes dialog: when not saved, the input stays and the reason is only in the error bar", async () => {
    const { backend, user } = await start();
    backend.replies.act = () => {
        backend.state.ui.errors = ["Saving notes failed: database is locked"];
        return { version: backend.version(), ok: false };
    };
    await user.dblClick(screen.getByRole("gridcell", { name: "Game 1" }));
    const dialog = within(await screen.findByRole("dialog"));
    const input = dialog.getByRole("textbox", { name: "備註" }) as HTMLTextAreaElement; // cjk-ok: zh-TW wording
    enter(input, "Review");
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    await act(() => backend.changed(true));
    expect(await screen.findAllByRole("alert", { hidden: true })).toHaveLength(1);
    expect(screen.getByText(/database is locked/)).toBeTruthy();
    expect(input.value).toBe("Review");
});

test("a comment not sent yet when switching games is saved to the first game", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const input = await screen.findByRole("textbox", { name: "備註" }); // cjk-ok: zh-TW wording
    const release = backend.hold("get_details");
    await user.click(screen.getByRole("gridcell", { name: "Game 2" }));
    fireEvent.change(input, { target: { value: "For Game 1" } });
    // Switch to Game 2 before it is sent automatically.
    await act(async () => release());
    await screen.findByRole("complementary", { name: "詳細資料：Game 2" }); // cjk-ok: zh-TW wording
    expect((screen.getByRole("textbox", { name: "備註" }) as HTMLTextAreaElement).value).toBe(""); // cjk-ok: zh-TW wording
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    expect(backend.actions()).toMatchObject([
        { type: "save_note", id: 1, change: { text: "For Game 1" } },
    ]);
});

test("after a composing field is removed, other input is sent as usual", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    fireEvent.compositionStart(await screen.findByRole("textbox", { name: "備註" })); // cjk-ok: zh-TW wording
    backend.replies.get_details = () => null;
    await act(() => backend.changed(true));
    await waitFor(() => expect(screen.queryByRole("complementary")).toBeNull());
    await user.type(screen.getByRole("searchbox", { name: "搜尋名稱" }), "a"); // cjk-ok: zh-TW wording
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
});

test.each([
    ["狀態", { status: "want", rating: null }, "想玩"], // cjk-ok: zh-TW wording
    ["自評", { status: null, rating: 4 }, "★★★★"], // cjk-ok: zh-TW wording
] as const)("%s changed elsewhere updates a panel that saved a comment", async (_, patch, name) => {
    const { backend, user } = await start();
    const reply = (note: Partial<Note>) => {
        backend.replies.get_details = () => {
            const d = sampleDetails(1);
            if (d.note) Object.assign(d.note.note, { text: "Fun" }, note);
            return { ...d, version: backend.version() };
        };
        return act(() => backend.changed(true));
    };
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const panel = within(await screen.findByRole("complementary"));
    enter(panel.getByRole("textbox", { name: "備註" }), "Fun"); // cjk-ok: zh-TW wording
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    await reply(patch);
    const radio = panel.getByRole("radio", { name }) as HTMLInputElement;
    await waitFor(() => expect(radio.checked).toBe(true));
});

test("Esc during composition or with focus in the toolbar does not close the panel", async () => {
    const { user } = await start();
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const input = await screen.findByRole("textbox", { name: "備註" }); // cjk-ok: zh-TW wording
    fireEvent.keyDown(input, { key: "Escape", isComposing: true });
    fireEvent.keyDown(screen.getByRole("searchbox", { name: "搜尋名稱" }), { key: "Escape" }); // cjk-ok: zh-TW wording
    expect(screen.getByRole("complementary")).toBeTruthy();
    fireEvent.keyDown(input, { key: "Escape" });
    expect(screen.queryByRole("complementary")).toBeNull();
});

test("after the panel closes, focus goes back to the list", async () => {
    const { user } = await start();
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const panel = within(await screen.findByRole("complementary"));
    await user.click(panel.getByRole("button", { name: "關閉" })); // cjk-ok: zh-TW wording
    expect(document.activeElement).toBe(screen.getByRole("grid"));
});

test("after a comment fails to save, a status changed elsewhere still shows and is not overwritten", async () => {
    const { backend, user } = await start();
    const saved = backend.replies.act;
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const input = (await screen.findByRole("textbox", { name: "備註" })) as HTMLTextAreaElement; // cjk-ok: zh-TW wording
    backend.replies.act = () => ({ version: backend.version(), ok: false });
    enter(input, "Review");
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    backend.replies.act = saved;

    // Change the status through the multi-selection.
    act(() => screen.getByRole("grid").focus());
    await user.keyboard("{Control>}a{/Control}");
    await user.click(screen.getByRole("button", { name: "設定狀態、自評與標籤…" })); // cjk-ok: zh-TW wording
    const dialog = within(screen.getByRole("dialog"));
    await user.click(dialog.getByRole("radio", { name: "玩到一半" })); // cjk-ok: zh-TW wording
    await user.click(dialog.getByRole("button", { name: "套用到 2 款" })); // cjk-ok: zh-TW wording
    backend.replies.get_details = () => {
        const d = sampleDetails(1);
        if (d.note) d.note.note.status = "playing";
        return { ...d, version: backend.version() };
    };
    await act(() => backend.changed(true));
    const panel = within(screen.getByRole("complementary"));
    const playing = panel.getByRole("radio", { name: "玩到一半" }) as HTMLInputElement; // cjk-ok: zh-TW wording
    await waitFor(() => expect(playing.checked).toBe(true));
    expect(input.value).toBe("Review");

    enter(input, " 2");
    await waitFor(() => expect(backend.actions()).toHaveLength(3));
    expect(backend.actions()[2]).toEqual({
        type: "save_note",
        account: 1,
        id: 1,
        change: { text: "Review 2" },
        editor: expect.any(Number),
    });
});

test("an unsaved field is sent together with a field changed later", async () => {
    const { backend, user } = await start();
    const saved = backend.replies.act;
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const input = await screen.findByRole("textbox", { name: "備註" }); // cjk-ok: zh-TW wording
    backend.replies.act = () => ({ version: backend.version(), ok: false });
    enter(input, "Review");
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    backend.replies.act = saved;
    await user.click(screen.getByRole("radio", { name: "★★" }));
    await waitFor(() => expect(backend.actions()).toHaveLength(2));
    expect(backend.actions()[1]).toMatchObject({ change: { text: "Review", rating: 2 } });
});

test("with the panel and the notes dialog open at once, each has its own radio group", async () => {
    const { user } = await start();
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const panel = await screen.findByRole("complementary");
    await user.dblClick(screen.getByRole("gridcell", { name: "Game 1" }));
    const dialog = await screen.findByRole("dialog");
    const groups = (box: HTMLElement) =>
        new Set([...box.querySelectorAll<HTMLInputElement>("[type=radio]")].map((r) => r.name));
    expect(groups(panel).size).toBe(2);
    expect(groups(dialog).size).toBe(2);
    expect(new Set([...groups(panel), ...groups(dialog)]).size).toBe(4);
});

test.each([
    ["the search box", false],
    ["the panel", true],
])("a game that leaves the list closes its panel; focus was in %s", async (_, inside) => {
    const { backend, user } = await start(sampleUi({ lang: "en" }));
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const panel = within(await screen.findByRole("complementary"));
    const search = screen.getByRole<HTMLInputElement>("searchbox", { name: "Search by name" });
    if (inside) act(() => panel.getByRole("button", { name: "Close" }).focus());
    else await user.type(search, "por");
    backend.replies.get_details = () => null;
    await act(() => backend.changed(true));
    await waitFor(() => expect(screen.queryByRole("complementary")).toBeNull());
    expect(document.activeElement).toBe(inside ? screen.getByRole("grid") : search);
    if (inside) return;
    await user.keyboard("tal");
    expect(search.value).toBe("portal");
});
