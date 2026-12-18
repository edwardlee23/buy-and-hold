import { emit } from "@tauri-apps/api/event";
import { mockIPC } from "@tauri-apps/api/mocks";
import type { Achievement, Action, Details, GameHistory, Region, Row, Stats, Ui } from "../types";

const COLUMNS: [string, string, string | null][] = [
    ["thumbnail", "縮圖", null],
    ["name", "名稱", "Name"],
    ["score", "分數", "Score"],
    ["tags", "標籤", "Tag"],
    ["rating", "評價", "Rating"],
    ["updated", "最近更新", "LastUpdate"],
    ["released", "發行日", "Release"],
    ["playtime", "時數", "Playtime"],
    ["recent", "近 30 天", "Recent"],
    ["last_played", "最後玩", "LastPlayed"],
    ["achievements", "成就", "Achievements"],
    ["status", "狀態", "Status"],
    ["my_rating", "自評", "MyRating"],
    ["price", "價格", "Price"],
    ["discount", "折扣", "Discount"],
];

/** Around an amount, for the regions of the sample. */
const CURRENCIES: Partial<Record<Region, Ui["currency"]>> = {
    US: { before: "$", after: "" },
    DE: { before: "", after: " €" },
};

/** 自編的畫面狀態。 */
export function sampleUi(patch: Partial<Ui> = {}): Ui {
    return {
        lang: "zh-TW",
        settings: {
            language: "system",
            region: "TW",
            regions: [
                { code: "TW", name: "台灣（NT$）" },
                { code: "US", name: "美國（$）" },
                { code: "DE", name: "歐元區（€）" },
            ],
        },
        loading: false,
        layout: "Table",
        accounts: [
            { id: 1, name: "帳號甲" },
            { id: 2, name: "帳號乙" },
        ],
        account: 1,
        view: {
            title: "檢視：清庫存",
            active: "清庫存",
            modified: false,
            names: ["清庫存", "口碑"],
        },
        collections: [
            { choice: "AllCollections", label: "所有收藏", reason: null },
            { choice: { One: "uc-1" }, label: "解謎", reason: null },
            {
                choice: { One: "uc-2" },
                label: "合作（動態，需要擁有清單）",
                reason: "需要 API key",
            },
        ],
        shown: { choice: "AllCollections", label: "所有收藏" },
        sort: [
            { field: "Rating", label: "好評%", descending: true },
            { field: "Name", label: "名稱", descending: false },
        ],
        sort_addable: [{ field: "Score", label: "分數" }],
        columns: COLUMNS.map(([id, title, field]) => ({
            id,
            title,
            field,
            hint: "點擊：只依此欄排序",
            width: null,
        })),
        filter: {
            unplayed_only: false,
            show_non_games: false,
            tag_ids: [],
            tags_all: false,
            tag_excluded: [],
            installed_only: false,
            features: [],
            languages: [],
            min_rating: null,
            min_reviews: null,
            year_from: null,
            year_to: null,
            hours_min: null,
            hours_max: null,
            name_query: "",
            achievements_min: null,
            achievements_max: null,
            hidden_statuses: [],
            on_sale_only: false,
            at_low_only: false,
            price_max: null,
            price_region: null,
        },
        extra_count: 0,
        currency: { before: "NT$ ", after: "" },
        tag_text: "標籤：全部",
        tag_options: [{ id: 19, name: "動作" }],
        features: [{ id: 7, name: "單人" }],
        languages: [{ id: 7, name: "繁體中文" }],
        statuses: [
            { value: "want", label: "想玩" },
            { value: "playing", label: "玩到一半" },
        ],
        this_year: 2026,
        score: {
            presets: [
                { id: "balanced", label: "均衡" },
                { id: "acclaimed", label: "口碑優先" },
            ],
            preset: "balanced",
            weights: [{ label: "好評（信賴修正）", value: 4 }],
            weight_max: 10,
            tags: [{ id: 19, name: "動作", pref: 1 }],
            pref_max: 3,
            addable: [{ id: 492, name: "獨立" }],
        },
        progress: null,
        errors: [],
        dropped: null,
        count: "共 2 款",
        note: null,
        has_key: false,
        version: 0,
        ...patch,
    };
}

