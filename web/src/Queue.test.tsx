import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { expect, test } from "vitest";
import { sampleDetails, sampleRows, sampleUi } from "./test/backend";
import { start } from "./test/start";
import type { QueueChange, Row } from "./types";

const queue = (change: QueueChange) => ({ type: "queue", account: 1, change });

/** Four games, those in places with these moves. */
async function open(places: Record<number, Row["q"]>, layout: "Table" | "Cards" = "Table") {
    const rows = sampleRows(4);
    for (const row of rows) row.q = places[row.id];
    const opened = await start(sampleUi({ lang: "en", layout }), rows);
    const row = (id: number) =>
        screen.getByRole(layout === "Table" ? "row" : "option", { name: new RegExp(`Game ${id}`) });
    /** Opens the menu of a game and returns its items about the queue. */
    const menu = (id: number) => {
        fireEvent.contextMenu(row(id), { clientX: 5, clientY: 5 });
        return screen
            .getAllByRole("menuitem")
            .map((item) => item.textContent)
            .filter((text) => text?.includes("queue"));
    };
    return { ...opened, menu };
}

test("the row menu offers what can be done with the place", async () => {
    const { backend, user, menu } = await open({
        1: { up: false, down: true },
        2: { up: true, down: true },
        3: { up: true, down: false },
    });
    const [up, top] = ["Move up in queue", "Move to the top of the queue"];
    const [down, remove] = ["Move down in queue", "Remove from queue"];
    const pick = (name: string) => user.click(screen.getByRole("menuitem", { name }));
    expect(menu(1)).toEqual([down, remove]);
    await pick(down);
    expect(menu(3)).toEqual([up, top, remove]);
    await pick(up);
    expect(menu(2)).toEqual([up, top, down, remove]);
    await pick(top);
    menu(2);
    await pick(remove);
    expect(menu(4)).toEqual(["Add to queue"]);
    await pick("Add to queue");
    await waitFor(() =>
        expect(backend.actions()).toEqual([
            queue({ down: 1 }),
            queue({ up: 3 }),
            queue({ top: 2 }),
            queue({ remove: [2] }),
            queue({ add: [4] }),
        ]),
    );
});

test("the menu of a card does too", async () => {
    const { menu } = await open({ 1: { up: false, down: false } }, "Cards");
    expect(menu(1)).toEqual(["Remove from queue"]);
    expect(menu(2)).toEqual(["Add to queue"]);
});

test("several selected games come into the queue in the order of the list, or leave it", async () => {
    const { backend, user, menu } = await open({ 2: { up: false, down: false } });
    const cell = (id: number) => screen.getByRole("gridcell", { name: `Game ${id}` });
    await user.click(cell(4));
    await user.keyboard("{Control>}");
    for (const id of [2, 1]) await user.click(cell(id));
    await user.keyboard("{/Control}");
    expect(menu(4)).toEqual(["Add 2 games to queue", "Remove 1 game from queue"]);
    await user.click(screen.getByRole("menuitem", { name: "Add 2 games to queue" }));
    menu(1);
    await user.click(screen.getByRole("menuitem", { name: "Remove 1 game from queue" }));
    await waitFor(() =>
        expect(backend.actions()).toEqual([queue({ add: [1, 4] }), queue({ remove: [2] })]),
    );
    // A game outside the selection is meant alone.
    expect(menu(3)).toEqual(["Add to queue"]);
});

test("the details panel adds the game to the queue and takes it out", async () => {
    const { backend, user } = await open({});
    let queued = false;
    backend.replies.get_details = ({ id }) => ({
        ...sampleDetails(Number(id)),
        queued,
        version: backend.version(),
    });
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const panel = within(await screen.findByRole("complementary", { name: /Game 1/ }));
    await user.click(panel.getByRole("button", { name: "Add to queue" }));
    queued = true;
    await act(() => backend.changed(true));
    await user.click(await panel.findByRole("button", { name: "Remove from queue" }));
    await waitFor(() =>
        expect(backend.actions()).toEqual([queue({ add: [1] }), queue({ remove: [1] })]),
    );
});
