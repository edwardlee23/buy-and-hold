import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { expect, test } from "vitest";
import { sampleDetails, sampleRows, sampleUi } from "./test/backend";
import { start } from "./test/start";
import type { TargetEdit } from "./types";

const none: TargetEdit = {
    account: 1,
    region: "TW",
    before: "NT$ ",
    after: "",
    amount: null,
    start: 267,
};

const set = (id: number, amount: number | null, region = "TW") => ({
    type: "set_target",
    account: 1,
    id,
    region,
    amount,
});

/** Game 1 is on the wishlist, game 2 owned; targets has what the backend would send for each. */
async function open(layout: "Table" | "Cards" = "Table") {
    const rows = sampleRows(2);
    for (const row of rows) row.w = row.id === 1;
    const { backend, user } = await start(sampleUi({ lang: "en", layout }), rows);
    const targets: Record<number, TargetEdit | null> = { 1: none };
    backend.replies.get_details = ({ id }) => ({
        ...sampleDetails(Number(id)),
        target: targets[Number(id)] ?? null,
        version: backend.version(),
    });
    return { backend, user, targets };
}

/** Longer than the pause after which other fields send. */
const pause = () => act(() => new Promise((done) => setTimeout(done, 300)));

test("details: a target price is set, changed when its field is left, and cleared", async () => {
    const { backend, user, targets } = await open();
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const panel = within(await screen.findByRole("complementary"));
    const check = panel.getByRole("checkbox", { name: "Target price: at most NT$" });
    const price = () => panel.getByRole<HTMLInputElement>("spinbutton", { name: /^Target price/ });
    await user.click(check);
    await waitFor(() => expect(backend.actions()).toEqual([set(1, 267)]));
    await user.clear(price());
    await user.type(price(), "150");
    await pause();
    expect(backend.actions(), "still typing").toHaveLength(1);
    await user.tab();
    await waitFor(() => expect(backend.actions()).toEqual([set(1, 267), set(1, 150)]));
    targets[1] = { ...none, amount: 150 };
    await act(() => backend.changed(true));
    expect(price().value).toBe("150");
    await user.click(check);
    await waitFor(() => expect(backend.actions()[2]).toEqual(set(1, null)));
    // A game without a price has no target.
    await user.click(screen.getByRole("gridcell", { name: "Game 2" }));
    await screen.findByRole("complementary", { name: /Game 2/ });
    expect(screen.queryByRole("checkbox", { name: /^Target price/ })).toBeNull();
});

test("details: an amount typed before the region changed is saved for the old one", async () => {
    const { backend, user, targets } = await open();
    targets[1] = { ...none, amount: 400 };
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const price = () =>
        screen.findByRole<HTMLInputElement>("spinbutton", { name: /^Target price/ });
    await user.type(await price(), "0");
    targets[1] = { ...none, region: "US", before: "$", amount: 5 };
    await act(() => backend.changed(true));
    await waitFor(async () => expect((await price()).value).toBe("5"));
    await waitFor(() => expect(backend.actions()).toEqual([set(1, 4000)]));
});

test.each(["Table", "Cards"] as const)(
    "the menu of a wishlist game sets its target price: %s",
    async (layout) => {
        const { backend, user } = await open(layout);
        const role = layout === "Table" ? "row" : "option";
        const menu = (name: RegExp) =>
            fireEvent.contextMenu(screen.getByRole(role, { name }), { clientX: 5, clientY: 5 });
        menu(/Game 2/);
        expect(screen.getByRole("menuitem", { name: "Edit note…" })).toBeTruthy();
        expect(screen.queryByRole("menuitem", { name: "Set target price…" })).toBeNull();
        await user.keyboard("{Escape}");
        menu(/Game 1/);
        await user.click(screen.getByRole("menuitem", { name: "Set target price…" }));
        const dialog = within(await screen.findByRole("dialog", { name: "Target price: Game 1" }));
        await user.click(dialog.getByRole("checkbox"));
        await waitFor(() => expect(backend.actions()).toEqual([set(1, 267)]));
        await user.type(dialog.getByRole("spinbutton"), "0");
        // Closing the dialog leaves the field.
        await user.click(dialog.getByRole("button", { name: "Close" }));
        expect(screen.queryByRole("dialog")).toBeNull();
        await waitFor(() => expect(backend.actions()).toEqual([set(1, 267), set(1, 2670)]));
    },
);

test("the target dialog closes when the account changes, and says why it cannot open", async () => {
    const { backend, user, targets } = await open();
    const pick = async () => {
        fireEvent.contextMenu(screen.getByRole("row", { name: /Game 1/ }));
        await user.click(screen.getByRole("menuitem", { name: "Set target price…" }));
    };
    await pick();
    await screen.findByRole("dialog");
    backend.state.ui.account = 2;
    await act(() => backend.changed(false));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    targets[1] = null;
    backend.replies.get_details = () => ({
        ...sampleDetails(1),
        note: null,
        note_problem: "The notes could not be read",
    });
    await pick();
    expect((await screen.findByRole("alert")).textContent).toContain("The notes could not be read");
});

test("the line above the list says how many games reached their target price", async () => {
    const { backend } = await open();
    const text = "2 games have reached your target price since the last start";
    expect(screen.queryByText(text)).toBeNull();
    backend.state.ui.reached = text;
    await act(() => backend.changed(false));
    expect(await screen.findByText(text)).toBeTruthy();
});

test("details: closing the window sends the amount being typed", async () => {
    const { backend, user, targets } = await open();
    targets[1] = { ...none, amount: 400 };
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const price = await screen.findByRole("spinbutton", { name: /^Target price/ });
    await user.clear(price);
    await user.type(price, "150");
    await act(() => backend.closing());
    await waitFor(() => expect(backend.count("finish_close")).toBe(1));
    expect(backend.actions()).toEqual([set(1, 150)]);
});

test("the target dialog does not come back with its old contents when the account does", async () => {
    const { backend, user } = await open();
    fireEvent.contextMenu(screen.getByRole("row", { name: /Game 1/ }));
    await user.click(screen.getByRole("menuitem", { name: "Set target price…" }));
    await screen.findByRole("dialog");
    for (const [id, name] of [
        [2, "Account B"],
        [1, "Account A"],
    ] as const) {
        backend.state.ui.account = id;
        await act(() => backend.changed(false));
        await screen.findByDisplayValue(name);
        expect(screen.queryByRole("dialog")).toBeNull();
    }
});

test("the target dialog opens with the amount just typed in the details panel", async () => {
    const { backend, user, targets } = await open();
    targets[1] = { ...none, amount: 400 };
    backend.replies.act = ({ action }) => {
        if (action.type === "set_target") targets[1] = { ...none, amount: action.amount };
        return { version: backend.version(), ok: true };
    };
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const price = await screen.findByRole("spinbutton", { name: /^Target price/ });
    // Without a pause, after which the amount would be sent anyway.
    fireEvent.change(price, { target: { value: "150" } });
    fireEvent.blur(price);
    fireEvent.contextMenu(screen.getByRole("row", { name: /Game 1/ }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Set target price…" }));
    const dialog = within(await screen.findByRole("dialog", { name: "Target price: Game 1" }));
    expect(dialog.getByRole<HTMLInputElement>("spinbutton").value).toBe("150");
});
