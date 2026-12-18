import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { expect, test } from "vitest";
import { sampleDetails } from "./test/backend";
import { start } from "./test/start";
import type { Note } from "./types";

test("註記的全部清除", async () => {
    const { backend, user } = await start();
    backend.replies.get_details = () => {
        const d = sampleDetails(1);
        if (d.note) d.note.note = { status: "want", rating: 3, text: "好玩" };
        return d;
    };
    await user.click(screen.getByRole("gridcell", { name: "遊戲 1" }));
    const panel = within(await screen.findByRole("complementary"));
    await user.click(panel.getByRole("button", { name: "全部清除" }));
    await waitFor(() =>
        expect(backend.actions()).toEqual([
            {
                type: "save_note",
                account: 1,
                id: 1,
                change: { status: null, rating: null, text: "" },
            },
        ]),
    );
});

test("the completion is found by field id, whatever the labels say", async () => {
    const { backend, user } = await start();
    const show = (value: string) => {
        backend.replies.get_details = () => ({
            ...sampleDetails(1),
            fields: [
                { id: "playtime", label: "成就", value: "1.0 小時" },
                { id: "achievements", label: "Any text", value },
            ],
        });
    };
    show("1/3（33%）");
    await user.click(screen.getByRole("gridcell", { name: "遊戲 1" }));
    const panel = within(await screen.findByRole("complementary"));
    await panel.findAllByRole("listitem");
    const before = backend.count("get_achievements");
    show("2/3（66%）");
    await act(() => backend.changed(true));
    await waitFor(() => expect(backend.count("get_achievements")).toBe(before + 1));
});

test("the achievements are read again when their names arrive in the new language", async () => {
    const { backend, user } = await start();
    const show = (achievement_lang: string) => {
        backend.replies.get_details = () => ({ ...sampleDetails(1), achievement_lang });
    };
    show("zh-TW");
    await user.click(screen.getByRole("gridcell", { name: "遊戲 1" }));
    const panel = within(await screen.findByRole("complementary"));
    await panel.findAllByRole("listitem");
    const before = backend.count("get_achievements");
    await act(() => backend.changed(true));
    show("ja");
    await act(() => backend.changed(true));
    await waitFor(() => expect(backend.count("get_achievements")).toBe(before + 1));
});

test("上一款的資料比較晚到時不會蓋掉目前這一款", async () => {
    const { backend, user } = await start();
    const release = backend.hold("get_details");
    await user.click(screen.getByRole("gridcell", { name: "遊戲 1" }));
    await user.click(screen.getByRole("gridcell", { name: "遊戲 2" }));
    await screen.findByRole("complementary", { name: "詳細資料：遊戲 2" });
    await act(async () => release());
    expect(screen.getByRole("complementary", { name: "詳細資料：遊戲 2" })).toBeTruthy();
});

test.each([
    ["後端沒存成", (version: number) => ({ version, ok: false })],
    [
        "沒有送到後端",
        () => {
            throw "連線中斷";
        },
    ],
])("%s時留著輸入的備註，直到之後存成功", async (_, fail) => {
    const { backend, user } = await start();
    const saved = backend.replies.act as (args: Record<string, unknown>) => unknown;
    await user.click(screen.getByRole("gridcell", { name: "遊戲 1" }));
    const input = (await screen.findByRole("textbox", { name: "備註" })) as HTMLTextAreaElement;
    backend.replies.act = () => fail(backend.version());
    await user.type(input, "很長的心得");
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    /** 列更新後，面板重新取得的是後端的舊內容。 */
    const refresh = async () => {
        const before = backend.count("get_details");
        await act(() => backend.changed(true));
        await waitFor(() => expect(backend.count("get_details")).toBe(before + 1));
    };
    await refresh();
    expect(input.value).toBe("很長的心得");
    // 別的動作成功也不能放開。
    backend.replies.act = saved;
    await user.click(screen.getByRole("button", { name: "重新抓取" }));
    await refresh();
    expect(input.value).toBe("很長的心得");
    await user.type(input, "！");
    await waitFor(() => expect(backend.actions()).toHaveLength(3));
    expect(backend.actions()[2]).toMatchObject({ change: { text: "很長的心得！" } });
    await refresh();
    await waitFor(() => expect(input.value).toBe(""));
});

test("註記視窗：沒存成時留著輸入，原因只在錯誤列", async () => {
    const { backend, user } = await start();
    backend.replies.act = () => {
        backend.state.ui.errors = ["註記存檔失敗：database is locked"];
        return { version: backend.version(), ok: false };
    };
    await user.dblClick(screen.getByRole("gridcell", { name: "遊戲 1" }));
    const dialog = within(await screen.findByRole("dialog"));
    const input = dialog.getByRole("textbox", { name: "備註" }) as HTMLTextAreaElement;
    await user.type(input, "心得");
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    await act(() => backend.changed(true));
    expect(await screen.findAllByRole("alert", { hidden: true })).toHaveLength(1);
    expect(screen.getByText(/database is locked/)).toBeTruthy();
    expect(input.value).toBe("心得");
});

test("備註還沒送出就換一款，存到原本那一款", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("gridcell", { name: "遊戲 1" }));
    const input = await screen.findByRole("textbox", { name: "備註" });
    const release = backend.hold("get_details");
    await user.click(screen.getByRole("gridcell", { name: "遊戲 2" }));
    fireEvent.change(input, { target: { value: "給遊戲 1" } });
    // 在自動送出之前換成遊戲 2。
    await act(async () => release());
    await screen.findByRole("complementary", { name: "詳細資料：遊戲 2" });
    expect((screen.getByRole("textbox", { name: "備註" }) as HTMLTextAreaElement).value).toBe("");
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    expect(backend.actions()).toMatchObject([
        { type: "save_note", id: 1, change: { text: "給遊戲 1" } },
    ]);
});

