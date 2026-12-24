import { act, cleanup, screen, waitFor, within } from "@testing-library/react";
import { expect, test } from "vitest";
import { sampleDetails, sampleHistory } from "./test/backend";
import { start } from "./test/start";
import type { GameHistory } from "./types";

const none: GameHistory = { play: null, price: null };

async function open(history: GameHistory, other: GameHistory = none) {
    const { backend, user } = await start();
    const version = () => backend.version();
    backend.replies.get_details = ({ id }) => ({
        ...sampleDetails(Number(id)),
        history: id === 1 ? history : other,
        version: version(),
    });
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const region = within(await screen.findByRole("region", { name: "歷史" })); // cjk-ok: zh-TW wording
    return { backend, user, region };
}

test("history: the hours bar chart and table", async () => {
    const { user, region } = await open(sampleHistory());
    expect(region.getByText(/從 2026-10-05\s*開始記錄/)).toBeTruthy(); // cjk-ok: zh-TW wording
    const chart = region.getByRole("img", {
        name: /每週遊玩時數長條圖，最多的是 2026-12-07～2026-12-13/, // cjk-ok: zh-TW wording
    });
    const bars = [...chart.querySelectorAll("span")].map((b) => b.style.height);
    expect(bars).toEqual(["100%", "50%"]);
    await user.hover(chart.children[1] as HTMLElement);
    expect(region.getByText("12/14～12/16：1.0 小時")).toBeTruthy(); // cjk-ok: zh-TW wording
    const table = within(region.getByText("每週時數表").closest("details") as HTMLElement); // cjk-ok: zh-TW wording
    expect(table.getAllByRole("row", { hidden: true })).toHaveLength(3);
});

test("history: the price step chart marks the lowest price and shows the price of the step pointed at", async () => {
    const { user, region } = await open(sampleHistory());
    const chart = region.getByRole("img", { name: /價格階梯圖.*最低 NT\$ 80（2026-12-04）/ }); // cjk-ok: zh-TW wording
    expect(region.getByText("記錄以來最低：NT$ 80（2026-12-04）")).toBeTruthy(); // cjk-ok: zh-TW wording
    expect(chart.querySelectorAll("i"), "only the lowest price is marked").toHaveLength(1);
    // 72 days wide: the price drops at day 60 and goes back up at day 70.
    const left = [...chart.querySelectorAll<HTMLElement>(".step")].map((s) => s.style.left);
    expect(left.map((l) => Math.round(Number.parseFloat(l)))).toEqual([0, 83, 97]);
    await user.hover(chart.querySelectorAll(".step")[1] as HTMLElement);
    expect(region.getByText("2026-12-04 起：NT$ 80（原價 NT$ 268）")).toBeTruthy(); // cjk-ok: zh-TW wording
    const table = within(region.getByText("價格表").closest("details") as HTMLElement); // cjk-ok: zh-TW wording
    const rows = table.getAllByRole("row", { hidden: true }).map((r) => r.textContent);
    expect(rows).toEqual([
        "日期售價折扣", // cjk-ok: zh-TW wording
        "2026-12-14NT$ 2680%",
        "2026-12-04NT$ 80（原價 NT$ 268）最低-70%", // cjk-ok: zh-TW wording
        "2026-10-05NT$ 2680%",
    ]);
});

test("history: the target price is a line in the chart, which has room for it", async () => {
    const history = sampleHistory();
    if (!history.price) throw new Error("the sample needs prices");
    history.price.target = { cents: 15_000, price: "NT$ 150" };
    const other = sampleHistory();
    if (!other.price) throw new Error("the sample needs prices");
    other.price.target = { cents: 53_600, price: "NT$ 536" };
    const { user, region } = await open(history, other);
    const height = (chart: HTMLElement) =>
        Number.parseFloat(chart.querySelector<HTMLElement>(".target")?.style.bottom ?? "");
    const chart = () => region.getByRole("img", { name: /價格階梯圖/ }); // cjk-ok: zh-TW wording
    expect(height(chart())).toBeCloseTo((150 / 268) * 100);
    expect(region.getByText("虛線：你的目標價 NT$ 150")).toBeTruthy(); // cjk-ok: zh-TW wording
    await user.click(screen.getByRole("gridcell", { name: "Game 2" }));
    await screen.findByText("虛線：你的目標價 NT$ 536"); // cjk-ok: zh-TW wording
    const above = screen.getByRole("img", { name: /價格階梯圖/ }); // cjk-ok: zh-TW wording
    expect(height(above)).toBe(100);
    expect(above.querySelector("path")?.getAttribute("d")).toMatch(/^M0 50H/);
});