export function sampleStats(): Stats {
    return {
        since: "2026-12-01",
        total: "3.5 小時",
        earlier: false,
        unit: "day",
        bars: [
            { label: "2026-12-14", short: "12/14", minutes: 60, text: "1.0 小時" },
            { label: "2026-12-15", short: "12/15", minutes: 0, text: "沒玩" },
            { label: "2026-12-16", short: "12/16", minutes: 150, text: "2.5 小時" },
        ],
        games: [
            { id: 1, name: "遊戲 1", minutes: 150, text: "2.5 小時" },
            { id: 2, name: "遊戲 2", minutes: 60, text: "1.0 小時" },
        ],
    };
}

export function sampleHistory(): GameHistory {
    const day = 86_400;
    return {
        play: {
            since: "2026-10-05",
            total: "3.0 小時",
            minutes: 180,
            earlier: false,
            unit: "week",
            bars: [
                {
                    label: "2026-12-07～2026-12-13",
                    short: "12/07～12/13",
                    minutes: 120,
                    text: "2.0 小時",
                },
                {
                    label: "2026-12-14～2026-12-16",
                    short: "12/14～12/16",
                    minutes: 60,
                    text: "1.0 小時",
                },
            ],
        },
        price: {
            points: [
                {
                    at: 0,
                    cents: 26_800,
                    date: "2026-10-05",
                    price: "NT$ 268",
                    discount: "0%",
                    low: false,
                },
                {
                    at: 60 * day,
                    cents: 8_000,
                    date: "2026-12-04",
                    price: "NT$ 80（原價 NT$ 268）",
                    discount: "-70%",
                    low: true,
                },
                {
                    at: 70 * day,
                    cents: 26_800,
                    date: "2026-12-14",
                    price: "NT$ 268",
                    discount: "0%",
                    low: false,
                },
            ],
            future: [],
            until: 72 * day,
            until_date: "2026-12-16",
            low: "NT$ 80（2026-12-04）",
        },
    };
}

export function sampleDetails(id: number): Details {
    return {
        id,
        name: `遊戲 ${id}`,
        t: 0,
        x: false,
        tags: [
            { id: 19, name: "動作" },
            { id: 492, name: "獨立" },
        ],
        fields: [
            { id: "playtime", label: "時數", value: "12.5 小時" },
            { id: "languages", label: "語言", value: "無資料" },
        ],
        achievement_lang: null,
        score: "好評（信賴修正）：90 分 × 權重 4\n沒玩過：0 分 × 權重 2",
        history: { play: null, price: null },
        note: {
            account: 1,
            id,
            name: `遊戲 ${id}`,
            note: { status: null, rating: null, text: "" },
        },
        note_problem: null,
        version: 0,
    };
}

export function sampleAchievements(): Achievement[] {
    const item = (id: number, patch: Partial<Achievement>): Achievement => ({
        id,
        name: `成就 ${id}`,
        desc: `說明 ${id}`,
        secret: false,
        status: "未解鎖",
        ...patch,
    });
    return [item(0, {}), item(2, { secret: true }), item(1, { status: "2026-10-01 解鎖" })];
}

export function sampleRows(count: number): Row[] {
    return Array.from({ length: count }, (_, i) => ({
        id: i + 1,
        c: [
            `遊戲 ${i + 1}`,
            "72",
            "動作、獨立",
            "極度好評（95%，1,234 則）",
            "2026-11-02",
            "2019-05-01",
            "12.5 小時",
            "1.5 小時",
            "2026-10-01",
            "12/40（30%）",
            "想玩＊",
            "★★★",
            "",
            "",
        ],
        t: 0,
        x: false,
        m: "朋友推薦",
    }));
}

