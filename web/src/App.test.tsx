import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, test, vi } from "vitest";
import { cardLayout } from "./Cards";
import { moveIndex, visibleRange } from "./list";
import { defaultWidth } from "./Table";
import { sampleDetails, sampleRows, sampleStats, sampleUi } from "./test/backend";
import { start } from "./test/start";

test("只建立可見範圍附近的列", async () => {
    await start(sampleUi({ count: "共 5000 款" }), sampleRows(5000));
    const rows = screen.getAllByRole("row");
    expect(rows.length).toBeGreaterThan(5);
    expect(rows.length).toBeLessThan(60);
    expect(screen.getByRole("grid").getAttribute("aria-rowcount")).toBe("5001");
});

test("可見範圍不超出清單", () => {
    expect(visibleRange(0, 500, 5000)).toEqual([0, 18]);
    expect(visibleRange(5000, 500, 5000)).toEqual([92, 118]);
    expect(visibleRange(249_500, 500, 5000)).toEqual([4982, 5000]);
    // 篩選後清單變短，捲動位置還沒跟上。
    expect(visibleRange(249_500, 500, 3)).toEqual([3, 3]);
    expect(visibleRange(0, 500, 0)).toEqual([0, 0]);
});

test("Steam 來的文字當純文字顯示", async () => {
    const rows = sampleRows(1);
    const evil = '<img src="x" onerror="alert(1)">';
    if (rows[0]) rows[0].c[0] = evil;
    await start(sampleUi(), rows);
    expect(screen.getByRole("gridcell", { name: evil })).toBeTruthy();
    expect(document.querySelector("img[onerror]")).toBeNull();
});

test("點欄標題送出欄位與 Shift 狀態", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("button", { name: "分數" }));
    await user.keyboard("{Shift>}");
    await user.click(screen.getByRole("button", { name: "時數" }));
    await user.keyboard("{/Shift}");
    expect(backend.actions()).toEqual([
        { type: "header", field: "Score", shift: false },
        { type: "header", field: "Playtime", shift: true },
    ]);
    expect(screen.getByRole("button", { name: "評價 ↓1" })).toBeTruthy();
});

test("排序列的移動、方向、移除與加一層", async () => {
    const { backend, user } = await start();
    const first = within(screen.getByRole("group", { name: "好評%" }));
    await user.click(first.getByTitle("往後移"));
    await user.click(first.getByTitle("切換方向"));
    await user.click(first.getByTitle("移除這一層"));
    await user.click(screen.getByRole("button", { name: "+ 加一層" }));
    const panel = screen.getByRole("button", { name: "+ 加一層" }).nextElementSibling;
    await user.click(within(panel as HTMLElement).getByRole("button", { name: "分數" }));
    const second = within(screen.getByRole("group", { name: "名稱" }));
    await user.click(second.getByTitle("往前移"));
    expect(backend.actions()).toEqual([
        { type: "move_sort", field: "Rating", forward: false },
        { type: "flip_sort", field: "Rating" },
        { type: "remove_sort", field: "Rating" },
        { type: "add_sort", field: "Score" },
        { type: "move_sort", field: "Name", forward: true },
    ]);
});

test("連續打字只送出最後的搜尋文字，期間畫面不跳回舊值", async () => {
    const { backend, user } = await start();
    const input = screen.getByRole("searchbox", { name: "搜尋名稱" }) as HTMLInputElement;
    await user.type(input, "portal");
    // 打字途中背景抓取也會更新狀態。
    await act(() => backend.changed(false));
    expect(input.value).toBe("portal");
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    expect(backend.actions()[0]).toMatchObject({
        type: "filter",
        filter: { name_query: "portal" },
    });

    // 後端的值（例如切換檢視後）到達就換成它。
    const ui = sampleUi();
    backend.state.ui = { ...ui, filter: { ...ui.filter, name_query: "half" } };
    await act(() => backend.changed(false));
    await waitFor(() => expect(input.value).toBe("half"));
});

test("打字途中收到送出前的舊狀態，搜尋文字不掉字", async () => {
    const { backend, user } = await start();
    const input = screen.getByRole("searchbox", { name: "搜尋名稱" }) as HTMLInputElement;
    backend.state.ui.progress = "抓取中 3/9";
    const release = backend.hold("get_rows");
    await act(() => backend.changed(true));
    await user.type(input, "por");
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    await act(async () => release());
    await screen.findByText("抓取中 3/9");
    await user.type(input, "tal");
    expect(input.value).toBe("portal");
    await waitFor(() => expect(backend.actions()).toHaveLength(2));
    expect(backend.state.ui.filter.name_query).toBe("portal");
});

test("連續送出兩次時，只有最後一次的結果能取代輸入", async () => {
    const { backend, user } = await start();
    const input = screen.getByRole("searchbox", { name: "搜尋名稱" }) as HTMLInputElement;
    const release = backend.hold("act");
    await user.type(input, "por");
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    await user.type(input, "tal");
    await act(async () => release());
    await act(() => backend.changed(false));
    expect(input.value).toBe("portal");
    await waitFor(() => expect(backend.state.ui.filter.name_query).toBe("portal"));
    expect(input.value).toBe("portal");
});

