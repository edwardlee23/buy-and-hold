import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { expect, test } from "vitest";
import { sampleRows, sampleUi } from "./test/backend";
import { start } from "./test/start";
import type { Action } from "./types";

/** A row whose text in each column names the column. */
function namedRow() {
    const [row] = sampleRows(1);
    if (!row) throw new Error("no row");
    const ids = sampleUi()
        .columns.slice(1)
        .map((c) => c.id);
    row.c = ids.map((id) => `cell ${id}`);
    Object.assign(row, { m: "the remark", s: "the mark", h: "the record" });
    return row;
}

/** What each column shows, by the title above it: the text, the tooltip, the class, the width. */
function table() {
    const grid = screen.getByRole("grid");
    const widths = grid.style.getPropertyValue("--columns").split(" ");
    const cells = [...(within(grid).getAllByRole("row")[1]?.children ?? [])] as HTMLElement[];
    const titles = within(grid).getAllByRole("columnheader");
    expect(cells).toHaveLength(titles.length);
    expect(widths).toHaveLength(titles.length);
    return titles.map((h, i) => ({
        title: (h.textContent ?? "").replace(/ [↓↑]\d+$/, ""),
        text: cells[i]?.textContent,
        hint: cells[i]?.title,
        style: cells[i]?.className,
        width: widths[i],
    }));
}

const byTitle = () => new Map(table().map((c) => [c.title, c]));
const titles = () => table().map((c) => c.title);
const open = () => screen.getByRole("button", { name: "欄位" }); // cjk-ok: zh-TW wording
const button = (name: string) => screen.getByRole("button", { name });
const up = (column: string) => button(`將「${column}」上移`); // cjk-ok: zh-TW wording
const down = (column: string) => button(`將「${column}」下移`); // cjk-ok: zh-TW wording
const box = (name: string) => screen.getByRole<HTMLInputElement>("checkbox", { name });

test("each cell stays under its own title after moving and hiding columns", async () => {
    const ui = sampleUi();
    const { backend, user } = await start(ui, [namedRow()]);
    const before = byTitle();
    for (const c of ui.columns.slice(1).filter((c) => c.shown)) {
        expect(before.get(c.title)?.text).toContain(`cell ${c.id}`);
    }
    expect(before.get("價格")).toMatchObject({ hint: "cell price\nthe record" }); // cjk-ok: zh-TW sample state
    expect(before.get("狀態")?.hint).toBe("the remark"); // cjk-ok: zh-TW sample state
    expect(before.get("評價")?.style).toBe("review-positive"); // cjk-ok: zh-TW sample state
    expect(before.get("分數")?.style).toBe("score"); // cjk-ok: zh-TW sample state

    await user.click(open());
    await user.click(up("價格")); // cjk-ok: zh-TW sample state
    await user.click(up("價格")); // cjk-ok: zh-TW sample state
    await user.click(down("分數")); // cjk-ok: zh-TW sample state
    await user.click(up("評價")); // cjk-ok: zh-TW sample state
    await user.click(box("標籤")); // cjk-ok: zh-TW sample state
    expect(backend.actions()).toEqual([
        { type: "move_column", id: "price", up: true },
        { type: "move_column", id: "price", up: true },
        { type: "move_column", id: "score", up: false },
        { type: "move_column", id: "rating", up: true },
        { type: "show_column", id: "tags", shown: false },
    ]);
    await act(() => backend.changed(false));
    await waitFor(() => expect(titles()).not.toContain("標籤")); // cjk-ok: zh-TW sample state
    expect(titles().slice(0, 4)).toEqual(["縮圖", "名稱", "評價", "分數"]); // cjk-ok: zh-TW sample state
    expect(titles().slice(-4)).toEqual(["價格", "自評", "自訂標籤", "折扣"]); // cjk-ok: zh-TW sample state
    for (const c of table()) expect(c).toEqual(before.get(c.title));

    await user.click(button("重設")); // cjk-ok: zh-TW wording
    await act(() => backend.changed(false));
    await waitFor(() => expect(titles()).toEqual([...before.keys()]));
});

test("the cards show the same values whatever the order of the columns", async () => {
    const ui = sampleUi({ layout: "Cards" });
    ui.columns.reverse();
    await start(ui, [namedRow()]);
    const card = screen.getByRole("option", { name: /^cell name/ });
    expect(card.textContent).toContain("cell score");
    expect(card.textContent).toContain("cell rating");
    expect(card.textContent).toContain("cell status");
    // There is nothing to choose for the cards.
    expect(screen.queryByRole("button", { name: "欄位" })).toBeNull(); // cjk-ok: zh-TW wording
});

