import { act, screen, waitFor, within } from "@testing-library/react";
import { expect, test } from "vitest";
import { sampleStats } from "./test/backend";
import { start } from "./test/start";
import type { Stats } from "./types";

const yearly: Stats = {
    ...sampleStats(),
    total: "120.0 小時", // cjk-ok: zh-TW sample state
    unit: "month",
    bars: [{ label: "2026-11", short: "2026/11", minutes: 7200, text: "120.0 小時" }], // cjk-ok: zh-TW sample state
};

async function open() {
    const { backend, user } = await start();
    backend.replies.get_stats = ({ period }) => (period === "days30" ? sampleStats() : yearly);
    await user.click(screen.getByRole("button", { name: "統計…" })); // cjk-ok: zh-TW wording
    const dialog = await screen.findByRole("dialog", { name: "近 30 天遊玩統計" }); // cjk-ok: zh-TW wording
    await within(dialog).findByText("3.5 小時"); // cjk-ok: zh-TW wording
    return { backend, user, dialog };
}

test("switching periods: the total, the unit and the chart become those of that period", async () => {
    const { backend, user, dialog } = await open();
    await user.click(within(dialog).getByRole("button", { name: "近一年" })); // cjk-ok: zh-TW wording
    await within(dialog).findByText("120.0 小時", { selector: "strong" }); // cjk-ok: zh-TW wording
    expect(backend.args("get_stats")).toEqual([{ period: "days30" }, { period: "year" }]);
    expect(dialog.getAttribute("aria-label")).toBe("近一年遊玩統計"); // cjk-ok: zh-TW wording
    expect(within(dialog).getByText("每月總時數")).toBeTruthy(); // cjk-ok: zh-TW wording
    expect(within(dialog).getByRole("img", { name: /每月總時數長條圖.*2026-11/ })).toBeTruthy(); // cjk-ok: zh-TW wording
    expect(within(dialog).getByRole("button", { pressed: true }).textContent).toBe("近一年"); // cjk-ok: zh-TW wording
});

test("the bars of the top games are in proportion to the most played one", async () => {
    const { dialog } = await open();
    const bars = [...dialog.querySelectorAll<HTMLElement>(".top .track > span")];
    expect(bars.map((b) => b.style.width)).toEqual(["100%", "40%"]);
});

test("an old period that arrives late does not overwrite the current one", async () => {
    const { backend, user, dialog } = await open();
    const release = backend.hold("get_stats");
    await user.click(within(dialog).getByRole("button", { name: "近 90 天" })); // cjk-ok: zh-TW wording
    expect(within(dialog).getByText("3.5 小時"), "the old one stays while waiting").toBeTruthy(); // cjk-ok: zh-TW wording
    expect(dialog.getAttribute("aria-label")).toBe("近 30 天遊玩統計"); // cjk-ok: zh-TW wording
    await user.click(within(dialog).getByRole("button", { name: "近 30 天" })); // cjk-ok: zh-TW wording
    await waitFor(() => expect(backend.count("get_stats")).toBe(3));
    await act(async () => release());
    expect(within(dialog).queryByText("120.0 小時")).toBeNull(); // cjk-ok: zh-TW wording
});

test("switching accounts: back to the last 30 days and fetched again", async () => {
    const { backend, user, dialog } = await open();
    await user.click(within(dialog).getByRole("button", { name: "近一年" })); // cjk-ok: zh-TW wording
    await within(dialog).findByText("120.0 小時", { selector: "strong" }); // cjk-ok: zh-TW wording
    backend.replies.get_stats = () => ({ ...sampleStats(), total: "8.0 小時" }); // cjk-ok: zh-TW sample state
    backend.state.ui.account = 2;
    await act(() => backend.changed(false));
    expect(await screen.findByText("8.0 小時")).toBeTruthy(); // cjk-ok: zh-TW wording
    expect(backend.args("get_stats").at(-1)).toEqual({ period: "days30" });
});

test("a failed read shows the reason, which goes once another period succeeds", async () => {
    const { backend, user, dialog } = await open();
    backend.replies.get_stats = () => {
        throw "reading failed";
    };
    await user.click(within(dialog).getByRole("button", { name: "近 90 天" })); // cjk-ok: zh-TW wording
    expect((await within(dialog).findByRole("alert")).textContent).toBe("reading failed");
    backend.replies.get_stats = () => yearly;
    await user.click(within(dialog).getByRole("button", { name: "近一年" })); // cjk-ok: zh-TW wording
    await within(dialog).findByText("120.0 小時", { selector: "strong" }); // cjk-ok: zh-TW wording
    expect(within(dialog).queryByRole("alert")).toBeNull();
});

test('the note on "includes earlier" names the period', async () => {
    const { backend, user, dialog } = await open();
    expect(within(dialog).queryByText(/含更早/)).toBeNull(); // cjk-ok: zh-TW wording
    backend.replies.get_stats = () => ({ ...yearly, earlier: true });
    for (const [name, text] of [
        ["近 90 天", /可能有 90 天以前玩的/], // cjk-ok: zh-TW wording
        ["近一年", /可能有一年以前玩的/], // cjk-ok: zh-TW wording
        ["開始記錄以來", /可能有開始記錄以前玩的/], // cjk-ok: zh-TW wording
    ] as const) {
        await user.click(within(dialog).getByRole("button", { name }));
        expect(await within(dialog).findByText(text)).toBeTruthy();
    }
});

test("an old period that fails late does not show its reason over the current one", async () => {
    const { backend, user, dialog } = await open();
    backend.replies.get_stats = ({ period }) => {
        if (period === "days90") throw "reading failed";
        return yearly;
    };
    const release = backend.hold("get_stats");
    await user.click(within(dialog).getByRole("button", { name: "近 90 天" })); // cjk-ok: zh-TW wording
    await user.click(within(dialog).getByRole("button", { name: "近一年" })); // cjk-ok: zh-TW wording
    await within(dialog).findByText("120.0 小時", { selector: "strong" }); // cjk-ok: zh-TW wording
    await act(async () => release());
    expect(within(dialog).queryByRole("alert")).toBeNull();
});

test("the games finished in the period are listed with their dates", async () => {
    const { backend, user, dialog } = await open();
    const none = "這段期間沒有記下玩完日期的遊戲。"; // cjk-ok: zh-TW wording
    expect(within(dialog).getByText(none)).toBeTruthy();
    const finished = [
        { id: 2, name: "Game 2", date: "2026-11-02" },
        { id: 5, name: "Game 5", date: "2026-03-01" },
    ];
    // Also before the app has recorded any play time.
    for (const stats of [yearly, { ...yearly, since: null, games: [], bars: [] }]) {
        backend.replies.get_stats = () => ({ ...stats, finished });
        await user.click(within(dialog).getByRole("button", { name: "近 90 天" })); // cjk-ok: zh-TW wording
        const list = await within(dialog).findByRole("list", { name: "玩完 2 款遊戲" }); // cjk-ok: zh-TW wording
        const rows = within(list).getAllByRole("listitem");
        expect(rows.map((r) => [...r.children].map((c) => c.textContent))).toEqual([
            ["Game 2", "2026-11-02"],
            ["Game 5", "2026-03-01"],
        ]);
        expect(within(dialog).queryByText(none)).toBeNull();
        await user.click(within(dialog).getByRole("button", { name: "近一年" })); // cjk-ok: zh-TW wording
    }
    expect(within(dialog).getByText(/還沒有紀錄/)).toBeTruthy(); // cjk-ok: zh-TW wording
});