test("數值條件：勾選帶預設值，超出範圍的數字換回原值", async () => {
    const ui = sampleUi();
    const { backend, user } = await start({ ...ui, filter: { ...ui.filter, min_rating: 80 } });
    await user.click(screen.getByRole("button", { name: "更多篩選…" }));
    const input = screen.getByRole("spinbutton", { name: "好評率至少（%）" }) as HTMLInputElement;
    fireEvent.change(input, { target: { value: "300" } });
    fireEvent.blur(input);
    expect(input.value).toBe("80");
    await user.click(screen.getByRole("checkbox", { name: "價格至多 NT$" }));
    await waitFor(() =>
        expect(backend.actions()).toEqual([
            { type: "filter", filter: { min_rating: 80 } },
            { type: "filter", filter: { price_max: 300 } },
        ]),
    );
});

test("收到變更通知才重取列", async () => {
    const { backend } = await start();
    const before = backend.count("get_rows");
    backend.state.ui = sampleUi({ progress: "抓取中 3/9" });
    await act(() => backend.changed(false));
    await screen.findByText("抓取中 3/9");
    expect(backend.count("get_rows")).toBe(before);
    backend.state.rows = sampleRows(1);
    await act(() => backend.changed(true));
    await waitFor(() => expect(screen.queryByText("遊戲 2")).toBeNull());
});

test("讀取清單失敗後，下一次更新會重新讀取清單", async () => {
    const { backend } = await start();
    const reply = backend.replies.get_rows as () => unknown;
    backend.replies.get_rows = () => {
        throw "讀取失敗";
    };
    backend.state.rows = sampleRows(1);
    await act(() => backend.changed(true));
    expect((await screen.findByRole("alert")).textContent).toContain("讀取失敗");
    backend.replies.get_rows = reply;
    await act(() => backend.changed(false));
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
    expect(screen.queryByText("遊戲 2")).toBeNull();
});

test("讀取失敗期間收到的更新不會漏掉", async () => {
    const { backend } = await start();
    const reply = backend.replies.get_rows as () => unknown;
    let fail = () => {};
    backend.replies.get_rows = () =>
        new Promise((_, reject) => {
            fail = () => reject("讀取失敗");
        });
    await act(() => backend.changed(true));
    backend.replies.get_rows = reply;
    backend.state.rows = sampleRows(1);
    await act(() => backend.changed(false));
    await act(async () => fail());
    await waitFor(() => expect(screen.queryByText("遊戲 2")).toBeNull());
    expect(screen.queryByRole("alert")).toBeNull();
});

test("不能選的收藏顯示原因，選取送出收藏", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("button", { name: "收藏：所有收藏" }));
    const disabled = screen.getByRole("button", { name: /合作/ }) as HTMLButtonElement;
    expect(disabled.disabled).toBe(true);
    expect(disabled.title).toBe("需要 API key");
    await user.click(screen.getByRole("button", { name: "解謎" }));
    expect(backend.actions()).toEqual([{ type: "collection", choice: { One: "uc-1" } }]);
});

test("檢視：切換、另存、沒修改時不能儲存", async () => {
    const { backend, user } = await start();
    const open = () => user.click(screen.getByRole("button", { name: "檢視：清庫存" }));
    await open();
    expect((screen.getByRole("button", { name: "儲存" }) as HTMLButtonElement).disabled).toBe(true);
    await user.type(screen.getByRole("textbox", { name: "檢視名稱" }), "新檢視");
    await user.click(screen.getByRole("button", { name: "另存新檢視" }));
    await user.click(screen.getByRole("button", { name: "口碑" }));
    expect(backend.actions()).toEqual([
        { type: "view", action: { SaveAs: "新檢視" } },
        { type: "view", action: { Switch: "口碑" } },
    ]);
});

test("右鍵選單的動作", async () => {
    const { backend, user } = await start();
    const menu = async (name: string) => {
        fireEvent.contextMenu(screen.getByRole("gridcell", { name: "遊戲 2" }));
        await user.click(screen.getByRole("menuitem", { name }));
        expect(screen.queryByRole("menu")).toBeNull();
    };
    await menu("強制更新這一款");
    await menu("在 Steam 應用程式開啟");
    await menu("在瀏覽器開啟商店頁");
    expect(backend.actions()).toEqual([
        { type: "force", id: 2 },
        { type: "open_steam", id: 2 },
        { type: "open_store", id: 2 },
    ]);
    await menu("編輯註記…");
    expect(await screen.findByRole("dialog", { name: "編輯註記：遊戲 2" })).toBeTruthy();
});

test("雙擊列編輯註記，關閉視窗時送出還沒存的字", async () => {
    const { backend, user } = await start();
    await user.dblClick(screen.getByRole("gridcell", { name: "遊戲 1" }));
    const dialog = await screen.findByRole("dialog");
    await user.click(within(dialog).getByRole("radio", { name: "想玩" }));
    await user.type(within(dialog).getByRole("textbox"), "好玩");
    await user.click(within(dialog).getByRole("button", { name: "關閉" }));
    await waitFor(() =>
        expect(backend.actions().at(-1)).toEqual({
            type: "save_note",
            account: 1,
            id: 1,
            change: { status: "want", text: "好玩" },
        }),
    );
});

