import { act, screen, waitFor, within } from "@testing-library/react";
import { expect, test } from "vitest";
import { sampleDetails } from "./test/backend";
import { start } from "./test/start";
import type { DlcList } from "./types";

const evil = '<img src="x" onerror="alert(1)">';
const known: DlcList = {
    items: [
        { id: 13, name: evil, marks: ["Owned", "Installed"] },
        { id: 12, name: "Second", marks: [] },
        { id: 11, name: "First", marks: ["Installed"] },
    ],
    note: null,
    hints: ["One without a mark may still be yours"],
    awaited: false,
};
const loading: DlcList = { items: [], note: "Loading…", hints: [], awaited: true };

const openPanel = async (list: DlcList, count = 3) => {
    const { backend, user } = await start();
    const reply = { list, dlc: { count, changes: 0 } };
    backend.replies.get_details = ({ id }) => ({ ...sampleDetails(Number(id)), dlc: reply.dlc });
    backend.replies.get_dlc = () => reply.list;
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const panel = within(await screen.findByRole("complementary"));
    const change = (next: DlcList) => {
        reply.list = next;
        reply.dlc = { count, changes: reply.dlc.changes + 1 };
        return act(() => backend.changed(true));
    };
    return { backend, user, panel, change };
};
const room = () => document.querySelector(".dlc-room");

test("names are plain text with their marks, and one opens its store page by its id", async () => {
    const { backend, user, panel } = await openPanel(known);
    const list = within(await panel.findByRole("list", { name: "DLC" }));
    expect(list.getAllByRole("listitem").map((i) => i.textContent)).toEqual([
        `${evil}OwnedInstalled`,
        "Second",
        "FirstInstalled",
    ]);
    expect(document.querySelector("img[onerror]")).toBeNull();
    expect(panel.getByText(/may still be yours/)).toBeTruthy();
    expect(panel.getByRole("heading", { name: "DLC (3)" })).toBeTruthy();
    await user.click(list.getByRole("button", { name: "Second" }));
    await waitFor(() => expect(backend.actions()).toEqual([{ type: "open_steam", id: 12 }]));
});

test("the list has its room before it arrives, and names join it in place", async () => {
    const { backend, panel, change } = await openPanel(loading);
    expect(await panel.findByText("Loading…")).toBeTruthy();
    expect(room()?.getAttribute("style")).toBe("--rows: 3;");
    const items = known.items.map((i) => (i.id === 12 ? { ...i, name: null } : i));
    await change({ ...known, items, awaited: true });
    const list = await panel.findByRole("list", { name: "DLC" });
    expect(list.getAttribute("aria-busy")).toBe("true");
    const before = within(list).getAllByRole("listitem");
    expect(before.map((i) => i.textContent)[1]).toBe("…");
    await change(known);
    expect(await panel.findByRole("button", { name: "Second" })).toBeTruthy();
    expect(within(list).getAllByRole("listitem")).toEqual(before);
    expect(list.getAttribute("aria-busy")).toBe("false");
    expect(room()).toBeNull();
    expect(backend.args("get_dlc")).toEqual([{ id: 1 }, { id: 1 }, { id: 1 }]);
});

test("a long list keeps room for as many rows as it shows", async () => {
    const { panel } = await openPanel(loading, 300);
    await panel.findByText("Loading…");
    expect(room()?.getAttribute("style")).toBe("--rows: 8;");
});

test("the list is one stop for Tab, and the arrow keys move in it", async () => {
    const { user, panel } = await openPanel(known);
    const button = (name: string) => panel.getByRole("button", { name });
    await panel.findByRole("list", { name: "DLC" });
    const stops = () => ["Second", "First", evil].filter((n) => button(n).tabIndex === 0);
    expect(stops()).toEqual([evil]);
    button(evil).focus();
    for (const [key, name] of [
        ["{ArrowDown}", "Second"],
        ["{ArrowDown}", "First"],
        ["{ArrowDown}", "First"],
        ["{ArrowUp}", "Second"],
        ["{Home}", evil],
        ["{ArrowUp}", evil],
        ["{End}", "First"],
        ["x", "First"],
    ] as const) {
        await user.keyboard(key);
        expect(document.activeElement, key).toBe(button(name));
        expect(stops(), key).toEqual([name]);
    }
});

test("a collapsed list is not read, and a game without DLC says so", async () => {
    const none: DlcList = { items: [], note: "No DLC here", hints: [], awaited: false };
    const { backend, user, panel, change } = await openPanel(none, 0);
    expect(await panel.findByText("No DLC here")).toBeTruthy();
    expect(room()).toBeNull();
    await user.click(panel.getByRole("heading", { name: "DLC" }));
    await waitFor(() => expect(panel.queryByText("No DLC here")).toBeNull());
    await change(none);
    expect(backend.args("get_dlc")).toHaveLength(1);
});

test("a list that arrives after another game was opened does not replace that game's", async () => {
    const { backend, user } = await start();
    backend.replies.get_details = ({ id }) => ({
        ...sampleDetails(id),
        dlc: { count: 1, changes: 0 },
    });
    backend.replies.get_dlc = ({ id }) => ({ ...known, note: `DLC of ${id}` });
    const release = backend.hold("get_dlc");
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    await waitFor(() => expect(backend.count("get_dlc")).toBe(1));
    await user.click(screen.getByRole("gridcell", { name: "Game 2" }));
    await screen.findByText("DLC of 2");
    await act(async () => release());
    expect(screen.queryByText("DLC of 2")).toBeTruthy();
});
