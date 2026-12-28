import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { expect, test } from "vitest";
import { sampleDetails, sampleUi } from "./test/backend";
import { enter, start } from "./test/start";
import type { Action, FilterItem } from "./types";

const FILTER = "自訂標籤：全部"; // cjk-ok: zh-TW wording
const ADD = "加上自訂標籤"; // cjk-ok: zh-TW wording
const ADD_BUTTON = "加上"; // cjk-ok: zh-TW wording
const MANAGE = "自訂標籤改名或刪除…"; // cjk-ok: zh-TW wording
const removing = (tag: string) => `移除自訂標籤${tag}`; // cjk-ok: zh-TW wording

/** The back end keeps the tags of game 1, and refuses while fail is set. */
async function tagged(first: string[]) {
    const { backend, user } = await start();
    const state = { tags: first, fail: false };
    const edit = (id: number) => ({
        account: 1,
        id,
        name: `Game ${id}`,
        note: { status: null, rating: null, text: "", finished_on: null },
        tags: state.tags,
    });
    const { act: filters } = backend.replies;
    backend.replies.act = (args) => {
        if (state.fail) return { version: backend.version(), ok: false };
        const { action } = args;
        if (action.type === "save_note") {
            const { add_tags = [], remove_tags = [] } = action.change;
            state.tags = [...state.tags.filter((n) => !remove_tags.includes(n)), ...add_tags];
        }
        return filters(args);
    };
    backend.replies.get_note = ({ id }) => edit(id);
    backend.replies.get_details = ({ id }) => ({
        ...sampleDetails(id),
        note: edit(id),
        version: backend.version(),
    });
    return { backend, user, state };
}

const save = (change: object) => ({ type: "save_note", account: 1, id: 1, change }) as Action;

test("the filter by own tags includes, excludes, matches all and clears", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("button", { name: FILTER }));
    const include = screen.getByRole<HTMLInputElement>("checkbox", { name: "Deck" });
    const exclude = screen.getByRole("button", { name: "排除Deck" }); // cjk-ok: zh-TW wording
    const item = (item: FilterItem, on: boolean): Action => ({ type: "filter_item", item, on });
    for (const [control, shown, action] of [
        [include, [true, "false"], item({ my_tags: "Deck" }, true)],
        [exclude, [false, "true"], item({ my_tags_excluded: "Deck" }, true)],
        [exclude, [false, "false"], item({ my_tags: "Deck" }, false)],
    ] as const) {
        const sent = backend.actions().length;
        await user.click(control);
        await waitFor(() => expect(backend.actions()).toHaveLength(sent + 1));
        expect(backend.actions()[sent]).toEqual(action);
        await act(() => backend.changed(true));
        expect([include.checked, exclude.getAttribute("aria-pressed")]).toEqual(shown);
    }
    await user.click(screen.getByRole("radio", { name: "全部符合" })); // cjk-ok: zh-TW wording
    await user.click(screen.getByRole("button", { name: "全部清除" })); // cjk-ok: zh-TW wording
    await waitFor(() =>
        expect(backend.actions().slice(3)).toEqual([
            { type: "filter", filter: { my_tags_all: true } },
            { type: "filter", filter: { my_tags: [], my_tags_all: false, my_tags_excluded: [] } },
        ]),
    );
});

test("without own tags the filter says how to add one, and offers nothing to manage", async () => {
    const { user } = await start(sampleUi({ my_tags: [] }));
    await user.click(screen.getByRole("button", { name: FILTER }));
    expect(screen.getByText(/還沒有自訂標籤/)).toBeTruthy(); // cjk-ok: zh-TW wording
    expect(screen.queryByRole("button", { name: MANAGE })).toBeNull();
});