function apply(ui: Ui, action: Action) {
    const { filter } = ui;
    switch (action.type) {
        case "filter":
            Object.assign(filter, action.filter);
            break;
        case "filter_item": {
            const [[key, item] = []] = Object.entries(action.item);
            const list = filter[key as "tag_ids"].filter((x) => x !== item);
            if (key === "tag_ids" || key === "tag_excluded") {
                filter.tag_ids = filter.tag_ids.filter((x) => x !== item);
                filter.tag_excluded = filter.tag_excluded.filter((x) => x !== item);
            }
            Object.assign(filter, { [key as string]: action.on ? [...list, item] : list });
            break;
        }
        case "clear_extra":
            Object.assign(filter, { installed_only: false, min_rating: null });
            break;
        case "language":
            ui.settings.language = action.choice;
            if (action.choice !== "system") ui.lang = action.choice;
            break;
        case "region":
            ui.settings.region = action.region;
            ui.currency = CURRENCIES[action.region] ?? { before: "NT$ ", after: "" };
            break;
        case "column_widths":
            ui.columns = ui.columns.map((c, i) => ({ ...c, width: action.widths[i] ?? null }));
            break;
        case "remove_sort":
            ui.sort = ui.sort.filter((k) => k.field !== action.field);
            break;
    }
}

/** 假的後端：記下收到的 command 並套用篩選，狀態可以中途換掉。 */
export function fakeBackend(ui: Ui, rows: Row[]) {
    const state = { ui, rows };
    const calls: { cmd: string; args: Record<string, unknown> }[] = [];
    const version = () => calls.filter((c) => c.cmd === "act").length;
    const replies: Record<string, (args: Record<string, unknown>) => unknown> = {
        get_ui: () => ({ ...structuredClone(state.ui), version: version() }),
        get_rows: () => new TextEncoder().encode(JSON.stringify(state.rows)).buffer,
        act: ({ action }) => {
            apply(state.ui, action as Action);
            return { version: version(), ok: true };
        },
        explain: () => "好評（信賴修正）：90 分 × 權重 4",
        get_note: ({ id }) => ({
            account: 1,
            id,
            name: `遊戲 ${id}`,
            note: { status: null, rating: null, text: "" },
        }),
        get_stats: () => sampleStats(),
        get_details: ({ id }) => ({ ...sampleDetails(Number(id)), version: version() }),
        get_achievements: () => sampleAchievements(),
        finish_close: () => undefined,
        get_migration: () => "none",
        notes_path: () => "C:\\文件\\註記.json",
    };
    mockIPC(
        (cmd, args) => {
            const a = (args ?? {}) as Record<string, unknown>;
            calls.push({ cmd, args: a });
            const reply = replies[cmd];
            if (!reply) throw new Error(`沒有這個 command：${cmd}`);
            return reply(a);
        },
        { shouldMockEvents: true },
    );
    return {
        state,
        replies,
        version,
        /** 下一次呼叫 cmd 時先算好回覆，等到呼叫回傳的函式才送回前端。 */
        hold: (cmd: string) => {
            const reply = replies[cmd];
            if (!reply) throw new Error(`沒有這個 command：${cmd}`);
            let release = () => {};
            const released = new Promise<void>((done) => {
                release = done;
            });
            replies[cmd] = (args) => {
                replies[cmd] = reply;
                const early = reply(args);
                return released.then(() => early);
            };
            return () => release();
        },
        count: (cmd: string) => calls.filter((c) => c.cmd === cmd).length,
        args: (cmd: string) => calls.filter((c) => c.cmd === cmd).map((c) => c.args),
        actions: () => calls.filter((c) => c.cmd === "act").map((c) => c.args.action as Action),
        changed: (withRows: boolean) => emit("changed", withRows),
        closing: () => emit("closing"),
    };
}
