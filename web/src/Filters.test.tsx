import { act, fireEvent, screen, waitFor } from "@testing-library/react";
import { expect, test } from "vitest";
import { LANGS } from "./i18n";
import { sampleUi } from "./test/backend";
import { start } from "./test/start";
import type { Action } from "./types";

const filter = (patch: object) => ({ type: "filter", filter: patch }) as Action;

test.each([
    ["只顯示沒玩過", filter({ unplayed_only: true })], // cjk-ok: zh-TW wording
    ["顯示非遊戲", filter({ show_non_games: true })], // cjk-ok: zh-TW wording
    ["動作", { type: "filter_item", item: { tag_ids: 19 }, on: true }], // cjk-ok: Steam tag sample
    ["已安裝", filter({ installed_only: true })], // cjk-ok: zh-TW wording
    ["玩到一半", { type: "filter_item", item: { hidden_statuses: "playing" }, on: true }], // cjk-ok: zh-TW wording
    ["單人", { type: "filter_item", item: { features: 7 }, on: true }], // cjk-ok: Steam sample in Traditional Chinese
    ["好評率至少", filter({ min_rating: 80 })], // cjk-ok: zh-TW wording
    ["評論數至少", filter({ min_reviews: 100 })], // cjk-ok: zh-TW wording
    ["線上人數至少", filter({ min_players: 100 })], // cjk-ok: zh-TW wording
    ["最近更新：不到", filter({ updated_within: 6 })], // cjk-ok: zh-TW wording
    ["最近更新：至少", filter({ not_updated_for: 12 })], // cjk-ok: zh-TW wording
    ["發行年份從", filter({ year_from: 2021 })], // cjk-ok: zh-TW wording
    ["發行年份到", filter({ year_to: 2026 })], // cjk-ok: zh-TW wording
    ["遊玩時數至少", filter({ hours_min: 1 })], // cjk-ok: zh-TW wording
    ["遊玩時數至多", filter({ hours_max: 10 })], // cjk-ok: zh-TW wording
    ["成就完成度至少", filter({ achievements_min: 50 })], // cjk-ok: zh-TW wording
    ["成就完成度至多", filter({ achievements_max: 99 })], // cjk-ok: zh-TW wording
    ["特價中", filter({ on_sale_only: true })], // cjk-ok: zh-TW wording
    ["目前是記錄以來最低價", filter({ at_low_only: true })], // cjk-ok: zh-TW wording
    ["已達到目標價", filter({ at_target_only: true })], // cjk-ok: zh-TW wording
    ["在佇列中", filter({ queued_only: true })], // cjk-ok: zh-TW wording
    ["價格至多 NT$", filter({ price_max: 300 })], // cjk-ok: zh-TW wording
    ["繁體中文", { type: "filter_item", item: { languages: 7 }, on: true }], // cjk-ok: Steam sample in Traditional Chinese
])("each filter condition goes to its field: %s", async (label, action) => {
    const { backend, user } = await start();
    if (!screen.queryByRole("checkbox", { name: label })) {
        const menu = label === "動作" ? "標籤：全部" : "更多篩選…"; // cjk-ok: zh-TW wording
        await user.click(screen.getByRole("button", { name: menu }));
    }
    await user.click(screen.getByRole("checkbox", { name: label }));
    await waitFor(() => expect(backend.actions()).toEqual([action]));
});

test("clearing the tags and clearing more filters", async () => {
    const ui = sampleUi();
    ui.filter.tag_ids = [19];
    ui.filter.tags_all = true;
    ui.filter.tag_excluded = [492];
    ui.filter.installed_only = true;
    const { backend, user } = await start(ui);
    await user.click(screen.getByRole("button", { name: "標籤：全部" })); // cjk-ok: zh-TW wording
    await user.click(screen.getByRole("button", { name: "全部清除" })); // cjk-ok: zh-TW wording
    await user.click(screen.getByRole("button", { name: "更多篩選…" })); // cjk-ok: zh-TW wording
    await user.click(screen.getByRole("button", { name: "清除這些篩選" })); // cjk-ok: zh-TW wording
    expect(backend.actions()).toEqual([
        filter({ tag_ids: [], tags_all: false, tag_excluded: [] }),
        { type: "clear_extra" },
    ]);
});