test("history: no line without a target price", async () => {
    const { region } = await open(sampleHistory());
    const chart = region.getByRole("img", { name: /價格階梯圖/ }); // cjk-ok: zh-TW wording
    expect(chart.querySelector(".target")).toBeNull();
    expect(region.queryByText(/虛線/)).toBeNull(); // cjk-ok: zh-TW wording
});

test("history: no chart without records, without play or with only one price", async () => {
    const { play, price } = sampleHistory();
    if (!play || !price) throw new Error("the sample needs data");
    const { backend, region } = await open(none);
    expect(region.getByText(/還沒有這款遊戲的遊玩紀錄/)).toBeTruthy(); // cjk-ok: zh-TW wording
    expect(region.queryByRole("img")).toBeNull();
    const only = price.points.slice(0, 1);
    backend.replies.get_details = () => ({
        ...sampleDetails(1),
        history: {
            play: { ...play, minutes: 0, total: "沒玩" }, // cjk-ok: zh-TW wording
            price: { ...price, points: only, future: price.points.slice(1, 2) },
        },
    });
    await act(() => backend.changed(true));
    expect(await region.findByText(/近一年沒有增加時數/)).toBeTruthy(); // cjk-ok: zh-TW wording
    expect(region.getByText(/只有一種價格：NT\$ 268（2026-10-05 起）/)).toBeTruthy(); // cjk-ok: zh-TW wording
    expect(region.getByText(/電腦時鐘曾經調快/)).toBeTruthy(); // cjk-ok: zh-TW wording
    expect(region.queryByRole("img")).toBeNull();
});

test("history: another game or another account brings new contents", async () => {
    const other = sampleHistory();
    if (other.play) other.play.total = "9.0 小時"; // cjk-ok: zh-TW wording
    const { backend, user, region } = await open(sampleHistory(), other);
    expect(region.getByText("3.0 小時")).toBeTruthy(); // cjk-ok: zh-TW wording
    await user.hover(region.getByRole("img", { name: /長條圖/ }).children[1] as HTMLElement); // cjk-ok: zh-TW wording
    // Switch games by keyboard while the mouse stays on a bar.
    await user.keyboard("{ArrowDown}");
    await screen.findByText("9.0 小時"); // cjk-ok: zh-TW wording
    expect(screen.queryByText("3.0 小時")).toBeNull(); // cjk-ok: zh-TW wording
    expect(screen.getByText(/最多：12\/07～12\/13/), "previous game's bar not kept").toBeTruthy(); // cjk-ok: zh-TW wording

    backend.replies.get_details = () => ({ ...sampleDetails(2), history: none });
    backend.state.ui.account = 2;
    backend.state.rows = backend.state.rows.map((r) => ({ ...r }));
    await act(() => backend.changed(true));
    await waitFor(() => expect(screen.queryByText("9.0 小時")).toBeNull()); // cjk-ok: zh-TW wording
});