test("a width belongs to its column: it moves along and comes back after hiding", async () => {
    const ui = sampleUi();
    ui.columns = ui.columns.map((c) => ({ ...c, width: c.id === "tags" ? 333 : null }));
    const { backend, user } = await start(ui, [namedRow()]);
    const width = () => byTitle().get("標籤")?.width; // cjk-ok: zh-TW sample state
    expect(width()).toBe("333px");
    await user.click(open());
    await user.click(down("標籤")); // cjk-ok: zh-TW sample state
    await act(() => backend.changed(false));
    await waitFor(() => expect(titles()[4]).toBe("標籤")); // cjk-ok: zh-TW sample state
    expect(width()).toBe("333px");
    await user.click(box("標籤")); // cjk-ok: zh-TW sample state
    await act(() => backend.changed(false));
    await waitFor(() => expect(width()).toBeUndefined());
    // Dragging another column sends the hidden one's width too.
    const grip = screen.getByRole("columnheader", { name: "名稱" }).querySelector(".grip"); // cjk-ok: zh-TW sample state
    fireEvent.pointerDown(grip as Element, { clientX: 100 });
    fireEvent.pointerMove(grip as Element, { clientX: 120 });
    const widths = { name: 280, tags: 333 };
    await waitFor(() =>
        expect(backend.actions().at(-1)).toEqual({ type: "column_widths", widths }),
    );
    // The press outside closed the menu.
    await user.click(open());
    await user.click(box("標籤")); // cjk-ok: zh-TW sample state
    await act(() => backend.changed(false));
    await waitFor(() => expect(width()).toBe("333px"));
});

test("the image and the name cannot be hidden or moved, and the ends cannot be passed", async () => {
    const { backend, user } = await start();
    await user.click(open());
    const fixed = ["縮圖", "名稱"]; // cjk-ok: zh-TW sample state
    for (const name of fixed) {
        expect(box(name).checked).toBe(true);
        expect(box(name).disabled).toBe(true);
        expect(screen.queryByRole("button", { name: new RegExp(`「${name}」`) })).toBeNull(); // cjk-ok: zh-TW wording
    }
    await user.click(up("分數")); // cjk-ok: zh-TW sample state
    await user.click(down("佇列")); // cjk-ok: zh-TW sample state
    expect(up("分數").getAttribute("aria-disabled")).toBe("true"); // cjk-ok: zh-TW sample state
    expect(down("分數").getAttribute("aria-disabled")).toBe("false"); // cjk-ok: zh-TW sample state
    expect(backend.actions()).toEqual([]);
});

test("the menu works with the keyboard, and the focus stays on the button of a moved column", async () => {
    const { backend, user } = await start();
    act(() => open().focus());
    await user.keyboard("{Enter}");
    await user.tab();
    expect(document.activeElement).toBe(box("分數")); // cjk-ok: zh-TW sample state
    await user.keyboard(" ");
    await act(() => backend.changed(false));
    await waitFor(() => expect(box("分數").checked).toBe(false)); // cjk-ok: zh-TW sample state
    act(() => up("評價").focus()); // cjk-ok: zh-TW sample state
    await user.keyboard("{Enter}");
    await act(() => backend.changed(false));
    await waitFor(() => expect(titles()[2]).toBe("評價")); // cjk-ok: zh-TW sample state
    await user.keyboard("{Enter}");
    // At the top now: the button keeps the focus and does nothing.
    await act(() => backend.changed(false));
    await waitFor(() => expect(up("評價").getAttribute("aria-disabled")).toBe("true")); // cjk-ok: zh-TW sample state
    expect(document.activeElement).toBe(up("評價")); // cjk-ok: zh-TW sample state
    await user.keyboard("{Enter}");
    expect(backend.actions()).toHaveLength(3);
    await user.keyboard("{Escape}");
    expect(document.activeElement).toBe(open());
});

test("a column is hidden from its title, and the focus goes to the list", async () => {
    const { backend, user } = await start();
    const title = screen.getByRole("button", { name: /^時數/ }); // cjk-ok: zh-TW sample state
    act(() => title.focus());
    fireEvent.contextMenu(title);
    const item = screen.getByRole("menuitem", { name: "隱藏此欄" }); // cjk-ok: zh-TW wording
    expect(document.activeElement).toBe(item);
    await user.keyboard("{Enter}");
    expect(backend.actions()).toEqual([{ type: "show_column", id: "playtime", shown: false }]);
    await act(() => backend.changed(false));
    await waitFor(() => expect(titles()).not.toContain("時數")); // cjk-ok: zh-TW sample state
    expect(screen.queryByRole("menu")).toBeNull();
    expect(document.activeElement).toBe(screen.getByRole("grid"));

    // A column that is always shown can only change its width.
    fireEvent.contextMenu(screen.getByRole("columnheader", { name: "名稱" })); // cjk-ok: zh-TW sample state
    expect(screen.getAllByRole("menuitem").map((i) => i.textContent)).toEqual(["調整欄寬（← →）"]); // cjk-ok: zh-TW wording
});