test("註記視窗：存檔後畫面更新，輸入的文字還在", async () => {
    const { backend, user } = await start();
    await user.dblClick(screen.getByRole("gridcell", { name: "遊戲 1" }));
    const input = within(await screen.findByRole("dialog")).getByRole("textbox");
    await user.type(input, "好玩");
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    backend.state.ui.progress = "抓取中 3/9";
    await act(() => backend.changed(false));
    await screen.findByText("抓取中 3/9");
    expect((input as HTMLTextAreaElement).value).toBe("好玩");
});

test("切換帳號後關掉上一個帳號的註記視窗", async () => {
    const { backend, user } = await start();
    await user.dblClick(screen.getByRole("gridcell", { name: "遊戲 1" }));
    await screen.findByRole("dialog");
    backend.state.ui = sampleUi({ account: 2 });
    await act(() => backend.changed(true));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
});

test("切換帳號再切回來，註記視窗不會自己重開", async () => {
    const { backend, user } = await start();
    await user.dblClick(screen.getByRole("gridcell", { name: "遊戲 1" }));
    const dialog = within(await screen.findByRole("dialog"));
    await user.type(dialog.getByRole("textbox"), "新內容");
    for (const account of [2, 1]) {
        backend.state.ui = sampleUi({ account, progress: `帳號 ${account}` });
        await act(() => backend.changed(true));
        await screen.findByText(`帳號 ${account}`);
        expect(screen.queryByRole("dialog")).toBeNull();
    }
    expect(backend.actions()).toMatchObject([{ type: "save_note", change: { text: "新內容" } }]);
});

test("註記讀不到時顯示原因", async () => {
    const { backend, user } = await start();
    const reply = backend.replies.get_note as () => unknown;
    backend.replies.get_note = () => {
        throw "註記沒有讀到，無法編輯";
    };
    const edit = async () => {
        fireEvent.contextMenu(screen.getByRole("gridcell", { name: "遊戲 1" }));
        await user.click(screen.getByRole("menuitem", { name: "編輯註記…" }));
    };
    await edit();
    expect((await screen.findByRole("alert")).textContent).toContain("註記沒有讀到，無法編輯");
    backend.replies.get_note = reply;
    await edit();
    await screen.findByRole("dialog");
    expect(screen.queryByRole("alert")).toBeNull();
});

test("詳細面板的備註還沒存就開編輯視窗，先存完再讀取", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("gridcell", { name: "遊戲 1" }));
    const input = await screen.findByRole("textbox", { name: "備註" });
    const release = backend.hold("act");
    await user.type(input, "好玩");
    await user.dblClick(screen.getByRole("gridcell", { name: "遊戲 1" }));
    expect(backend.actions()).toMatchObject([{ type: "save_note", change: { text: "好玩" } }]);
    expect(backend.count("get_note")).toBe(0);
    await act(async () => release());
    await screen.findByRole("dialog");
});

test("API key：格式錯誤留在視窗，存好就關閉", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("button", { name: "API key…" }));
    const input = screen.getByLabelText("輸入新的 key") as HTMLInputElement;
    expect(input.type).toBe("password");
    backend.replies.set_key = () => {
        throw "格式不對：應為 32 個 16 進位字元";
    };
    await user.type(input, "abc{Enter}");
    expect((await screen.findByRole("alert")).textContent).toContain("格式不對");
    backend.replies.set_key = () => undefined;
    await user.click(screen.getByRole("button", { name: "儲存" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(backend.args("set_key")).toEqual([{ key: "abc" }, { key: "abc" }]);
});

test("錯誤列可以關閉", async () => {
    const { backend, user } = await start(
        sampleUi({ errors: ["網路錯誤（×2）"], dropped: "另有 1 則較早的錯誤已省略" }),
    );
    for (const b of screen.getAllByRole("button", { name: "關閉" })) await user.click(b);
    expect(backend.actions()).toEqual([
        { type: "dismiss_dropped" },
        { type: "dismiss_error", line: "網路錯誤（×2）" },
    ]);
});

test("錯誤、操作失敗與還原結果在同一個可以用鍵盤捲動的區域", async () => {
    const { backend, user } = await start(sampleUi({ errors: ["網路錯誤"] }));
    backend.replies.act = () => {
        throw new Error("沒有回應");
    };
    await user.click(screen.getByRole("button", { name: "卡片" }));
    const failure = await screen.findByText(/操作失敗/);
    const area = screen.getByRole("region", { name: "訊息" });
    expect(area.contains(failure)).toBe(true);
    expect(area.contains(screen.getByText("網路錯誤"))).toBe(true);
    expect(area.tabIndex).toBe(0);
});

test("分數設定：滑桿、預設組與標籤偏好", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("button", { name: "分數設定…" }));
    fireEvent.change(screen.getByRole("slider", { name: /好評/ }), { target: { value: "9" } });
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    await user.click(screen.getByRole("button", { name: "口碑優先" }));
    await user.click(screen.getByRole("button", { name: "移除動作" }));
    await user.selectOptions(screen.getByRole("combobox", { name: "加入標籤" }), "獨立");
    expect(backend.actions()).toEqual([
        { type: "weight", index: 0, value: 9 },
        { type: "preset", index: 1 },
        { type: "tag_pref", id: 19, pref: null },
        { type: "tag_pref", id: 492, pref: 1 },
    ]);
});