test("the note dialog adds a tag with completion, keeps a refused name, and removes a tag", async () => {
    const { backend, user, state } = await tagged(["Short"]);
    await user.dblClick(screen.getByRole("gridcell", { name: "Game 1" }));
    const dialog = within(await screen.findByRole("dialog"));
    const field = dialog.getByRole<HTMLInputElement>("combobox", { name: ADD });
    // The browser completes from the tags in use; those the game has are left out.
    expect([...(field.list?.options ?? [])].map((o) => o.value)).toEqual(["Deck"]);
    const add = dialog.getByRole<HTMLButtonElement>("button", { name: ADD_BUTTON });
    expect(add.disabled).toBe(true);
    enter(field, "  ");
    expect(add.disabled).toBe(true);
    fireEvent.change(field, { target: { value: "Deck" } });
    state.fail = true;
    await user.click(add);
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    await act(async () => {});
    expect(field.value).toBe("Deck");
    state.fail = false;
    await user.type(field, "{Enter}");
    expect(await dialog.findByRole("button", { name: removing("Deck") })).toBeTruthy();
    expect(field.value).toBe("");
    await user.click(dialog.getByRole("button", { name: removing("Short") }));
    await waitFor(() =>
        expect(dialog.queryByRole("button", { name: removing("Short") })).toBeNull(),
    );
    expect(backend.actions()).toEqual([
        save({ add_tags: ["Deck"] }),
        save({ add_tags: ["Deck"] }),
        save({ remove_tags: ["Short"] }),
    ]);
});

test("a saved tag leaves the field also when the tags cannot be read again", async () => {
    const { backend, user } = await tagged([]);
    await user.dblClick(screen.getByRole("gridcell", { name: "Game 1" }));
    const dialog = within(await screen.findByRole("dialog"));
    const field = dialog.getByRole<HTMLInputElement>("combobox", { name: ADD });
    backend.replies.get_note = () => {
        throw "The notes cannot be read";
    };
    enter(field, "B");
    await user.click(dialog.getByRole("button", { name: ADD_BUTTON }));
    await waitFor(() => expect(field.value).toBe(""));
    expect(backend.actions()).toEqual([save({ add_tags: ["B"] })]);
});

test("the details panel shows own tags apart from Steam's; a click filters, and they can be changed", async () => {
    const { backend, user } = await tagged(["Deck"]);
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const panel = within(await screen.findByRole("complementary"));
    expect(panel.getByRole("heading", { name: /^自訂標籤（/ })).toBeTruthy(); // cjk-ok: zh-TW wording
    const chip = panel.getByRole("button", { name: "Deck" });
    await user.click(chip);
    expect(chip.getAttribute("aria-pressed")).toBe("true");
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    enter(panel.getByRole("combobox", { name: ADD }), "New");
    await user.click(panel.getByRole("button", { name: ADD_BUTTON }));
    await waitFor(() => expect(backend.actions()).toHaveLength(2));
    await act(() => backend.changed(true));
    await user.click(await panel.findByRole("button", { name: removing("New") }));
    await waitFor(() =>
        expect(backend.actions()).toEqual([
            { type: "filter_item", item: { my_tags: "Deck" }, on: true },
            save({ add_tags: ["New"] }),
            save({ remove_tags: ["New"] }),
        ]),
    );
});

test("several games get a tag and lose another in one action", async () => {
    const { backend, user } = await start();
    act(() => screen.getByRole("grid").focus());
    await user.keyboard("{Control>}a{/Control}");
    await user.click(screen.getByRole("button", { name: "設定狀態、自評與標籤…" })); // cjk-ok: zh-TW wording
    const dialog = within(screen.getByRole("dialog"));
    const submit = dialog.getByRole<HTMLButtonElement>("button", { name: "套用到 2 款" }); // cjk-ok: zh-TW wording
    const field = dialog.getByRole("combobox", { name: ADD });
    enter(field, " ");
    expect(submit.disabled).toBe(true);
    enter(field, "New");
    expect(submit.disabled).toBe(false);
    await user.selectOptions(dialog.getByRole("combobox", { name: "移除自訂標籤" }), "Short"); // cjk-ok: zh-TW wording
    await user.click(submit);
    await waitFor(() =>
        expect(backend.actions()).toEqual([
            {
                type: "bulk_note",
                account: 1,
                ids: [1, 2],
                change: { add_tags: [" New"], remove_tags: ["Short"] },
            },
        ]),
    );
});

