import { act, screen, waitFor, within } from "@testing-library/react";
import { expect, test } from "vitest";
import { sampleStats } from "./test/backend";
import { start } from "./test/start";
import type { Stats } from "./types";

const yearly: Stats = {
    ...sampleStats(),
    total: "120.0 小時",
    unit: "month",
    bars: [{ label: "2026-11", short: "2026/11", minutes: 7200, text: "120.0 小時" }],
};

async function open() {
    const { backend, user } = await start();
    backend.replies.get_stats = ({ period }) => (period === "days30" ? sampleStats() : yearly);
    await user.click(screen.getByRole("button", { name: "統計…" }));
    const dialog = await screen.findByRole("dialog", { name: "近 30 天遊玩統計" });
    await within(dialog).findByText("3.5 小時");
    return { backend, user, dialog };
}

test("切換期間：合計、單位與圖表都換成那段期間的", async () => {
    const { backend, user, dialog } = await open();
    await user.click(within(dialog).getByRole("button", { name: "近一年" }));
    await within(dialog).findByText("120.0 小時", { selector: "strong" });
    expect(backend.args("get_stats")).toEqual([{ period: "days30" }, { period: "year" }]);
    expect(dialog.getAttribute("aria-label")).toBe("近一年遊玩統計");
    expect(within(dialog).getByText("每月總時數")).toBeTruthy();
    expect(within(dialog).getByRole("img", { name: /每月總時數長條圖.*2026-11/ })).toBeTruthy();
    expect(within(dialog).getByRole("button", { pressed: true }).textContent).toBe("近一年");
});

test("比較晚到的舊期間不會蓋掉目前的", async () => {
    const { backend, user, dialog } = await open();
    const release = backend.hold("get_stats");
    await user.click(within(dialog).getByRole("button", { name: "近 90 天" }));
    expect(within(dialog).getByText("3.5 小時"), "等的時候留著原本的").toBeTruthy();
    expect(dialog.getAttribute("aria-label")).toBe("近 30 天遊玩統計");
    await user.click(within(dialog).getByRole("button", { name: "近 30 天" }));
    await waitFor(() => expect(backend.count("get_stats")).toBe(3));
    await act(async () => release());
    expect(within(dialog).queryByText("120.0 小時")).toBeNull();
});

test("切換帳號：回到近 30 天並重新取得", async () => {
    const { backend, user, dialog } = await open();
    await user.click(within(dialog).getByRole("button", { name: "近一年" }));
    await within(dialog).findByText("120.0 小時", { selector: "strong" });
    backend.replies.get_stats = () => ({ ...sampleStats(), total: "8.0 小時" });
    backend.state.ui.account = 2;
    await act(() => backend.changed(false));
    expect(await screen.findByText("8.0 小時")).toBeTruthy();
    expect(backend.args("get_stats").at(-1)).toEqual({ period: "days30" });
});

test("讀取失敗時顯示原因，換期間成功後消失", async () => {
    const { backend, user, dialog } = await open();
    backend.replies.get_stats = () => {
        throw "讀取失敗";
    };
    await user.click(within(dialog).getByRole("button", { name: "近 90 天" }));
    expect((await within(dialog).findByRole("alert")).textContent).toBe("讀取失敗");
    backend.replies.get_stats = () => yearly;
    await user.click(within(dialog).getByRole("button", { name: "近一年" }));
    await within(dialog).findByText("120.0 小時", { selector: "strong" });
    expect(within(dialog).queryByRole("alert")).toBeNull();
});

test("「含更早」的說明寫出期間", async () => {
    const { backend, user, dialog } = await open();
    expect(within(dialog).queryByText(/含更早/)).toBeNull();
    backend.replies.get_stats = () => ({ ...yearly, earlier: true });
    for (const [name, text] of [
        ["近 90 天", /可能有 90 天以前玩的/],
        ["近一年", /可能有一年以前玩的/],
        ["開始記錄以來", /可能有開始記錄以前玩的/],
    ] as const) {
        await user.click(within(dialog).getByRole("button", { name }));
        expect(await within(dialog).findByText(text)).toBeTruthy();
    }
});