test("the current preset is matched by id and shown by its label", async () => {
    const ui = sampleUi();
    ui.score.presets = [
        { id: "balanced", label: "acclaimed" },
        { id: "acclaimed", label: "Well reviewed" },
    ];
    ui.score.preset = "acclaimed";
    const { user } = await start(ui);
    await user.click(screen.getByRole("button", { name: "分數設定…" }));
    expect(screen.getByRole("button", { name: "Well reviewed", pressed: true })).toBeTruthy();
    expect(screen.getByRole("button", { name: "acclaimed", pressed: false })).toBeTruthy();
    expect(screen.getByText("目前：Well reviewed")).toBeTruthy();
});

test("縮圖載入失敗顯示原因，版本變了再試", async () => {
    const { backend } = await start(sampleUi(), sampleRows(1));
    const button = screen.getByRole("button", { name: "在 Steam 應用程式開啟遊戲 1" });
    const image = () => button.querySelector("img");
    fireEvent.error(image() as HTMLImageElement);
    expect(button.textContent).toBe("…");
    backend.state.rows = sampleRows(1).map((r) => ({ ...r, x: true }));
    await act(() => backend.changed(true));
    await waitFor(() => expect(button.textContent).toBe("無資料"));
    backend.state.rows = sampleRows(1).map((r) => ({ ...r, t: 1 }));
    await act(() => backend.changed(true));
    await waitFor(() => expect(image()?.src).toBe("http://thumb.localhost/1?v=1"));
});

test("統計：顯示開始記錄的日期、每日圖與玩最多的遊戲", async () => {
    const { user } = await start();
    await user.click(screen.getByRole("button", { name: "統計…" }));
    const dialog = within(await screen.findByRole("dialog", { name: "近 30 天遊玩統計" }));
    expect(await dialog.findByText(/從 2026-12-01\s*開始記錄/)).toBeTruthy();
    expect(dialog.queryByText(/含更早/)).toBeNull();
    const chart = dialog.getByRole("img", { name: /最多的是 2026-12-16，2.5 小時/ });
    expect(dialog.getByText("最多：12/16，2.5 小時")).toBeTruthy();
    const bars = [...chart.querySelectorAll("span")].map((b) => b.style.height);
    expect(bars).toEqual(["40%", "0%", "100%"]);
    await user.hover(chart.children[0] as HTMLElement);
    expect(dialog.getByText("12/14：1.0 小時")).toBeTruthy();
    expect(dialog.getAllByRole("listitem")).toHaveLength(2);
});

test("統計：有時數可能含 30 天以前的時說明", async () => {
    const { backend, user } = await start();
    backend.replies.get_stats = () => ({ ...sampleStats(), earlier: true });
    await user.click(screen.getByRole("button", { name: "統計…" }));
    expect(await screen.findByText(/標示「含更早」的時數/)).toBeTruthy();
});

test("統計：還沒有紀錄時說明", async () => {
    const { backend, user } = await start();
    backend.replies.get_stats = () => ({
        since: null,
        total: "沒玩",
        earlier: false,
        days: [],
        games: [],
    });
    await user.click(screen.getByRole("button", { name: "統計…" }));
    expect(await screen.findByText(/還沒有紀錄/)).toBeTruthy();
});

test("價格欄：標示史低，提示寫明從哪天開始記錄", async () => {
    const rows = sampleRows(2);
    const hint = "記錄以來最低：NT$ 80（2026-12-10）\n從 2026-12-01 開始記錄";
    if (rows[0]) Object.assign(rows[0], { s: "史低（記錄以來）", h: hint });
    for (const r of rows) r.c[12] = "NT$ 80";
    await start(sampleUi(), rows);
    const cells = screen.getAllByRole("gridcell", { name: /NT\$ 80/ });
    expect(cells.map((c) => c.textContent)).toEqual(["史低（記錄以來）NT$ 80", "NT$ 80"]);
    expect(cells.map((c) => c.title)).toEqual([`NT$ 80\n${hint}`, "NT$ 80"]);
});

test("卡片模式：5,000 款只建立可見範圍附近的卡片，順序與表格相同", async () => {
    const { backend, user } = await start(sampleUi({ count: "共 5000 款" }), sampleRows(5000));
    await user.click(screen.getByRole("button", { name: "卡片" }));
    expect(backend.actions()).toEqual([{ type: "layout", layout: "Cards" }]);
    backend.state.ui = sampleUi({ count: "共 5000 款", layout: "Cards" });
    await act(() => backend.changed(false));
    const list = within(await screen.findByRole("listbox", { name: "遊戲清單" }));
    const cards = list.getAllByRole("option");
    expect(cards.length).toBeGreaterThan(0);
    expect(cards.length).toBeLessThan(60);
    expect(cards[0]?.getAttribute("aria-setsize")).toBe("5000");
    expect(cards.map((c) => c.title).slice(0, 2)).toEqual(["遊戲 1", "遊戲 2"]);
    expect(screen.queryByRole("grid")).toBeNull();
});

