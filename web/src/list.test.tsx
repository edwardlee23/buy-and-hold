import { act, fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { cardLayout } from "./Cards";
import { ROW_HEIGHT } from "./list";
import css from "./style.css?raw";
import { sampleRows, sampleUi } from "./test/backend";
import { start } from "./test/start";

afterEach(() => {
    vi.restoreAllMocks();
});

test("the context menu of a card can edit notes", async () => {
    const { backend, user } = await start(sampleUi({ layout: "Cards" }));
    fireEvent.contextMenu(screen.getByRole("option", { name: /Game 2/ }));
    await user.click(screen.getByRole("menuitem", { name: "編輯註記…" })); // cjk-ok: zh-TW wording
    expect(await screen.findByRole("dialog", { name: "編輯註記：Game 2" })).toBeTruthy(); // cjk-ok: zh-TW wording
    expect(backend.args("get_note")).toEqual([{ id: 2 }]);
});

test.each([
    ["a click outside", () => fireEvent.pointerDown(document.body)],
    ["scrolling", () => fireEvent.scroll(screen.getByRole("grid"))],
])("%s closes the context menu", async (_, close) => {
    await start();
    fireEvent.contextMenu(screen.getByRole("gridcell", { name: "Game 2" }));
    fireEvent.pointerDown(screen.getByRole("menuitem", { name: "編輯註記…" })); // cjk-ok: zh-TW wording
    expect(screen.getByRole("menu")).toBeTruthy();
    close();
    expect(screen.queryByRole("menu")).toBeNull();
});

test("the rows are as high in the style sheet as the list counts them", () => {
    // The first one is the whole page's; the head of the table sets its own.
    expect(css.match(/--row-height: (.+);/)?.[1]).toBe(`${ROW_HEIGHT}px`);
});

test("nothing in the details panel, a dialog or a menu is made smaller to fit", () => {
    // The field of a remark was 8 px high, and a long name in a long menu lay over the next entry.
    // There is no layout in these tests.
    expect(css).toMatch(
        /\.details > \*,\s+dialog > \*,\s+\.panel > \*,\s+\.menu > \* \{\s+flex-shrink: 0;/,
    );
});

test("releasing after dragging to select text is not a click", async () => {
    await start();
    const cell = screen.getByRole("gridcell", { name: "Game 1" });
    vi.spyOn(window, "getSelection").mockReturnValue({ isCollapsed: false } as Selection);
    fireEvent.click(cell);
    expect(screen.queryByRole("row", { selected: true })).toBeNull();
    vi.restoreAllMocks();
    fireEvent.click(cell);
    expect(screen.getByRole("row", { selected: true })).toBeTruthy();
    await screen.findByRole("complementary");
});

test("arrow keys moving off screen scroll along", async () => {
    vi.spyOn(Element.prototype, "clientHeight", "get").mockReturnValue(400);
    const { user } = await start(sampleUi(), sampleRows(100));
    const list = screen.getByRole("grid");
    act(() => list.focus());
    await user.keyboard("{ArrowDown>9/}");
    expect(list.getAttribute("aria-activedescendant")).toBe("game-9");
    // The bottom of row 9 is at header row 28 + 9 × 50.
    expect(list.scrollTop).toBe(78);
    await user.keyboard("{Home}");
    expect(list.scrollTop).toBe(0);
});

test("column widths are sent as integers", async () => {
    const { backend } = await start();
    const grip = document.querySelectorAll(".grip")[1] as HTMLElement;
    // Pointer events in jsdom carry no coordinates.
    const drag = (type: string, x: number) =>
        fireEvent(grip, new MouseEvent(type, { bubbles: true, clientX: x }));
    vi.spyOn(MouseEvent.prototype, "clientX", "get").mockReturnValueOnce(0).mockReturnValue(10.4);
    drag("pointerdown", 0);
    drag("pointermove", 10);
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    const [sent] = backend.actions();
    expect(sent?.type === "column_widths" && sent.widths).toEqual({ name: 270 });
});

test("the status column hints the comment; the score column fetches its details on hover", async () => {
    const { backend } = await start(sampleUi(), sampleRows(1));
    expect(screen.getByRole("gridcell", { name: "想玩＊" }).title).toBe("Recommended by a friend"); // cjk-ok: zh-TW sample state
    const score = screen.getByRole("gridcell", { name: "72" });
    expect(score.title).toBe("");
    fireEvent.pointerEnter(score);
    await waitFor(() => expect(score.title).toBe("好評（信賴修正）：90 分 × 權重 4")); // cjk-ok: zh-TW sample state
    expect(backend.args("explain")).toEqual([{ id: 1 }]);
});

test("a double click on the thumbnail does not open the notes dialog", async () => {
    const { backend, user } = await start();
    await user.dblClick(screen.getByRole("button", { name: "在 Steam 收藏庫開啟Game 1" })); // cjk-ok: zh-TW wording
    // Double-click another row too, to be sure the first one read no notes.
    await user.dblClick(screen.getByRole("gridcell", { name: "Game 2" }));
    await screen.findByRole("dialog");
    expect(backend.args("get_note")).toEqual([{ id: 2 }]);
});

test("with focus on a column title button, Enter presses only that button", async () => {
    const { backend, user } = await start();
    const row = screen.getAllByRole("row")[1] as HTMLElement;
    fireEvent.click(row, { ctrlKey: true });
    act(() => screen.getByRole("button", { name: /^名稱/ }).focus()); // cjk-ok: zh-TW wording
    await user.keyboard("{Enter}");
    await waitFor(() =>
        expect(backend.actions()).toEqual([{ type: "header", field: "Name", shift: false }]),
    );
    expect(backend.count("get_details")).toBe(0);
});

test("after a click on the thumbnail, focus is on the list and the arrow keys keep going", async () => {
    const { backend, user } = await start(sampleUi(), sampleRows(100));
    const list = screen.getByRole("grid");
    await user.click(screen.getByRole("button", { name: "在 Steam 收藏庫開啟Game 1" })); // cjk-ok: zh-TW wording
    await waitFor(() => expect(backend.actions()).toEqual([{ type: "open_thumb", id: 1 }]));
    expect(document.activeElement).toBe(list);
    await user.keyboard("{ArrowDown>40/}");
    expect(list.getAttribute("aria-activedescendant")).toBe("game-40");
    expect(document.activeElement).toBe(list);
});

test.each(["Table", "Cards"] as const)("Tab from the list skips the games: %s", async (layout) => {
    const { user } = await start(sampleUi({ layout }), sampleRows(5));
    const list = screen.getByRole(layout === "Table" ? "grid" : "listbox");
    act(() => list.focus());
    await user.keyboard("{ArrowDown}{Enter}");
    const panel = await screen.findByRole("complementary");
    // The number of column titles in the table is fixed; the image's has a grip instead of a button.
    const heads = list.querySelectorAll(".sort, .grip[tabindex='0']").length;
    for (let i = 0; i <= heads; i++) {
        expect(panel.contains(document.activeElement)).toBe(false);
        await user.tab();
    }
    expect(panel.contains(document.activeElement)).toBe(true);
});

/**
 * A menu called up by keyboard: the browser sends it to the focused element, and button is not 2,
 * the right mouse button.
 */
const menuKey = (el: HTMLElement) => fireEvent.contextMenu(el, { button: -1 });

test.each([
    ["Table", "grid", "ArrowDown", 100, 28 + 2.5 * 50],
    // Three per row; game 3 is at the right end of the first row.
    ["Cards", "listbox", "ArrowRight", (800 / 3) * 2 + 100, null],
] as const)("the menu key opens the menu by the game: %s", async (layout, role, key, left, top) => {
    vi.spyOn(Element.prototype, "clientWidth", "get").mockReturnValue(800);
    vi.spyOn(Element.prototype, "clientHeight", "get").mockReturnValue(800);
    const { backend, user } = await start(sampleUi({ layout }), sampleRows(100));
    const list = screen.getByRole(role);
    act(() => list.focus());
    expect(menuKey(list)).toBe(true);
    await user.keyboard(`{${key}>3/}`);
    expect(menuKey(list)).toBe(false);
    const menu = await screen.findByRole("menu");
    const { rowHeight } = cardLayout(800, 76);
    expect(Number.parseFloat(menu.style.left)).toBeCloseTo(left);
    expect(Number.parseFloat(menu.style.top)).toBeCloseTo(top ?? 10 + rowHeight / 2);
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("menu")).toBeNull();
    expect(document.activeElement).toBe(list);
    menuKey(list);
    await user.click(await screen.findByRole("menuitem", { name: "在 Steam 應用程式開啟" })); // cjk-ok: zh-TW wording
    await waitFor(() => expect(backend.actions()).toEqual([{ type: "open_steam", id: 3 }]));
    expect(document.activeElement).toBe(list);
});

test("when the current game is scrolled off screen, the menu key scrolls it back first", async () => {
    vi.spyOn(Element.prototype, "clientHeight", "get").mockReturnValue(400);
    const { user } = await start(sampleUi(), sampleRows(100));
    const list = screen.getByRole("grid");
    act(() => list.focus());
    await user.keyboard("{ArrowDown>3/}");
    list.scrollTop = 3000;
    fireEvent.scroll(list);
    const frames = vi.spyOn(window, "requestAnimationFrame").mockReturnValue(0);
    menuKey(list);
    await act(async () => {});
    // The browser sends scroll events just before the next paint, then calls the
    // requestAnimationFrame callbacks.
    fireEvent.scroll(list);
    act(() => frames.mock.calls.at(-1)?.[0](0));
    const menu = screen.getByRole("menu");
    expect(list.scrollTop).toBe(100);
    expect(menu.style.top).toBe("53px");
});

test("neither a right click on empty list space nor the menu key with focus on a column title opens the menu of a game", async () => {
    const { user } = await start();
    const list = screen.getByRole("grid");
    act(() => list.focus());
    await user.keyboard("{ArrowDown}");
    fireEvent.contextMenu(list, { button: 2 });
    menuKey(screen.getByRole("button", { name: /^名稱/ })); // cjk-ok: zh-TW wording
    await act(() => new Promise((done) => setTimeout(done, 50)));
    expect(screen.queryByRole("menuitem", { name: "編輯註記…" })).toBeNull(); // cjk-ok: zh-TW wording
});

test("the context menu moves back near the bottom right of the window", async () => {
    await start();
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockReturnValue({
        width: 180,
        height: 137,
    } as DOMRect);
    const cell = screen.getByRole("gridcell", { name: "Game 2" });
    const open = (clientX: number, clientY: number) => {
        fireEvent.contextMenu(cell, { clientX, clientY });
        const { left, top } = screen.getByRole("menu").style;
        return [left, top];
    };
    const { innerWidth, innerHeight } = window;
    expect(open(100, 50)).toEqual(["100px", "50px"]);
    expect(open(innerWidth - 5, 50)).toEqual([`${innerWidth - 180}px`, "50px"]);
    expect(open(100, innerHeight - 5)).toEqual(["100px", `${innerHeight - 137}px`]);
});