test("組字中的欄位被移除後，其他輸入照常送出", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("gridcell", { name: "遊戲 1" }));
    fireEvent.compositionStart(await screen.findByRole("textbox", { name: "備註" }));
    backend.replies.get_details = () => null;
    await act(() => backend.changed(true));
    await waitFor(() => expect(screen.queryByRole("complementary")).toBeNull());
    await user.type(screen.getByRole("searchbox", { name: "搜尋名稱" }), "a");
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
});

test.each([
    ["狀態", { status: "want", rating: null }, "想玩"],
    ["自評", { status: null, rating: 4 }, "★★★★"],
] as const)("別處改了%s，存過備註的面板跟著更新", async (_, patch, name) => {
    const { backend, user } = await start();
    const reply = (note: Partial<Note>) => {
        backend.replies.get_details = () => {
            const d = sampleDetails(1);
            if (d.note) Object.assign(d.note.note, { text: "好玩" }, note);
            return { ...d, version: backend.version() };
        };
        return act(() => backend.changed(true));
    };
    await user.click(screen.getByRole("gridcell", { name: "遊戲 1" }));
    const panel = within(await screen.findByRole("complementary"));
    await user.type(panel.getByRole("textbox", { name: "備註" }), "好玩");
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    await reply(patch);
    const radio = panel.getByRole("radio", { name }) as HTMLInputElement;
    await waitFor(() => expect(radio.checked).toBe(true));
});

test("組字中或焦點在工具列時，Esc 不關面板", async () => {
    const { user } = await start();
    await user.click(screen.getByRole("gridcell", { name: "遊戲 1" }));
    const input = await screen.findByRole("textbox", { name: "備註" });
    fireEvent.keyDown(input, { key: "Escape", isComposing: true });
    fireEvent.keyDown(screen.getByRole("searchbox", { name: "搜尋名稱" }), { key: "Escape" });
    expect(screen.getByRole("complementary")).toBeTruthy();
    fireEvent.keyDown(input, { key: "Escape" });
    expect(screen.queryByRole("complementary")).toBeNull();
});

test("關閉面板後焦點回到清單", async () => {
    const { user } = await start();
    await user.click(screen.getByRole("gridcell", { name: "遊戲 1" }));
    const panel = within(await screen.findByRole("complementary"));
    await user.click(panel.getByRole("button", { name: "關閉" }));
    expect(document.activeElement).toBe(screen.getByRole("grid"));
});

test("備註沒存成之後，別處改好的狀態照樣顯示，也不會被蓋回去", async () => {
    const { backend, user } = await start();
    const saved = backend.replies.act as (args: Record<string, unknown>) => unknown;
    await user.click(screen.getByRole("gridcell", { name: "遊戲 1" }));
    const input = (await screen.findByRole("textbox", { name: "備註" })) as HTMLTextAreaElement;
    backend.replies.act = () => ({ version: backend.version(), ok: false });
    await user.type(input, "心得");
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    backend.replies.act = saved;

    // 用多選改好狀態。
    act(() => screen.getByRole("grid").focus());
    await user.keyboard("{Control>}a{/Control}");
    await user.click(screen.getByRole("button", { name: "設定狀態與自評…" }));
    const dialog = within(screen.getByRole("dialog"));
    await user.click(dialog.getByRole("radio", { name: "玩到一半" }));
    await user.click(dialog.getByRole("button", { name: "套用到 2 款" }));
    backend.replies.get_details = () => {
        const d = sampleDetails(1);
        if (d.note) d.note.note.status = "playing";
        return { ...d, version: backend.version() };
    };
    await act(() => backend.changed(true));
    const panel = within(screen.getByRole("complementary"));
    const playing = panel.getByRole("radio", { name: "玩到一半" }) as HTMLInputElement;
    await waitFor(() => expect(playing.checked).toBe(true));
    expect(input.value).toBe("心得");

    await user.type(input, "二");
    await waitFor(() => expect(backend.actions()).toHaveLength(3));
    expect(backend.actions()[2]).toEqual({
        type: "save_note",
        account: 1,
        id: 1,
        change: { text: "心得二" },
    });
});

test("沒存成的欄位和之後改的欄位一起送出", async () => {
    const { backend, user } = await start();
    const saved = backend.replies.act as (args: Record<string, unknown>) => unknown;
    await user.click(screen.getByRole("gridcell", { name: "遊戲 1" }));
    const input = await screen.findByRole("textbox", { name: "備註" });
    backend.replies.act = () => ({ version: backend.version(), ok: false });
    await user.type(input, "心得");
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    backend.replies.act = saved;
    await user.click(screen.getByRole("radio", { name: "★★" }));
    await waitFor(() => expect(backend.actions()).toHaveLength(2));
    expect(backend.actions()[1]).toMatchObject({ change: { text: "心得", rating: 2 } });
});

test("面板與註記視窗同時開著時，單選鈕各用各的群組", async () => {
    const { user } = await start();
    await user.click(screen.getByRole("gridcell", { name: "遊戲 1" }));
    const panel = await screen.findByRole("complementary");
    await user.dblClick(screen.getByRole("gridcell", { name: "遊戲 1" }));
    const dialog = await screen.findByRole("dialog");
    const groups = (box: HTMLElement) =>
        new Set([...box.querySelectorAll<HTMLInputElement>("[type=radio]")].map((r) => r.name));
    expect(groups(panel).size).toBe(2);
    expect(groups(dialog).size).toBe(2);
    expect(new Set([...groups(panel), ...groups(dialog)]).size).toBe(4);
});