test("a tag is renamed, and deleted only after the number of games is shown", async () => {
    const ui = sampleUi();
    ui.my_tags.push({ name: "Gone", games: 0, included: true, excluded: false });
    const { backend, user } = await start(ui);
    await user.click(screen.getByRole("button", { name: FILTER }));
    await user.click(screen.getByRole("button", { name: MANAGE }));
    const dialog = within(screen.getByRole("dialog"));
    // A tag that only the filter names is on no game.
    expect(dialog.getAllByRole("textbox")).toHaveLength(2);
    const name = dialog.getByRole<HTMLInputElement>("textbox", { name: "Deck的新名稱" }); // cjk-ok: zh-TW wording
    const row = within(name.closest("form") as HTMLElement);
    const rename = row.getByRole<HTMLButtonElement>("button", { name: "改名" }); // cjk-ok: zh-TW wording
    expect(rename.disabled).toBe(true);
    enter(name, " OLED");
    await user.click(rename);
    await user.click(row.getByRole("button", { name: "刪除自訂標籤Deck" })); // cjk-ok: zh-TW wording
    const question = "要從 1 款移除「Deck」嗎？關閉程式前可以用「復原」取消。"; // cjk-ok: zh-TW wording
    expect(dialog.getByText(question)).toBeTruthy();
    await user.click(row.getByRole("button", { name: "取消" })); // cjk-ok: zh-TW wording
    expect(backend.actions()).toHaveLength(1);
    await user.click(row.getByRole("button", { name: "刪除自訂標籤Deck" })); // cjk-ok: zh-TW wording
    await user.click(row.getByRole("button", { name: "刪除" })); // cjk-ok: zh-TW wording
    await waitFor(() =>
        expect(backend.actions()).toEqual([
            { type: "rename_my_tag", account: 1, from: "Deck", to: "Deck OLED" },
            { type: "delete_my_tag", account: 1, name: "Deck" },
        ]),
    );
});

test("a name typed on while the tag before is being saved stays", async () => {
    const { backend, user } = await tagged([]);
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const panel = within(await screen.findByRole("complementary"));
    const field = panel.getByRole<HTMLInputElement>("combobox", { name: ADD });
    await user.type(field, "Co");
    const release = backend.hold("act");
    await user.keyboard("{Enter}");
    await waitFor(() => expect(backend.actions()).toEqual([save({ add_tags: ["Co"] })]));
    enter(field, "op");
    await act(async () => release());
    expect(field.value).toBe("Coop");
});

test("a name typed for one game does not stay in the field for the next", async () => {
    const { backend, user } = await start(sampleUi({ lang: "en" }));
    const field = async (game: string) => {
        await user.click(screen.getByRole("gridcell", { name: game }));
        const panel = await screen.findByRole("complementary", { name: new RegExp(game) });
        return within(panel).getByRole<HTMLInputElement>("combobox", {
            name: "Add one of my tags",
        });
    };
    enter(await field("Game 1"), "RPG");
    expect((await field("Game 2")).value).toBe("");
    expect(backend.actions()).toEqual([]);
});

test("the question before deleting a tag goes away when its number of games changes", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("button", { name: FILTER }));
    await user.click(screen.getByRole("button", { name: MANAGE }));
    const dialog = within(screen.getByRole("dialog"));
    await user.click(dialog.getByRole("button", { name: "刪除自訂標籤Deck" })); // cjk-ok: zh-TW wording
    expect(dialog.getByRole("alert").textContent).toContain("1 款"); // cjk-ok: zh-TW wording
    const ui = structuredClone(backend.state.ui);
    for (const tag of ui.my_tags) tag.games += 5;
    backend.state.ui = ui;
    await act(() => backend.changed(false));
    await dialog.findByText(/6 款/); // cjk-ok: zh-TW wording
    expect(dialog.queryByRole("alert")).toBeNull();
});