const friendList: Action = { type: "friend_list" };
const friend = (id: number, on: boolean): Action => ({
    type: "filter_item",
    item: { friends: id },
    on,
});

test("the friend list is asked for when its menu is opened, not before", async () => {
    const { backend, user } = await start();
    const menu = screen.getByRole("button", { name: "好友：全部" }); // cjk-ok: zh-TW wording
    await user.click(screen.getByRole("button", { name: "更多篩選…" })); // cjk-ok: zh-TW wording
    expect(backend.actions()).toEqual([]);
    await user.click(menu);
    await waitFor(() => expect(backend.actions()).toEqual([friendList]));
    await act(() => backend.changed(true));
    expect(backend.actions(), "a new state does not ask again").toEqual([friendList]);
    await user.click(menu);
    await user.click(menu);
    await waitFor(() => expect(backend.actions()).toEqual([friendList, friendList]));
});

test("an open friends menu asks again once the list can be asked for", async () => {
    const ui = sampleUi({ lang: "en" });
    ui.friends = { ...ui.friends, options: [], note: "Loading…" };
    const { backend, user } = await start(ui);
    await user.click(screen.getByRole("button", { name: ui.friends.text }));
    await waitFor(() => expect(backend.actions()).toEqual([friendList]));
    // The key came, or another account was chosen.
    backend.state.ui.friends = { ...ui.friends, ask: true };
    await act(() => backend.changed(false));
    await waitFor(() => expect(backend.actions()).toEqual([friendList, friendList]));
    backend.state.ui.friends = { ...ui.friends, ask: false };
    await act(() => backend.changed(false));
    expect(backend.actions()).toEqual([friendList, friendList]);
});

test("friends are checked one by one, with the keyboard too, and cleared together", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("button", { name: "好友：全部" })); // cjk-ok: zh-TW wording
    const box = (name: string) => screen.getByRole<HTMLInputElement>("checkbox", { name });
    await user.click(box("Ada"));
    expect(box("Ada").checked).toBe(true);
    await user.tab();
    expect(document.activeElement).toBe(box("Bo"));
    await user.keyboard(" ");
    await waitFor(() => expect(backend.actions()).toHaveLength(3));
    await user.click(box("Ada"));
    await user.click(screen.getByRole("button", { name: "全部清除" })); // cjk-ok: zh-TW wording
    await waitFor(() =>
        expect(backend.actions()).toEqual([
            friendList,
            friend(111, true),
            friend(222, true),
            friend(111, false),
            filter({ friends: [] }),
        ]),
    );
});

test("the friends menu says what is missing, and stops at the most friends", async () => {
    const ui = sampleUi({ lang: "en" });
    ui.friends = {
        text: "Friends: Ada, 99",
        options: [
            { id: 99, name: "99", picked: true, state: "loading the library…" },
            { id: 111, name: "Ada", picked: true, state: "library not public" },
            { id: 222, name: "Bo", picked: false, state: null },
        ],
        full: "At most 2 friends can be checked",
        ask: false,
        note: "Could not fetch the friend list: HTTP error: 500",
    };
    const { backend, user } = await start(ui);
    await user.click(screen.getByRole("button", { name: "Friends: Ada, 99" }));
    const boxes = screen.getAllByRole<HTMLInputElement>("checkbox", { name: /^(99|Ada|Bo)$/ });
    expect(boxes.map((box) => [box.checked, box.disabled])).toEqual([
        [true, false],
        [true, false],
        [false, true],
    ]);
    const described = boxes.map((box) => box.getAttribute("aria-describedby"));
    expect(described.map((id) => id && document.getElementById(id)?.textContent)).toEqual([
        "loading the library…",
        "library not public",
        null,
    ]);
    const status = screen.getByText(/^Could not fetch the friend list/).closest("[role=status]");
    expect(status?.textContent).toContain("At most 2 friends can be checked");
    backend.state.ui.friends = { ...ui.friends, options: [], full: null, note: "Loading…" };
    await act(() => backend.changed(false));
    await waitFor(() => expect(status?.textContent).toBe("Loading…"));
    expect(screen.queryByRole("checkbox", { name: "Ada" })).toBeNull();
});