test("a width changes with keys only: from the menu of the title to its grip and back", async () => {
    const { backend, user } = await start();
    const title = screen.getByRole("button", { name: "標籤" }); // cjk-ok: zh-TW sample state
    act(() => title.focus());
    fireEvent.contextMenu(title);
    await user.keyboard("{ArrowDown}{Enter}");
    const grip = screen.getByRole("separator", { name: "「標籤」的欄寬" }); // cjk-ok: zh-TW wording
    expect(document.activeElement).toBe(grip);
    expect(grip.getAttribute("aria-orientation")).toBe("vertical");
    const value = () => ["now", "min", "max"].map((k) => grip.getAttribute(`aria-value${k}`));
    expect(value()).toEqual(["240", "50", "2000"]);
    await user.keyboard("{ArrowRight}{ArrowRight}{ArrowRight}{ArrowLeft}");
    expect(value()[0]).toBe("260");
    expect(byTitle().get("標籤")?.width).toBe("260px"); // cjk-ok: zh-TW sample state
    // Saved like a dragged width: only what the user chose, once the keys pause.
    const widths = { tags: 260 };
    await waitFor(() => expect(backend.actions()).toEqual([{ type: "column_widths", widths }]));
    // The keys of the webview and of the list still work.
    expect(fireEvent.keyDown(grip, { key: "ArrowLeft", altKey: true })).toBe(true);
    expect(value()[0]).toBe("260");
    await user.tab({ shift: true });
    expect(document.activeElement).toBe(title);
});

test("the keys stop at the same widths as the pointer", async () => {
    const ui = sampleUi();
    const near: Record<string, number> = { tags: 55, name: 1995 };
    ui.columns = ui.columns.map((c) => ({ ...c, width: near[c.id] ?? null }));
    await start(ui);
    const grip = (column: string) => screen.getByRole("separator", { name: `「${column}」的欄寬` }); // cjk-ok: zh-TW wording
    const now = (column: string) => grip(column).getAttribute("aria-valuenow");
    fireEvent.keyDown(grip("標籤"), { key: "ArrowLeft" }); // cjk-ok: zh-TW sample state
    expect(now("標籤")).toBe("50"); // cjk-ok: zh-TW sample state
    fireEvent.keyDown(grip("名稱"), { key: "ArrowRight" }); // cjk-ok: zh-TW sample state
    expect(now("名稱")).toBe("2000"); // cjk-ok: zh-TW sample state
    fireEvent.pointerDown(grip("名稱"), { clientX: 100 }); // cjk-ok: zh-TW sample state
    fireEvent.pointerMove(grip("名稱"), { clientX: 900 }); // cjk-ok: zh-TW sample state
    expect(now("名稱")).toBe("2000"); // cjk-ok: zh-TW sample state
});

test("Tab stops once per column, and a press on a grip leaves the focus on the list", async () => {
    const { user } = await start();
    const grid = screen.getByRole("grid");
    act(() => grid.focus());
    const stops: string[] = [];
    const shown = sampleUi().columns.filter((c) => c.shown);
    for (const _ of shown) {
        await user.tab();
        stops.push(document.activeElement?.closest("[role=columnheader]")?.ariaLabel ?? "");
    }
    expect(stops).toEqual(shown.map((c) => c.title));
    await user.pointer({
        keys: "[MouseLeft]",
        target: screen.getAllByRole("separator")[1] as Element,
    });
    expect(document.activeElement).toBe(grid);
});

test("the keys go past the width that the column had by default", async () => {
    const ui = sampleUi({ lang: "en" });
    ui.columns = ui.columns.map((c) => (c.id === "released" ? { ...c, title: "Release date" } : c));
    const { backend } = await start(ui);
    const grip = screen.getByRole("separator", { name: "Width of Release date" });
    const saved: Action[] = [];
    for (const width of [130, 120, 110]) {
        fireEvent.keyDown(grip, { key: "ArrowLeft" });
        saved.push({ type: "column_widths", widths: { released: width } });
        // The state with the saved width has replaced what the keys set.
        await waitFor(() => expect(backend.actions()).toEqual(saved));
        await act(() => backend.changed(false));
        await act(() => new Promise((done) => setTimeout(done, 100)));
        expect(grip.getAttribute("aria-valuenow")).toBe(String(width));
    }
});
