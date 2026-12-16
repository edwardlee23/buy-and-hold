import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, test } from "vitest";
import { App } from "./App";
import {
    fakeBackend,
    sampleAchievements,
    sampleDetails,
    sampleRows,
    sampleUi,
} from "./test/backend";

async function openPanel(reply = (_id: unknown) => sampleAchievements()) {
    const backend = fakeBackend(sampleUi(), sampleRows(2));
    backend.replies.get_achievements = ({ id }) => reply(id);
    const user = userEvent.setup();
    render(<App />);
    await user.click(await screen.findByRole("gridcell", { name: "遊戲 1" }));
    const panel = within(await screen.findByRole("complementary"));
    return { backend, user, panel };
}

const isOpen = (summary: HTMLElement) => summary.closest("details")?.open;

test("列出名稱、說明與狀態；隱藏的成就按一下才顯示，換遊戲後恢復隱藏", async () => {
    const { backend, user, panel } = await openPanel();
    const items = await panel.findAllByRole("listitem");
    expect(items.map((i) => i.textContent)).toEqual([
        "成就 0說明 0未解鎖",
        "隱藏的成就成就 2說明 2未解鎖",
        "成就 1說明 12026-10-01 解鎖",
    ]);
    const secret = panel.getByText("隱藏的成就");
    expect(isOpen(secret)).toBe(false);
    await user.click(secret);
    expect(isOpen(secret)).toBe(true);

    await user.click(screen.getByRole("gridcell", { name: "遊戲 2" }));
    await screen.findByRole("complementary", { name: "詳細資料：遊戲 2" });
    await waitFor(() => expect(isOpen(screen.getByText("隱藏的成就"))).toBe(false));
    expect(backend.args("get_achievements").at(-1)).toEqual({ id: 2 });
});

test("別款更新時不重讀；這一款完成度變了才重讀，看過的隱藏成就維持顯示", async () => {
    const { backend, user, panel } = await openPanel();
    const update = async (achievements: string, hours: string) => {
        backend.replies.get_details = () => ({
            ...sampleDetails(1),
            fields: [
                { id: "achievements", label: "成就", value: achievements },
                { id: "playtime", label: "時數", value: hours },
            ],
        });
        await act(() => backend.changed(true));
        await panel.findByText(hours);
    };
    await update("1/3（33%）", "1.0 小時");
    await user.click(await panel.findByText("隱藏的成就"));
    const before = backend.count("get_achievements");
    await update("1/3（33%）", "2.0 小時");
    await update("1/3（33%）", "3.0 小時");
    expect(backend.count("get_achievements")).toBe(before);
    await update("2/3（66%）", "4.0 小時");
    await waitFor(() => expect(backend.count("get_achievements")).toBe(before + 1));
    expect(isOpen(panel.getByText("隱藏的成就"))).toBe(true);
});

test("切換帳號時，完成度相同也重讀", async () => {
    const { backend, panel } = await openPanel();
    await panel.findAllByRole("listitem");
    const before = backend.count("get_achievements");
    backend.state.ui = sampleUi({ account: 2 });
    await act(() => backend.changed(true));
    await waitFor(() => expect(backend.count("get_achievements")).toBe(before + 1));
});

test("收合時不讀檔，換遊戲也維持收合", async () => {
    const { backend, user, panel } = await openPanel();
    await panel.findAllByRole("listitem");
    const before = backend.count("get_achievements");
    await user.click(panel.getByText("成就", { selector: "h3" }));
    await waitFor(() => expect(panel.queryAllByRole("listitem")).toEqual([]));
    await user.click(screen.getByRole("gridcell", { name: "遊戲 2" }));
    await screen.findByRole("complementary", { name: "詳細資料：遊戲 2" });
    expect(backend.count("get_achievements")).toBe(before);
    await user.click(screen.getByText("成就", { selector: "h3" }));
    expect(await screen.findByText("成就 0")).toBeTruthy();
});

test("讀不到時顯示原因，面板其他內容照常", async () => {
    const { panel } = await openPanel(() => {
        throw "這台電腦沒有這一款的成就資料";
    });
    expect(await panel.findByText("這台電腦沒有這一款的成就資料")).toBeTruthy();
    expect(panel.queryAllByRole("listitem")).toEqual([]);
    expect(panel.getByText("12.5 小時")).toBeTruthy();
    expect(panel.getByRole("textbox", { name: "備註" })).toBeTruthy();
});

test("成就的文字當純文字顯示", async () => {
    const evil = '<img src="x" onerror="alert(1)">';
    const { panel } = await openPanel(() =>
        sampleAchievements().map((a) => ({ ...a, name: evil, desc: evil })),
    );
    expect((await panel.findAllByText(evil)).length).toBe(6);
    expect(document.querySelector("img[onerror]")).toBeNull();
});