const item = (list: "tag_ids" | "tag_excluded", on: boolean) =>
    ({ type: "filter_item", item: { [list]: 19 }, on }) as Action;

test("a tag can be included, excluded or not picked; the later choice replaces the earlier one", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("button", { name: "標籤：全部" })); // cjk-ok: zh-TW wording
    const include = screen.getByRole<HTMLInputElement>("checkbox", { name: "動作" }); // cjk-ok: zh-TW wording
    const exclude = screen.getByRole("button", { name: "排除動作" }); // cjk-ok: zh-TW wording
    const state = () => [include.checked, exclude.getAttribute("aria-pressed")];
    expect(state()).toEqual([false, "false"]);
    for (const [control, shown, action] of [
        [include, [true, "false"], item("tag_ids", true)],
        [exclude, [false, "true"], item("tag_excluded", true)],
        [include, [true, "false"], item("tag_ids", true)],
        [include, [false, "false"], item("tag_ids", false)],
        [exclude, [false, "true"], item("tag_excluded", true)],
        [exclude, [false, "false"], item("tag_ids", false)],
    ] as const) {
        const sent = backend.actions().length;
        await user.click(control);
        expect(state()).toEqual(shown);
        await waitFor(() => expect(backend.actions()).toHaveLength(sent + 1));
        expect(backend.actions()[sent]).toEqual(action);
        await act(() => backend.changed(true));
        expect(state()).toEqual(shown);
    }
});

test("the tag panel works with the keyboard alone", async () => {
    const { backend, user } = await start();
    screen.getByRole("button", { name: "標籤：全部" }).focus(); // cjk-ok: zh-TW wording
    await user.keyboard("{Enter}");
    await user.tab();
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "全部清除" })); // cjk-ok: zh-TW wording
    await user.tab();
    expect(document.activeElement).toBe(screen.getByRole("radio", { name: "任一符合" })); // cjk-ok: zh-TW wording
    await user.keyboard("{ArrowDown}");
    expect(screen.getByRole("radio", { name: "全部符合", checked: true })).toBeTruthy(); // cjk-ok: zh-TW wording
    await waitFor(() => expect(backend.actions()).toEqual([filter({ tags_all: true })]));
    await user.tab();
    await user.keyboard(" ");
    expect(screen.getByRole("checkbox", { name: "動作", checked: true })).toBeTruthy(); // cjk-ok: zh-TW wording
    await user.tab();
    await user.keyboard(" ");
    const exclude = screen.getByRole("button", { name: "排除動作", pressed: true }); // cjk-ok: zh-TW wording
    expect(document.activeElement).toBe(exclude);
    await waitFor(() => expect(backend.state.ui.filter.tag_excluded).toEqual([19]));
    expect(backend.state.ui.filter).toMatchObject({ tag_ids: [], tags_all: true });
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("checkbox", { name: "動作" })).toBeNull(); // cjk-ok: zh-TW wording
});