test("拖曳調整欄寬會存檔，切換顯示方式後保留", async () => {
    const { backend, user } = await start();
    const width = (title: RegExp) => {
        const titles = screen.getAllByRole("columnheader").map((h) => h.textContent ?? "");
        const columns = screen.getByRole("grid").style.getPropertyValue("--columns").split(" ");
        return columns[titles.findIndex((t) => title.test(t))];
    };
    const drag = (title: RegExp, by: number) => {
        const grip = screen.getByRole("columnheader", { name: title }).querySelector(".grip");
        fireEvent.pointerDown(grip as Element, { clientX: 100 });
        fireEvent.pointerMove(grip as Element, { clientX: 100 + by / 2 });
        fireEvent.pointerMove(grip as Element, { clientX: 100 + by });
        fireEvent(grip as Element, new Event("lostpointercapture"));
        fireEvent.pointerMove(grip as Element, { clientX: 900 });
    };
    expect(width(/^名稱/)).toBe("260px");
    drag(/^名稱/, 100);
    drag(/^時數/, -500);
    expect(width(/^名稱/)).toBe("360px");
    expect(width(/^時數/)).toBe("50px");
    for (const [label, layout] of [
        ["卡片", "Cards"],
        ["表格", "Table"],
    ] as const) {
        await user.click(screen.getByRole("button", { name: label }));
        backend.state.ui.layout = layout;
        await act(() => backend.changed(false));
        await screen.findByRole(layout === "Table" ? "grid" : "listbox");
    }
    expect(width(/^名稱/)).toBe("360px");
    expect(width(/^時數/)).toBe("50px");
    expect(backend.actions().map((a) => a.type)).toEqual(["column_widths", "layout", "layout"]);
});

test.each([
    [640, 300, "-88px"],
    [1400, 300, "0px"],
])("下拉面板不超出視窗右緣：視窗寬 %s", async (windowWidth, left, shift) => {
    vi.spyOn(document.documentElement, "clientWidth", "get").mockReturnValue(windowWidth);
    vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(420);
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue(
        new DOMRect(left, 0, 100, 20),
    );
    const { user } = await start();
    await user.click(screen.getByRole("button", { name: "更多篩選…" }));
    expect(document.querySelector<HTMLElement>(".panel")?.style.left).toBe(shift);
    vi.restoreAllMocks();
});

test("卡片大小依寬度決定", () => {
    expect(cardLayout(0, 76).columns).toBe(1);
    expect(cardLayout(699, 76).columns).toBe(2);
    expect(cardLayout(700, 76)).toMatchObject({ columns: 3, cardWidth: 220 });
});

test("方向鍵的移動不超出清單", () => {
    expect(moveIndex("ArrowDown", -1, 10, 3)).toBe(0);
    expect(moveIndex("ArrowDown", 1, 10, 3)).toBe(4);
    expect(moveIndex("ArrowDown", 8, 10, 3)).toBe(9);
    expect(moveIndex("ArrowUp", 1, 10, 3)).toBe(0);
    expect(moveIndex("ArrowRight", 2, 10, 3)).toBe(3);
    expect(moveIndex("ArrowRight", 2, 10, 1)).toBeNull();
    expect(moveIndex("End", 2, 10, 1)).toBe(9);
    expect(moveIndex("ArrowDown", -1, 0, 1)).toBeNull();
    expect(moveIndex("a", 2, 10, 1)).toBeNull();
});

test.each(["Table", "Cards"] as const)("鍵盤操作：%s", async (layout) => {
    const { user } = await start(sampleUi({ layout }), sampleRows(5));
    const list = screen.getByRole(layout === "Table" ? "grid" : "listbox", { name: "遊戲清單" });
    act(() => list.focus());
    await user.keyboard("{Enter}");
    expect(screen.queryByRole("complementary")).toBeNull();
    await user.keyboard("{ArrowDown}{ArrowDown}");
    expect(list.getAttribute("aria-activedescendant")).toBe("game-2");
    await user.keyboard("{Enter}");
    await screen.findByRole("complementary", { name: "詳細資料：遊戲 2" });
    await user.keyboard("{ArrowDown}");
    await screen.findByRole("complementary", { name: "詳細資料：遊戲 3" });
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("complementary")).toBeNull();
    expect(document.activeElement).toBe(list);
});