test("history: pointing at the dot of the lowest price reads it out; short sales lie on top of long ones", async () => {
    const history = sampleHistory();
    const [first, sale, last] = history.price?.points ?? [];
    if (!history.price || !first || !sale || !last) throw new Error("the sample needs data");
    // The sale lasts one day, and the regular price after it lasts long.
    history.price.points = [first, sale, { ...last, at: sale.at + 86_400 }];
    history.price.until = sale.at + 300 * 86_400;
    const { user, region } = await open(history);
    const chart = region.getByRole("img", { name: /價格階梯圖/ }); // cjk-ok: zh-TW wording
    const widths = [...chart.querySelectorAll<HTMLElement>(".step")].map((s) =>
        Number.parseFloat(s.style.width),
    );
    expect(widths).toEqual(widths.toSorted((a, b) => b - a));
    const sales = /2026-12-04 起：NT\$ 80/; // cjk-ok: zh-TW wording
    const steps = chart.querySelectorAll(".step");
    await user.hover(steps[2] as HTMLElement);
    expect(region.getByText(sales)).toBeTruthy();
    await user.hover(steps[0] as HTMLElement);
    expect(region.queryByText(sales)).toBeNull();
    await user.hover(chart.querySelector("i") as HTMLElement);
    expect(region.getByText(sales)).toBeTruthy();
});

test("history: positions of the step line, the dots and the dates on the right", async () => {
    const { region } = await open(sampleHistory());
    const chart = region.getByRole("img", { name: /價格階梯圖/ }); // cjk-ok: zh-TW wording
    // The price 268 is at the top (0), 80 at 70%; the last step runs to the right edge of the chart (100).
    const d = chart.querySelector("path")?.getAttribute("d") ?? "";
    expect(d.match(/[MHV]/g)?.join("")).toBe("MHVHVH");
    expect(d.match(/[\d.]+/g)?.map((n) => Math.round(Number(n)))).toEqual([
        0, 0, 83, 70, 97, 0, 100,
    ]);
    const dot = (chart.querySelector("i") as HTMLElement).style;
    expect(Math.round(Number.parseFloat(dot.left))).toBe(83);
    expect(Math.round(Number.parseFloat(dot.bottom))).toBe(30);
    const { until_date } = sampleHistory().price ?? {};
    expect(until_date).not.toBe("2026-12-14");
    expect(chart.nextElementSibling?.textContent).toBe(`2026-10-05${until_date}`);
});

test("history: explains only when the hours may include earlier time", async () => {
    const history = sampleHistory();
    const { region } = await open(history);
    expect(region.queryByText(/含更早/)).toBeNull(); // cjk-ok: zh-TW wording
    cleanup();
    if (history.play) history.play.earlier = true;
    const again = await open(history);
    expect(again.region.getByText(/含更早.*可能有一年以前玩的/)).toBeTruthy(); // cjk-ok: zh-TW wording
});

test("history: the default text comes back once the mouse leaves", async () => {
    const { user, region } = await open(sampleHistory());
    for (const [name, bar, text] of [
        [/長條圖/, ".day:nth-child(2)", "最多：12/07～12/13，2.0 小時"], // cjk-ok: zh-TW wording
        [/價格階梯圖/, ".step", "記錄以來最低：NT$ 80（2026-12-04）"], // cjk-ok: zh-TW wording
        [/價格階梯圖/, "i", "記錄以來最低：NT$ 80（2026-12-04）"], // cjk-ok: zh-TW wording
    ] as const) {
        const part = region.getByRole("img", { name }).querySelector(bar) as HTMLElement;
        await user.hover(part);
        expect(region.queryByText(text), bar).toBeNull();
        await user.unhover(part);
        expect(region.getByText(text), bar).toBeTruthy();
    }
});

test("history: when the price later rises, the highest price is at the top of the chart", async () => {
    const history = sampleHistory();
    const cents = [10_000, 8_000, 20_000];
    for (const [i, p] of (history.price?.points ?? []).entries()) p.cents = cents[i] ?? 0;
    const { region } = await open(history);
    const chart = region.getByRole("img", { name: /價格階梯圖/ }); // cjk-ok: zh-TW wording
    const d = chart.querySelector("path")?.getAttribute("d") ?? "";
    const heights = [...d.matchAll(/(?:M\S+ |V)([\d.-]+)/g)].map((m) => Math.round(Number(m[1])));
    expect(heights).toEqual([50, 60, 0]);
});