test("the number filters read as one sentence in each language", async () => {
    const all = {
        min_rating: 80,
        min_reviews: 100,
        min_players: 1000,
        updated_within: 6,
        not_updated_for: 12,
        year_from: 2020,
        year_to: 2026,
        hours_min: 1,
        hours_max: 10,
        achievements_min: 50,
        achievements_max: 99,
        price_max: 300,
    };
    const ui = sampleUi({ lang: "en" });
    Object.assign(ui.filter, all);
    const { backend, user } = await start(ui);
    await user.click(screen.getByRole("button", { name: "More filters…" }));
    const names = () => screen.getAllByRole("spinbutton").map((i) => i.getAttribute("aria-label"));
    expect(names().slice(0, 6)).toEqual([
        "Positive reviews: at least (%)",
        "Reviews: at least",
        "Players now: at least",
        "Updated within the last (months)",
        "Not updated for (months or more)",
        "Released from",
    ]);
    const whole = () =>
        screen.getByRole("spinbutton", { name: /price|Preis/i }).closest(".inline")?.textContent;
    expect(whole()).toBe("Price: at most NT$");
    for (const lang of LANGS) {
        backend.state.ui.lang = lang;
        await act(() => backend.changed(false));
        await waitFor(() => expect(document.documentElement.lang).toBe(lang));
        expect(new Set(names()).size, lang).toBe(12);
        for (const name of names()) expect(name, lang).toMatch(/^[^\s({（]/); // cjk-ok: full-width parenthesis
        const checks = screen
            .getAllByRole("checkbox")
            .map((box) => box.closest("label")?.textContent?.trim());
        expect(new Set(checks).size, "each check box has its own label").toBe(checks.length);
        if (lang === "de") {
            expect(names().slice(5, 8)).toEqual([
                "Erschienen ab",
                "Erschienen bis",
                "Spielzeit: mind. (Std.)",
            ]);
            expect(whole()).toBe("Preis: max. NT$");
        }
    }
});

test("one month reads as a singular", async () => {
    const ui = sampleUi({ lang: "en" });
    ui.filter.updated_within = 1;
    ui.filter.not_updated_for = 11;
    const { backend, user } = await start(ui);
    await user.click(screen.getByRole("button", { name: "More filters…" }));
    const names = () =>
        screen.getAllByRole("spinbutton").map((box) => box.getAttribute("aria-label"));
    expect(names()).toEqual([
        "Updated within the last (month)",
        "Not updated for (months or more)",
    ]);
    backend.state.ui.filter.updated_within = 11;
    backend.state.ui.filter.not_updated_for = 1;
    await act(() => backend.changed(false));
    await waitFor(() =>
        expect(names()).toEqual([
            "Updated within the last (months)",
            "Not updated for (month or more)",
        ]),
    );
});

test("the price limit is in the currency of the store region", async () => {
    const ui = sampleUi({ lang: "en" });
    ui.filter.price_max = 20;
    const { backend, user } = await start(ui);
    await user.click(screen.getByRole("button", { name: "More filters…" }));
    const price = () => screen.getByRole("spinbutton", { name: /^Price/ });
    const whole = () => price().closest(".inline")?.textContent;
    expect([price().getAttribute("aria-label"), whole()]).toEqual([
        "Price: at most NT$",
        "Price: at most NT$",
    ]);
    // Wide enough for the prices of every region, such as ₩150,000.
    expect(price().getAttribute("max")).toBe("10000000");
    for (const [currency, label, text] of [
        [{ before: "$", after: "" }, "Price: at most $", "Price: at most $"],
        [{ before: "", after: " €" }, "Price: at most (€)", "Price: at most€"],
    ] as const) {
        backend.state.ui.currency = currency;
        await act(() => backend.changed(false));
        await waitFor(() => expect(price().getAttribute("aria-label")).toBe(label));
        expect(whole()).toBe(text);
    }
});

test("the price limit is sent when its field is left or on Enter, and only a new valid amount", async () => {
    const ui = sampleUi({ lang: "en" });
    ui.settings.region = "US";
    Object.assign(ui.filter, { price_max: 400, price_region: "TW" });
    const { backend, user } = await start(ui);
    const open = () => user.click(screen.getByRole("button", { name: "More filters…" }));
    const price = () => screen.getByRole<HTMLInputElement>("spinbutton", { name: /^Price/ });
    const limits = () =>
        backend.actions().map((a) => (a.type === "filter" ? a.filter.price_max : a));
    /** Longer than the pause after which other fields send. */
    const pause = () => act(() => new Promise((done) => setTimeout(done, 300)));
    await open();
    // Sending 400 again could turn NT$ 400 into $400, so these send nothing.
    for (const text of ["", "-5", "2.5", "400"]) {
        await user.clear(price());
        if (text) await user.type(price(), text);
        await user.tab();
        await pause();
        expect(price().value, text).toBe("400");
        expect(limits(), text).toEqual([]);
    }

    await user.clear(price());
    await user.type(price(), "25");
    await pause();
    expect(limits(), "still typing").toEqual([]);
    await user.keyboard("{Enter}");
    await waitFor(() => expect(limits()).toEqual([25]));
    await user.tab();
    await pause();
    expect(limits()).toEqual([25]);

    await user.type(price(), "0");
    await user.tab();
    await waitFor(() => expect(limits()).toEqual([25, 250]));

    // A click outside removes the field before it loses the focus.
    await user.type(price(), "1");
    fireEvent.pointerDown(document.body);
    expect(screen.queryByRole("spinbutton", { name: /^Price/ })).toBeNull();
    await waitFor(() => expect(limits()).toEqual([25, 250, 2501]));
    await act(() => backend.changed(false));
    await open();
    await user.type(price(), "2");
    await user.keyboard("{Escape}");
    await pause();
    expect(limits()).toEqual([25, 250, 2501, 25012]);
});

test("the number of active filters is on the button in English", async () => {
    await start(sampleUi({ lang: "en", extra_count: 3 }));
    expect(screen.getByRole("button", { name: "More filters (3)…" })).toBeTruthy();
});

test("the price limit starts at the amount for the store region", async () => {
    const ui = sampleUi({ lang: "en", currency: { before: "₩ ", after: "" }, price_start: 20_000 });
    ui.settings.region = "KR";
    const { backend, user } = await start(ui);
    await user.click(screen.getByRole("button", { name: "More filters…" }));
    await user.click(screen.getByRole("checkbox", { name: "Price: at most ₩" }));
    await waitFor(() =>
        expect(backend.actions()).toEqual([{ type: "filter", filter: { price_max: 20_000 } }]),
    );
});

test.each([
    ["saved", true],
    ["not saved", false],
])("closing the window sends the price limit being typed: %s", async (_, ok) => {
    const ui = sampleUi({ lang: "en" });
    ui.filter.price_max = 400;
    const { backend, user } = await start(ui);
    backend.replies.act = () => ({ version: backend.version(), ok });
    await user.click(screen.getByRole("button", { name: "More filters…" }));
    const price = screen.getByRole("spinbutton", { name: /^Price/ });
    await user.clear(price);
    await user.type(price, "150");
    await act(() => backend.closing());
    await waitFor(() => expect(backend.count("finish_close")).toBe(1));
    expect(backend.actions()).toEqual([filter({ price_max: 150 })]);
});

test("before an update, the price limit being typed is sent and reported as saved", async () => {
    const ui = sampleUi({ lang: "en" });
    ui.filter.price_max = 400;
    const { backend, user } = await start(ui);
    await user.click(screen.getByRole("button", { name: "More filters…" }));
    await user.type(screen.getByRole("spinbutton", { name: /^Price/ }), "0");
    await act(() => backend.flush());
    await waitFor(() => expect(backend.args("flushed")).toEqual([{ ok: true }]));
    expect(backend.actions()).toEqual([filter({ price_max: 4000 })]);
});

test("closing the window sends no invalid price limit", async () => {
    const ui = sampleUi({ lang: "en" });
    ui.filter.price_max = 400;
    const { backend, user } = await start(ui);
    await user.click(screen.getByRole("button", { name: "More filters…" }));
    await user.type(screen.getByRole("spinbutton", { name: /^Price/ }), ".5");
    await act(() => backend.closing());
    await waitFor(() => expect(backend.count("finish_close")).toBe(1));
    expect(backend.actions()).toEqual([]);
});

test("the finish dates are a range with a day at each end", async () => {
    const { backend, user } = await start(sampleUi({ lang: "en" }));
    const open = () => user.click(screen.getByRole("button", { name: "More filters…" }));
    const sent = () => backend.actions().map((a) => (a.type === "filter" ? a.filter : a));
    await open();
    expect(screen.queryByLabelText("Finished from", { selector: "[type=date]" })).toBeNull();
    await user.click(screen.getByRole("checkbox", { name: "Finished from" }));
    await user.click(screen.getByRole("checkbox", { name: "Finished up to" }));
    await waitFor(() =>
        expect(sent()).toEqual([{ finished_from: "2026-01-01" }, { finished_to: "2026-12-16" }]),
    );
    const from = screen.getByLabelText<HTMLInputElement>("Finished from", {
        selector: "[type=date]",
    });
    expect([from.value, from.min, from.max]).toEqual(["2026-01-01", "1970-01-01", "2026-12-16"]);
    // A click outside removes the field before it loses the focus.
    fireEvent.change(from, { target: { value: "2019-07-01" } });
    fireEvent.pointerDown(document.body);
    await waitFor(() => expect(sent().at(-1)).toEqual({ finished_from: "2019-07-01" }));
    await act(() => backend.changed(false));
    await open();
    await user.click(screen.getByRole("checkbox", { name: "Finished from" }));
    await waitFor(() => expect(sent().at(-1)).toEqual({ finished_from: null }));
});