test.each(["Table", "Cards"] as const)("右鍵選單的鍵盤操作：%s", async (layout) => {
    const { user } = await start(sampleUi({ layout }), sampleRows(5));
    const list = screen.getByRole(layout === "Table" ? "grid" : "listbox", { name: "遊戲清單" });
    act(() => list.focus());
    await user.keyboard("{ArrowDown}");
    const open = () => fireEvent.contextMenu(document.querySelector("#game-2") as HTMLElement);
    const focused = () => document.activeElement?.textContent;
    open();
    expect(focused()).toBe("編輯註記…");
    for (const [key, name] of [
        ["ArrowDown", "強制更新這一款"],
        ["ArrowUp", "編輯註記…"],
        ["ArrowUp", "在瀏覽器開啟商店頁"],
        ["ArrowDown", "編輯註記…"],
        ["End", "在瀏覽器開啟商店頁"],
        ["Home", "編輯註記…"],
    ]) {
        await user.keyboard(`{${key}}`);
        expect(focused()).toBe(name);
    }
    expect(list.getAttribute("aria-activedescendant")).toBe("game-1");

    for (const close of [
        () => user.keyboard("{Escape}"),
        () => user.keyboard("{Tab}"),
        () => user.keyboard("{ArrowDown}{Enter}"),
        () => fireEvent.scroll(list),
        () => fireEvent.pointerDown(document.body),
    ]) {
        if (!screen.queryByRole("menu")) open();
        await close();
        expect(screen.queryByRole("menu")).toBeNull();
        expect(document.activeElement).toBe(list);
    }
    await user.keyboard("{ArrowDown}");
    expect(list.getAttribute("aria-activedescendant")).toBe("game-2");
});

test("對話框不論怎麼關閉，焦點都回到原處", async () => {
    const { backend, user } = await start();
    backend.replies.set_key = () => undefined;
    const opener = screen.getByRole("button", { name: "API key…" });
    for (const close of [
        () => user.click(screen.getByRole("button", { name: "關閉" })),
        () => user.click(screen.getByRole("button", { name: "取消" })),
        () => user.type(screen.getByLabelText("輸入新的 key"), "abc{Enter}"),
        () => act(() => (screen.getByRole("dialog") as HTMLDialogElement).close()),
    ]) {
        await user.click(opener);
        expect(screen.getByRole("dialog").contains(document.activeElement)).toBe(true);
        await close();
        await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
        expect(document.activeElement).toBe(opener);
    }
});

test("下拉選單選完後，焦點回到按鈕", async () => {
    const { user } = await start();
    const button = screen.getByRole("button", { name: "收藏：所有收藏" });
    await user.click(button);
    await user.click(screen.getByRole("button", { name: "解謎" }));
    expect(screen.queryByRole("button", { name: "解謎" })).toBeNull();
    expect(document.activeElement).toBe(button);
});

test("詳細面板：點標籤加進篩選，再點移除；直接編輯註記", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("gridcell", { name: "遊戲 1" }));
    const panel = within(await screen.findByRole("complementary"));
    expect(panel.getByText("無資料")).toBeTruthy();
    await user.click(panel.getByRole("button", { name: "獨立" }));
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    const ui = sampleUi();
    backend.state.ui = { ...ui, filter: { ...ui.filter, tag_ids: [19, 492] } };
    await act(() => backend.changed(false));
    const tag = await panel.findByRole("button", { name: "獨立", pressed: true });
    await user.click(tag);
    await waitFor(() =>
        expect(backend.actions()).toEqual([
            { type: "filter_item", item: { tag_ids: 492 }, on: true },
            { type: "filter_item", item: { tag_ids: 492 }, on: false },
        ]),
    );
    await user.click(panel.getByRole("radio", { name: "★★★" }));
    await waitFor(() => expect(backend.actions()).toHaveLength(3));
    expect(backend.actions()[2]).toEqual({
        type: "save_note",
        account: 1,
        id: 1,
        change: { rating: 3 },
    });
});

test("詳細面板：已排除的標籤看得出來，點一下改成包含", async () => {
    const ui = sampleUi();
    ui.filter.tag_excluded = [492];
    const { backend, user } = await start(ui);
    await user.click(screen.getByRole("gridcell", { name: "遊戲 1" }));
    const panel = within(await screen.findByRole("complementary"));
    await user.click(panel.getByRole("button", { name: "獨立（已排除）", pressed: false }));
    expect(panel.getByRole("button", { name: "獨立", pressed: true })).toBeTruthy();
    await waitFor(() =>
        expect(backend.actions()).toEqual([
            { type: "filter_item", item: { tag_ids: 492 }, on: true },
        ]),
    );
});

test("詳細面板：遊戲不在清單裡就關閉；選單開著時 Esc 只關選單", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("gridcell", { name: "遊戲 1" }));
    await screen.findByRole("complementary");
    await user.click(screen.getByRole("button", { name: "更多篩選…" }));
    await user.keyboard("{Escape}");
    expect(screen.getByRole("complementary")).toBeTruthy();
    backend.replies.get_details = () => null;
    await act(() => backend.changed(true));
    await waitFor(() => expect(screen.queryByRole("complementary")).toBeNull());
});

test("點縮圖只開商店頁，不開詳細面板", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("button", { name: "在 Steam 應用程式開啟遊戲 1" }));
    expect(backend.actions()).toEqual([{ type: "open_steam", id: 1 }]);
    expect(screen.queryByRole("complementary")).toBeNull();
});

