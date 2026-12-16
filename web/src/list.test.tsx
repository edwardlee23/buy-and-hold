import { act, fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { cardLayout } from "./Cards";
import { sampleRows, sampleUi } from "./test/backend";
import { start } from "./test/start";

afterEach(() => {
    vi.restoreAllMocks();
});

test("卡片的右鍵選單可以編輯註記", async () => {
    const { backend, user } = await start(sampleUi({ layout: "Cards" }));
    fireEvent.contextMenu(screen.getByRole("option", { name: /遊戲 2/ }));
    await user.click(screen.getByRole("menuitem", { name: "編輯註記…" }));
    expect(await screen.findByRole("dialog", { name: "編輯註記：遊戲 2" })).toBeTruthy();
    expect(backend.args("get_note")).toEqual([{ id: 2 }]);
});

test.each([
    ["點外面", () => fireEvent.pointerDown(document.body)],
    ["捲動", () => fireEvent.scroll(screen.getByRole("grid"))],
])("%s會關閉右鍵選單", async (_, close) => {
    await start();
    fireEvent.contextMenu(screen.getByRole("gridcell", { name: "遊戲 2" }));
    fireEvent.pointerDown(screen.getByRole("menuitem", { name: "編輯註記…" }));
    expect(screen.getByRole("menu")).toBeTruthy();
    close();
    expect(screen.queryByRole("menu")).toBeNull();
});

test("拖曳選取文字後放開不算點擊", async () => {
    await start();
    const cell = screen.getByRole("gridcell", { name: "遊戲 1" });
    vi.spyOn(window, "getSelection").mockReturnValue({ isCollapsed: false } as Selection);
    fireEvent.click(cell);
    expect(screen.queryByRole("row", { selected: true })).toBeNull();
    vi.restoreAllMocks();
    fireEvent.click(cell);
    expect(screen.getByRole("row", { selected: true })).toBeTruthy();
    await screen.findByRole("complementary");
});

test("方向鍵移到畫面外時跟著捲動", async () => {
    vi.spyOn(Element.prototype, "clientHeight", "get").mockReturnValue(400);
    const { user } = await start(sampleUi(), sampleRows(100));
    const list = screen.getByRole("grid");
    act(() => list.focus());
    await user.keyboard("{ArrowDown>9/}");
    expect(list.getAttribute("aria-activedescendant")).toBe("game-9");
    // 第 9 列的底端在標題列 28 + 9 × 50 的位置。
    expect(list.scrollTop).toBe(78);
    await user.keyboard("{Home}");
    expect(list.scrollTop).toBe(0);
});

test("欄寬以整數送出", async () => {
    const { backend } = await start();
    const grip = document.querySelectorAll(".grip")[1] as HTMLElement;
    // jsdom 的指標事件不帶座標。
    const drag = (type: string, x: number) =>
        fireEvent(grip, new MouseEvent(type, { bubbles: true, clientX: x }));
    vi.spyOn(MouseEvent.prototype, "clientX", "get").mockReturnValueOnce(0).mockReturnValue(10.4);
    drag("pointerdown", 0);
    drag("pointermove", 10);
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    const [sent] = backend.actions();
    expect(sent?.type === "column_widths" && sent.widths[1]).toBe(270);
});

test("狀態欄提示備註，分數欄移上去才取得明細", async () => {
    const { backend } = await start(sampleUi(), sampleRows(1));
    expect(screen.getByRole("gridcell", { name: "想玩＊" }).title).toBe("朋友推薦");
    const score = screen.getByRole("gridcell", { name: "72" });
    expect(score.title).toBe("");
    fireEvent.pointerEnter(score);
    await waitFor(() => expect(score.title).toBe("好評（信賴修正）：90 分 × 權重 4"));
    expect(backend.args("explain")).toEqual([{ id: 1 }]);
});

test("雙擊縮圖不開註記視窗", async () => {
    const { backend, user } = await start();
    await user.dblClick(screen.getByRole("button", { name: "在 Steam 應用程式開啟遊戲 1" }));
    // 再雙擊另一列，確定前面那次沒有讀取註記。
    await user.dblClick(screen.getByRole("gridcell", { name: "遊戲 2" }));
    await screen.findByRole("dialog");
    expect(backend.args("get_note")).toEqual([{ id: 2 }]);
});

test("焦點在欄標題的按鈕時，Enter 只按那個按鈕", async () => {
    const { backend, user } = await start();
    const row = screen.getAllByRole("row")[1] as HTMLElement;
    fireEvent.click(row, { ctrlKey: true });
    act(() => screen.getByRole("button", { name: /^名稱/ }).focus());
    await user.keyboard("{Enter}");
    await waitFor(() =>
        expect(backend.actions()).toEqual([{ type: "header", field: "Name", shift: false }]),
    );
    expect(backend.count("get_details")).toBe(0);
});

test("點縮圖後焦點在清單，方向鍵可以一直走", async () => {
    const { backend, user } = await start(sampleUi(), sampleRows(100));
    const list = screen.getByRole("grid");
    await user.click(screen.getByRole("button", { name: "在 Steam 應用程式開啟遊戲 1" }));
    await waitFor(() => expect(backend.actions()).toEqual([{ type: "open_steam", id: 1 }]));
    expect(document.activeElement).toBe(list);
    await user.keyboard("{ArrowDown>40/}");
    expect(list.getAttribute("aria-activedescendant")).toBe("game-40");
    expect(document.activeElement).toBe(list);
});

test.each(["Table", "Cards"] as const)("從清單按 Tab 不會停在遊戲上：%s", async (layout) => {
    const { user } = await start(sampleUi({ layout }), sampleRows(5));
    const list = screen.getByRole(layout === "Table" ? "grid" : "listbox");
    act(() => list.focus());
    await user.keyboard("{ArrowDown}{Enter}");
    const panel = await screen.findByRole("complementary");
    // 表格的欄標題按鈕數量固定。
    const heads = list.querySelectorAll(".sort").length;
    for (let i = 0; i <= heads; i++) {
        expect(panel.contains(document.activeElement)).toBe(false);
        await user.tab();
    }
    expect(panel.contains(document.activeElement)).toBe(true);
});

/** 鍵盤叫出選單時，瀏覽器送給焦點所在的元素，button 不是滑鼠右鍵的 2。 */
const menuKey = (el: HTMLElement) => fireEvent.contextMenu(el, { button: -1 });

test.each([
    ["Table", "grid", "ArrowDown", 100, 28 + 2.5 * 50],
    // 一列 3 張，第 3 款在第一列的最右邊。
    ["Cards", "listbox", "ArrowRight", (800 / 3) * 2 + 100, null],
] as const)("選單鍵在目前這一款旁開右鍵選單：%s", async (layout, role, key, left, top) => {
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
    await user.click(await screen.findByRole("menuitem", { name: "在 Steam 應用程式開啟" }));
    await waitFor(() => expect(backend.actions()).toEqual([{ type: "open_steam", id: 3 }]));
    expect(document.activeElement).toBe(list);
});

test("目前這一款捲到畫面外時，選單鍵先捲回來", async () => {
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
    // 瀏覽器在下一次繪製前才送出捲動的事件，接著呼叫 requestAnimationFrame 的函式。
    fireEvent.scroll(list);
    act(() => frames.mock.calls.at(-1)?.[0](0));
    const menu = screen.getByRole("menu");
    expect(list.scrollTop).toBe(100);
    expect(menu.style.top).toBe("53px");
});

test("在清單空白處按滑鼠右鍵、焦點在欄標題時按選單鍵，都不開選單", async () => {
    const { user } = await start();
    const list = screen.getByRole("grid");
    act(() => list.focus());
    await user.keyboard("{ArrowDown}");
    fireEvent.contextMenu(list, { button: 2 });
    menuKey(screen.getByRole("button", { name: /^名稱/ }));
    await act(() => new Promise((done) => setTimeout(done, 50)));
    expect(screen.queryByRole("menu")).toBeNull();
});

test("右鍵選單靠近視窗右下角時往回移", async () => {
    await start();
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockReturnValue({
        width: 180,
        height: 137,
    } as DOMRect);
    const cell = screen.getByRole("gridcell", { name: "遊戲 2" });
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
