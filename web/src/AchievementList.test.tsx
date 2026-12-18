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
    await user.click(await screen.findByRole("gridcell", { name: "Game 1" }));
    const panel = within(await screen.findByRole("complementary"));
    return { backend, user, panel };
}

const isOpen = (summary: HTMLElement) => summary.closest("details")?.open;

test("lists names, descriptions and status; a hidden achievement shows on a click and is hidden again for another game", async () => {
    const { backend, user, panel } = await openPanel();
    const items = await panel.findAllByRole("listitem");
    expect(items.map((i) => i.textContent)).toEqual([
        "Achievement 0Description 0未解鎖", // cjk-ok: zh-TW wording
        "隱藏的成就Achievement 2Description 2未解鎖", // cjk-ok: zh-TW wording
        "Achievement 1Description 12026-10-01 解鎖", // cjk-ok: zh-TW wording
    ]);
    const secret = panel.getByText("隱藏的成就"); // cjk-ok: zh-TW wording
    expect(isOpen(secret)).toBe(false);
    await user.click(secret);
    expect(isOpen(secret)).toBe(true);

    await user.click(screen.getByRole("gridcell", { name: "Game 2" }));
    await screen.findByRole("complementary", { name: "詳細資料：Game 2" }); // cjk-ok: zh-TW wording
    await waitFor(() => expect(isOpen(screen.getByText("隱藏的成就"))).toBe(false)); // cjk-ok: zh-TW wording
    expect(backend.args("get_achievements").at(-1)).toEqual({ id: 2 });
});

test("updates to other games do not read again; a change in this game's completion does, and shown hidden achievements stay shown", async () => {
    const { backend, user, panel } = await openPanel();
    const update = async (achievements: string, hours: string) => {
        backend.replies.get_details = () => ({
            ...sampleDetails(1),
            fields: [
                { id: "achievements", label: "成就", value: achievements }, // cjk-ok: zh-TW wording
                { id: "playtime", label: "時數", value: hours }, // cjk-ok: zh-TW wording
            ],
        });
        await act(() => backend.changed(true));
        await panel.findByText(hours);
    };
    await update("1/3（33%）", "1.0 小時"); // cjk-ok: zh-TW wording
    await user.click(await panel.findByText("隱藏的成就")); // cjk-ok: zh-TW wording
    const before = backend.count("get_achievements");
    await update("1/3（33%）", "2.0 小時"); // cjk-ok: zh-TW wording
    await update("1/3（33%）", "3.0 小時"); // cjk-ok: zh-TW wording
    expect(backend.count("get_achievements")).toBe(before);
    await update("2/3（66%）", "4.0 小時"); // cjk-ok: zh-TW wording
    await waitFor(() => expect(backend.count("get_achievements")).toBe(before + 1));
    expect(isOpen(panel.getByText("隱藏的成就"))).toBe(true); // cjk-ok: zh-TW wording
});

test("switching accounts reads again, even with the same completion", async () => {
    const { backend, panel } = await openPanel();
    await panel.findAllByRole("listitem");
    const before = backend.count("get_achievements");
    backend.state.ui = sampleUi({ account: 2 });
    await act(() => backend.changed(true));
    await waitFor(() => expect(backend.count("get_achievements")).toBe(before + 1));
});

test("collapsed, it reads no file, and stays collapsed for another game", async () => {
    const { backend, user, panel } = await openPanel();
    await panel.findAllByRole("listitem");
    const before = backend.count("get_achievements");
    await user.click(panel.getByText("成就", { selector: "h3" })); // cjk-ok: zh-TW wording
    await waitFor(() => expect(panel.queryAllByRole("listitem")).toEqual([]));
    await user.click(screen.getByRole("gridcell", { name: "Game 2" }));
    await screen.findByRole("complementary", { name: "詳細資料：Game 2" }); // cjk-ok: zh-TW wording
    expect(backend.count("get_achievements")).toBe(before);
    await user.click(screen.getByText("成就", { selector: "h3" })); // cjk-ok: zh-TW wording
    expect(await screen.findByText("Achievement 0")).toBeTruthy();
});

test("when it cannot be read, the reason shows and the rest of the panel works as usual", async () => {
    const { panel } = await openPanel(() => {
        throw "No achievement data here";
    });
    expect(await panel.findByText("No achievement data here")).toBeTruthy();
    expect(panel.queryAllByRole("listitem")).toEqual([]);
    expect(panel.getByText("12.5 小時")).toBeTruthy(); // cjk-ok: zh-TW wording
    expect(panel.getByRole("textbox", { name: "備註" })).toBeTruthy(); // cjk-ok: zh-TW wording
});

test("achievement texts are shown as plain text", async () => {
    const evil = '<img src="x" onerror="alert(1)">';
    const { panel } = await openPanel(() =>
        sampleAchievements().map((a) => ({ ...a, name: evil, desc: evil })),
    );
    expect((await panel.findAllByText(evil)).length).toBe(6);
    expect(document.querySelector("img[onerror]")).toBeNull();
});