test("詳細面板：只有空白的備註存成空的，不影響正在輸入的文字；別處的修改會更新", async () => {
    const { backend, user } = await start();
    const reply = (text: string) => {
        backend.replies.get_details = () => {
            const d = sampleDetails(1);
            if (d.note) d.note.note.text = text;
            return { ...d, version: backend.version() };
        };
        return act(() => backend.changed(true));
    };
    await user.click(screen.getByRole("gridcell", { name: "遊戲 1" }));
    const input = (await screen.findByRole("textbox", { name: "備註" })) as HTMLTextAreaElement;
    await user.type(input, "{Enter}");
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    const before = backend.count("get_details");
    await reply("");
    await waitFor(() => expect(backend.count("get_details")).toBe(before + 1));
    expect(input.value).toBe("\n");
    await reply("匯入的備註");
    await waitFor(() => expect(input.value).toBe("匯入的備註"));
});

test("詳細面板：打字途中收到送出前的舊資料，備註不掉字", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("gridcell", { name: "遊戲 1" }));
    const input = (await screen.findByRole("textbox", { name: "備註" })) as HTMLTextAreaElement;
    const before = backend.count("get_details");
    const release = backend.hold("get_details");
    await act(() => backend.changed(true));
    await waitFor(() => expect(backend.count("get_details")).toBe(before + 1));
    await user.type(input, "por");
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    await act(async () => release());
    await user.type(input, "tal");
    expect(input.value).toBe("portal");
    await waitFor(() => expect(backend.actions()).toHaveLength(2));
    expect(backend.actions()[1]).toMatchObject({ type: "save_note", change: { text: "portal" } });
});

test("狀態更新前連點兩個標籤，兩個都加進篩選", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("gridcell", { name: "遊戲 1" }));
    const panel = within(await screen.findByRole("complementary"));
    await user.click(panel.getByRole("button", { name: "動作" }));
    await user.click(panel.getByRole("button", { name: "獨立" }));
    expect(panel.getAllByRole("button", { pressed: true })).toHaveLength(2);
    await waitFor(() => expect(backend.state.ui.filter.tag_ids).toEqual([19, 492]));
});

test("搜尋文字還沒送出就點標籤，兩個條件都留著", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("gridcell", { name: "遊戲 1" }));
    const panel = within(await screen.findByRole("complementary"));
    await user.type(screen.getByRole("searchbox", { name: "搜尋名稱" }), "a");
    await user.click(panel.getByRole("button", { name: "動作" }));
    await waitFor(() => expect(backend.state.ui.filter.name_query).toBe("a"));
    await waitFor(() => expect(backend.state.ui.filter.tag_ids).toEqual([19]));
    await new Promise((done) => setTimeout(done, 200));
    expect(backend.state.ui.filter).toMatchObject({ name_query: "a", tag_ids: [19] });
});

test("狀態更新前連續移除兩層排序，兩層都移除", async () => {
    const ui = sampleUi();
    ui.sort.push({ field: "Score", label: "分數", descending: true });
    const { backend, user } = await start(ui);
    for (const name of ["好評%", "名稱"]) {
        const layer = within(screen.getByRole("group", { name }));
        await user.click(layer.getByTitle("移除這一層"));
    }
    expect(backend.state.ui.sort.map((k) => k.field)).toEqual(["Score"]);
});

test("條件還沒送出就清除，清除後不會再出現", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("button", { name: "更多篩選…" }));
    await user.click(screen.getByRole("checkbox", { name: "已安裝" }));
    await user.click(screen.getByRole("button", { name: "清除這些篩選" }));
    await user.click(screen.getByRole("checkbox", { name: "特價中" }));
    await waitFor(() => expect(backend.state.ui.filter.on_sale_only).toBe(true));
    expect(backend.state.ui.filter.installed_only).toBe(false);
    await act(() => backend.changed(false));
    const installed = screen.getByRole("checkbox", { name: "已安裝" }) as HTMLInputElement;
    await waitFor(() => expect(installed.checked).toBe(false));
});

test("動作依操作的順序一個一個送出", async () => {
    const { backend, user } = await start();
    const release = backend.hold("act");
    await user.click(screen.getByRole("button", { name: "卡片" }));
    await user.click(screen.getByRole("button", { name: "表格" }));
    expect(backend.actions()).toEqual([{ type: "layout", layout: "Cards" }]);
    await act(async () => release());
    expect(backend.actions()[1]).toEqual({ type: "layout", layout: "Table" });
});

test.each([
    ["好評率至少", "%", 80, "300", 80],
    ["好評率至少", "%", 80, "45", 45],
    ["遊玩時數至少", "小時", null, "999999", 1],
    ["遊玩時數至少", "小時", null, "2.5", 1],
])(
    "數值條件逐字輸入：%s（%s）原值 %s，輸入 %s",
    async (label, unit, from, text, result) => {
        const key = label === "好評率至少" ? "min_rating" : "hours_min";
        const ui = sampleUi();
        const { backend } = await start({ ...ui, filter: { ...ui.filter, [key]: from } });
        // 每個字都停到送出為止。
        const user = userEvent.setup({ delay: 200 });
        await user.click(screen.getByRole("button", { name: "更多篩選…" }));
        if (from === null) await user.click(screen.getByRole("checkbox", { name: label }));
        const name = `${label}（${unit}）`;
        const input = screen.getByRole("spinbutton", { name }) as HTMLInputElement;
        await user.clear(input);
        await user.type(input, text);
        expect(input.value).toBe(text);
        await waitFor(() => expect(backend.state.ui.filter[key]).toBe(result));
        await user.tab();
        await act(() => backend.changed(false));
        await waitFor(() => expect(input.value).toBe(String(result)));
        expect(backend.state.ui.filter[key]).toBe(result);
    },
    20_000,
);

test("注音組字途中不送出，組字結束後才送出", async () => {
    const { backend } = await start();
    const input = screen.getByRole("searchbox", { name: "搜尋名稱" }) as HTMLInputElement;
    fireEvent.compositionStart(input);
    fireEvent.change(input, { target: { value: "ㄇ" } });
    await new Promise((done) => setTimeout(done, 400));
    expect(backend.actions()).toEqual([]);
    expect(input.value).toBe("ㄇ");
    fireEvent.change(input, { target: { value: "馬" } });
    fireEvent.compositionEnd(input);
    await waitFor(() =>
        expect(backend.actions()).toEqual([{ type: "filter", filter: { name_query: "馬" } }]),
    );
});

test("關閉視窗時，先送完輸入再通知後端關閉", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("gridcell", { name: "遊戲 1" }));
    const input = await screen.findByRole("textbox", { name: "備註" });
    const release = backend.hold("act");
    fireEvent.compositionStart(input);
    fireEvent.change(input, { target: { value: "最後一句" } });
    await act(() => backend.closing());
    expect(backend.actions()).toMatchObject([{ type: "save_note", change: { text: "最後一句" } }]);
    expect(backend.count("finish_close")).toBe(0);
    await act(async () => release());
    await waitFor(() => expect(backend.count("finish_close")).toBe(1));
});

test("動作送不到後端時顯示原因，下一次成功就消失", async () => {
    const { backend, user } = await start();
    const saved = backend.replies.act as (args: Record<string, unknown>) => unknown;
    backend.replies.act = () => {
        throw "連線中斷";
    };
    await user.click(screen.getByRole("button", { name: "重新抓取" }));
    expect((await screen.findByRole("alert")).textContent).toContain("連線中斷");
    backend.replies.act = saved;
    await user.click(screen.getByRole("button", { name: "重新抓取" }));
    await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
});

test("條件暫不套用時顯示說明", async () => {
    await start(sampleUi({ note: "已安裝：還沒讀到，暫不套用" }));
    expect(screen.getByText("已安裝：還沒讀到，暫不套用")).toBeTruthy();
});

test("統計視窗開著時換帳號，重新取得統計", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("button", { name: "統計…" }));
    await screen.findByText("遊戲 1", { selector: "dialog *" });
    backend.replies.get_stats = () => ({
        ...sampleStats(),
        games: [{ id: 9, name: "另一個帳號的遊戲", minutes: 5, text: "0.1 小時" }],
    });
    backend.state.ui.account = 2;
    await act(() => backend.changed(true));
    expect(await screen.findByText("另一個帳號的遊戲")).toBeTruthy();
});

test("a column is wider when its title needs it; the Chinese titles fit", async () => {
    await start();
    const columns = screen.getByRole("grid").style.getPropertyValue("--columns");
    expect(columns).toBe(
        "96px 260px 60px 240px 220px 95px 120px 90px 150px 95px 120px 90px 90px 190px 70px",
    );
    expect(defaultWidth(10, "Errungenschaften")).toBe(160);
    expect(defaultWidth(2, "점수")).toBe(60);
});

test("saved default widths make room for longer titles; a chosen width stays", async () => {
    // Earlier versions saved the widths of all columns after one was dragged.
    const saved = [96, 260, 60, 240, 220, 95, 120, 90, 150, 95, 70, 90, 90, 190, 70];
    const german = new Map([
        ["score", "Punkte"],
        ["last_played", "Zuletzt gespielt"],
        ["achievements", "Errungenschaften"],
    ]);
    const ui = sampleUi({ lang: "de" });
    ui.columns = ui.columns.map((c, i) => ({
        ...c,
        title: german.get(c.id) ?? c.title,
        width: saved[i] ?? null,
    }));
    const { backend } = await start(ui);
    const columns = () => screen.getByRole("grid").style.getPropertyValue("--columns");
    expect(columns()).toBe(
        "96px 260px 80px 240px 220px 95px 120px 90px 150px 160px 70px 90px 90px 190px 70px",
    );

    const name = screen.getByRole("columnheader", { name: /^名稱/ });
    const grip = name.querySelector(".grip") as Element;
    fireEvent.pointerDown(grip, { clientX: 100 });
    fireEvent.pointerMove(grip, { clientX: 140 });
    await waitFor(() => expect(backend.actions()).toHaveLength(1));
    const widths = ui.columns.map((c) => ({ name: 300, achievements: 70 })[c.id] ?? null);
    expect(backend.actions()).toEqual([{ type: "column_widths", widths }]);
    expect(columns()).toBe(
        "96px 300px 80px 240px 220px 95px 120px 90px 150px 160px 70px 90px 90px 190px 70px",
    );
});
