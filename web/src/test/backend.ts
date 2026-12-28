import { emit } from "@tauri-apps/api/event";
import { mockIPC } from "@tauri-apps/api/mocks";
import type {
    Achievement,
    AchievementOrder,
    Acted,
    Action,
    AutomaticBackup,
    Details,
    DlcList,
    GameActionItem,
    GameHistory,
    NoteEdit,
    Period,
    Region,
    Row,
    Stats,
    Ui,
    UpdateEvent,
} from "../types";

const COLUMNS: [string, string, string | null][] = [
    ["thumbnail", "縮圖", null], // cjk-ok: zh-TW sample state
    ["name", "名稱", "Name"], // cjk-ok: zh-TW sample state
    ["score", "分數", "Score"], // cjk-ok: zh-TW sample state
    ["tags", "標籤", "Tag"], // cjk-ok: zh-TW sample state
    ["rating", "評價", "Rating"], // cjk-ok: zh-TW sample state
    ["players", "線上人數", "Players"], // cjk-ok: zh-TW sample state
    ["updated", "最近更新", "LastUpdate"], // cjk-ok: zh-TW sample state
    ["released", "發行日", "Release"], // cjk-ok: zh-TW sample state
    ["playtime", "時數", "Playtime"], // cjk-ok: zh-TW sample state
    ["recent", "近 30 天", "Recent"], // cjk-ok: zh-TW sample state
    ["last_played", "最後玩", "LastPlayed"], // cjk-ok: zh-TW sample state
    ["achievements", "成就", "Achievements"], // cjk-ok: zh-TW sample state
    ["status", "狀態", "Status"], // cjk-ok: zh-TW sample state
    ["finished_on", "玩完日期", "FinishedOn"], // cjk-ok: zh-TW sample state
    ["my_rating", "自評", "MyRating"], // cjk-ok: zh-TW sample state
    ["my_tags", "自訂標籤", "MyTag"], // cjk-ok: zh-TW sample state
    ["price", "價格", "Price"], // cjk-ok: zh-TW sample state
    ["discount", "折扣", "Discount"], // cjk-ok: zh-TW sample state
    ["queue", "佇列", "Queue"], // cjk-ok: zh-TW sample state
];

/** Around an amount, for the regions of the sample. */
const CURRENCIES: Partial<Record<Region, Ui["currency"]>> = {
    US: { before: "$", after: "" },
    DE: { before: "", after: " €" },
};

/** An invented screen state. */
export function sampleUi(patch: Partial<Ui> = {}): Ui {
    return {
        lang: "zh-TW",
        settings: {
            language: "system",
            region: "TW",
            regions: [
                { code: "TW", name: "台灣（NT$）" }, // cjk-ok: zh-TW sample state
                { code: "US", name: "美國（$）" }, // cjk-ok: zh-TW sample state
                { code: "DE", name: "歐元區（€）" }, // cjk-ok: zh-TW sample state
            ],
            auto_check: true,
            automatic_backup: true,
        },
        loading: false,
        layout: "Table",
        accounts: [
            { id: 1, name: "Account A" },
            { id: 2, name: "Account B" },
        ],
        account: 1,
        view: {
            title: "檢視：Backlog", // cjk-ok: zh-TW sample state
            active: "Backlog",
            modified: false,
            names: ["Backlog", "Acclaimed"],
        },
        collections: [
            { choice: "AllCollections", label: "所有收藏", reason: null }, // cjk-ok: zh-TW sample state
            { choice: { One: "uc-1" }, label: "解謎", reason: null }, // cjk-ok: Steam collection sample
            {
                choice: { One: "uc-2" },
                label: "合作（動態，需要擁有清單）", // cjk-ok: Steam collection sample
                reason: "需要 API key", // cjk-ok: zh-TW sample state
            },
        ],
        shown: { choice: "AllCollections", label: "所有收藏" }, // cjk-ok: zh-TW sample state
        sort: [
            { field: "Rating", label: "好評%", descending: true, direction: "由高到低" }, // cjk-ok: zh-TW sample state
            { field: "Name", label: "名稱", descending: false, direction: "A 到 Z" }, // cjk-ok: zh-TW sample state
        ],
        sort_addable: [{ field: "Score", label: "分數" }], // cjk-ok: zh-TW sample state
        columns: COLUMNS.map(([id, title, field], i) => ({
            id,
            title,
            field,
            hint: "點擊：只依此欄排序", // cjk-ok: zh-TW sample state
            width: null,
            cell: i === 0 ? null : i - 1,
            // Hidden until the user shows them.
            shown: id !== "finished_on" && id !== "queue",
            can_hide: i > 1,
            can_move_up: i > 2,
            can_move_down: i > 1 && i < COLUMNS.length - 1,
        })),
        filter: {
            unplayed_only: false,
            show_non_games: false,
            tag_ids: [],
            tags_all: false,
            tag_excluded: [],
            my_tags: [],
            my_tags_all: false,
            my_tags_excluded: [],
            friends: [],
            installed_only: false,
            features: [],
            languages: [],
            min_rating: null,
            min_reviews: null,
            min_players: null,
            updated_within: null,
            not_updated_for: null,
            year_from: null,
            year_to: null,
            hours_min: null,
            hours_max: null,
            name_query: "",
            achievements_min: null,
            achievements_max: null,
            finished_from: null,
            finished_to: null,
            hidden_statuses: [],
            on_sale_only: false,
            at_low_only: false,
            at_target_only: false,
            queued_only: false,
            price_max: null,
            price_region: null,
        },
        extra_count: 0,
        currency: { before: "NT$ ", after: "" },
        price_start: 300,
        tag_text: "標籤：全部", // cjk-ok: zh-TW sample state
        tag_options: [{ id: 19, name: "動作" }], // cjk-ok: Steam tag sample
        my_tag_text: "自訂標籤：全部", // cjk-ok: zh-TW sample state
        my_tags: [
            { name: "Deck", games: 1, included: false, excluded: false },
            { name: "Short", games: 2, included: false, excluded: false },
        ],
        friends: {
            text: "好友：全部", // cjk-ok: zh-TW sample state
            options: [
                { id: 111, name: "Ada", picked: false, state: null },
                { id: 222, name: "Bo", picked: false, state: null },
            ],
            full: null,
            ask: false,
            note: null,
        },
        features: [{ id: 7, name: "單人" }], // cjk-ok: Steam sample in Traditional Chinese
        languages: [{ id: 7, name: "繁體中文" }], // cjk-ok: Steam sample in Traditional Chinese
        statuses: [
            { value: "want", label: "想玩" }, // cjk-ok: zh-TW sample state
            { value: "playing", label: "玩到一半" }, // cjk-ok: zh-TW sample state
            { value: "finished", label: "玩完" }, // cjk-ok: zh-TW sample state
        ],
        this_year: 2026,
        today: "2026-12-16",
        score: {
            presets: [
                { id: "balanced", label: "均衡" }, // cjk-ok: zh-TW sample state
                { id: "acclaimed", label: "口碑優先" }, // cjk-ok: zh-TW sample state
            ],
            preset: "balanced",
            weights: [{ label: "好評（信賴修正）", value: 4 }], // cjk-ok: zh-TW sample state
            weight_max: 10,
            tags: [{ id: 19, name: "動作", pref: 1 }], // cjk-ok: Steam tag sample
            pref_max: 3,
            addable: [{ id: 492, name: "獨立" }], // cjk-ok: Steam tag sample
        },
        progress: null,
        errors: [],
        dropped: null,
        notice: null,
        undo: null,
        count: "共 2 款", // cjk-ok: zh-TW sample state
        reached: null,
        note: null,
        has_key: false,
        key_status: ["尚未設定 key"], // cjk-ok: zh-TW sample state
        version: 0,
        ...patch,
    };
}

export function sampleStats(): Stats {
    return {
        since: "2026-12-01",
        recorded: true,
        total: "3.5 小時", // cjk-ok: zh-TW sample state
        earlier: false,
        unit: "day",
        bars: [
            { label: "2026-12-14", short: "12/14", value: 60, text: "1.0 小時" }, // cjk-ok: zh-TW sample state
            { label: "2026-12-15", short: "12/15", value: 0, text: "沒玩" }, // cjk-ok: zh-TW sample state
            { label: "2026-12-16", short: "12/16", value: 150, text: "2.5 小時" }, // cjk-ok: zh-TW sample state
        ],
        games: [
            { id: 1, name: "Game 1", value: 150, text: "2.5 小時" }, // cjk-ok: zh-TW sample state
            { id: 2, name: "Game 2", value: 60, text: "1.0 小時" }, // cjk-ok: zh-TW sample state
        ],
        finished: [],
        achievements: { summary: "None known", notes: [], unit: "day", bars: [], games: [] },
        facts: [],
        years: [2026],
    };
}

export function sampleHistory(): GameHistory {
    const day = 86_400;
    return {
        play: {
            since: "2026-10-05",
            total: "3.0 小時", // cjk-ok: zh-TW sample state
            minutes: 180,
            earlier: false,
            unit: "week",
            bars: [
                {
                    label: "2026-12-07～2026-12-13", // cjk-ok: zh-TW sample state
                    short: "12/07～12/13", // cjk-ok: zh-TW sample state
                    value: 120,
                    text: "2.0 小時", // cjk-ok: zh-TW sample state
                },
                {
                    label: "2026-12-14～2026-12-16", // cjk-ok: zh-TW sample state
                    short: "12/14～12/16", // cjk-ok: zh-TW sample state
                    value: 60,
                    text: "1.0 小時", // cjk-ok: zh-TW sample state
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
                    price: "NT$ 80（原價 NT$ 268）", // cjk-ok: zh-TW sample state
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
            low: "NT$ 80（2026-12-04）", // cjk-ok: zh-TW sample state
            target: null,
        },
    };
}

export function sampleDetails(id: number): Details {
    return {
        id,
        name: `Game ${id}`,
        t: 0,
        x: false,
        tags: [
            { id: 19, name: "動作" }, // cjk-ok: Steam tag sample
            { id: 492, name: "獨立" }, // cjk-ok: Steam tag sample
        ],
        fields: [
            { id: "playtime", label: "時數", value: "12.5 小時" }, // cjk-ok: zh-TW sample state
            { id: "languages", label: "語言", value: "無資料" }, // cjk-ok: zh-TW sample state
        ],
        achievement_lang: null,
        achievement_rates_at: null,
        news: { items: [], note: "開發者沒有發布公告", awaited: false }, // cjk-ok: zh-TW wording
        dlc: { count: 0, changes: 0 },
        score: "好評（信賴修正）：90 分 × 權重 4\n沒玩過：0 分 × 權重 2", // cjk-ok: zh-TW sample state
        history: { play: null, price: null },
        note: {
            account: 1,
            id,
            name: `Game ${id}`,
            note: { status: null, rating: null, text: "", finished_on: null },
            tags: [],
        },
        note_problem: null,
        queued: false,
        target: null,
        actions: sampleGameActions(),
        version: 0,
    };
}

/** The labels of a menu's items, split into groups at its separators. */
export function menuGroups(menu: HTMLElement): string[][] {
    const groups: string[][] = [[]];
    for (const el of menu.children) {
        if (el.getAttribute("role") === "separator" || el.tagName === "HR") groups.push([]);
        else if (el.getAttribute("role") === "menuitem") groups.at(-1)?.push(el.textContent ?? "");
    }
    return groups;
}

/** Steam's actions for an installed game, in the back end's groups. */
export function sampleGameActions(): GameActionItem[][] {
    return [
        [
            { action: "play", label: "開始遊戲" }, // cjk-ok: zh-TW sample state
            { action: "library", label: "在 Steam 收藏庫開啟" }, // cjk-ok: zh-TW sample state
        ],
        [
            { action: "open_folder", label: "開啟安裝資料夾" }, // cjk-ok: zh-TW sample state
            { action: "uninstall", label: "解除安裝" }, // cjk-ok: zh-TW sample state
        ],
        [{ action: "news", label: "新聞" }], // cjk-ok: zh-TW sample state
    ];
}

export function sampleAchievements(): Achievement[] {
    const item = (id: number, patch: Partial<Achievement>): Achievement => ({
        id,
        name: `Achievement ${id}`,
        desc: `Description ${id}`,
        secret: false,
        status: "未解鎖", // cjk-ok: zh-TW sample state
        rate: null,
        rare: false,
        ...patch,
    });
    return [item(0, {}), item(2, { secret: true }), item(1, { status: "2026-10-01 解鎖" })]; // cjk-ok: zh-TW sample state
}

/** The place of a column's text in the c of a sample row. */
export function cellOf(id: string): number {
    const at = COLUMNS.findIndex(([column]) => column === id);
    if (at < 1) throw new Error(`no text in column ${id}`);
    return at - 1;
}

/** The texts of a sample row by column id, apart from the name; one left out is empty. */
const TEXTS: Record<string, string> = {
    score: "72",
    tags: "動作、獨立", // cjk-ok: Steam tag sample
    rating: "95% · 極度好評（1,234 則）", // cjk-ok: zh-TW sample state
    players: "5,678",
    updated: "2026-11-02",
    released: "2019-05-01",
    playtime: "12.5 小時", // cjk-ok: zh-TW sample state
    recent: "1.5 小時", // cjk-ok: zh-TW sample state
    last_played: "2026-10-01",
    achievements: "12/40（30%）", // cjk-ok: zh-TW sample state
    status: "想玩＊", // cjk-ok: zh-TW sample state
    my_rating: "★★★",
    my_tags: "Deck",
};

export function sampleRows(count: number): Row[] {
    return Array.from({ length: count }, (_, i) => ({
        id: i + 1,
        c: COLUMNS.slice(1).map(([id]) => (id === "name" ? `Game ${i + 1}` : (TEXTS[id] ?? ""))),
        t: 0,
        x: false,
        m: "Recommended by a friend",
        p: 72,
        r: "positive",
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
            if (key === "my_tags" || key === "my_tags_excluded") {
                ui.my_tags = ui.my_tags.map((tag) =>
                    tag.name === item
                        ? {
                              ...tag,
                              included: action.on && key === "my_tags",
                              excluded: action.on && key === "my_tags_excluded",
                          }
                        : tag,
                );
                break;
            }
            if (key === "friends") {
                ui.friends.options = ui.friends.options.map((friend) =>
                    friend.id === item ? { ...friend, picked: action.on } : friend,
                );
            }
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
            ui.columns = ui.columns.map((c) => ({ ...c, width: action.widths[c.id] ?? null }));
            break;
        case "show_column":
            ui.columns = ui.columns.map((c) =>
                c.id === action.id ? { ...c, shown: action.shown } : c,
            );
            break;
        case "move_column": {
            const columns = [...ui.columns];
            const at = columns.findIndex((c) => c.id === action.id);
            const [moved] = columns.splice(at, 1);
            if (moved) columns.splice(action.up ? at - 1 : at + 1, 0, moved);
            ui.columns = columns.map((c, i) => ({
                ...c,
                can_move_up: i > 2,
                can_move_down: i > 1 && i < columns.length - 1,
            }));
            break;
        }
        case "reset_columns":
            ui.columns = sampleUi().columns.map((c) => ({
                ...c,
                width: ui.columns.find((old) => old.id === c.id)?.width ?? null,
            }));
            break;
        case "remove_sort":
            ui.sort = ui.sort.filter((k) => k.field !== action.field);
            break;
    }
}

/**
 * What each command of api.ts takes and answers, so that tsc finds a test whose answer has an
 * outdated shape. The optional ones have no answer until a test gives one.
 */
type Commands = {
    get_ui: () => Ui;
    /** The rows as JSON bytes. */
    get_rows: () => ArrayBufferLike;
    act: (args: { action: Action }) => Acted;
    explain: (args: { id: number }) => string;
    get_note: (args: { id: number }) => NoteEdit;
    get_stats: (args: { period: Period }) => Stats;
    get_details: (args: { id: number }) => Details | null;
    get_achievements: (args: { id: number; order: AchievementOrder }) => Achievement[];
    request_news: (args: { id: number }) => void;
    get_dlc: (args: { id: number }) => DlcList;
    get_game_actions: (args: { id: number }) => GameActionItem[][];
    finish_close: () => void;
    flushed: (args: { ok: boolean }) => void;
    get_update: () => UpdateEvent | null;
    check_update: () => void;
    install_update: () => void;
    notes_path: () => string;
    export_notes?: (args: { path: string }) => string;
    import_notes?: (args: { path: string }) => string;
    backup_path?: () => string;
    export_backup?: (args: { path: string }) => string;
    automatic_backups?: () => AutomaticBackup[];
    check_backup?: (args: { path: string }) => string[];
    restore_backup?: () => string;
    set_key?: (args: { key: string }) => void;
    delete_key?: () => void;
};

/** An answer may also come later. */
type Later<F> = F extends (...args: infer A) => infer R ? (...args: A) => R | Promise<R> : F;
type Replies = { [C in keyof Commands]: Later<Commands[C]> };

/**
 * A fake backend: records the commands it gets and applies filters; the state can be swapped
 * midway.
 */
export function fakeBackend(ui: Ui, rows: Row[]) {
    const state = { ui, rows };
    const calls: { cmd: string; args: Record<string, unknown> }[] = [];
    const version = () => calls.filter((c) => c.cmd === "act").length;
    const replies: Replies = {
        get_ui: () => ({ ...structuredClone(state.ui), version: version() }),
        get_rows: () => new TextEncoder().encode(JSON.stringify(state.rows)).buffer,
        act: ({ action }) => {
            apply(state.ui, action);
            return { version: version(), ok: true };
        },
        explain: () => "好評（信賴修正）：90 分 × 權重 4", // cjk-ok: zh-TW sample state
        get_note: ({ id }) => ({
            account: 1,
            id,
            name: `Game ${id}`,
            note: { status: null, rating: null, text: "", finished_on: null },
            tags: [],
        }),
        get_stats: () => sampleStats(),
        get_details: ({ id }) => ({ ...sampleDetails(id), version: version() }),
        get_achievements: () => sampleAchievements(),
        request_news: () => undefined,
        get_dlc: () => ({ items: [], note: "這款遊戲沒有 DLC", hints: [], awaited: false }), // cjk-ok: zh-TW wording
        // None by default, so the row menu keeps the same items whenever its keys are pressed.
        get_game_actions: () => [],
        finish_close: () => undefined,
        flushed: () => undefined,
        get_update: () => null,
        check_update: () => undefined,
        install_update: () => undefined,
        notes_path: () => "C:\\文件\\註記.json", // cjk-ok: non-ASCII path sample
    };
    // Commands arrive by name, with arguments of any shape.
    const byName = replies as Record<string, ((args: never) => unknown) | undefined>;
    mockIPC(
        (cmd, args) => {
            const a = (args ?? {}) as Record<string, unknown>;
            calls.push({ cmd, args: a });
            const reply = byName[cmd];
            if (!reply) throw new Error(`no such command: ${cmd}`);
            return reply(a as never);
        },
        { shouldMockEvents: true },
    );
    return {
        state,
        replies,
        version,
        /**
         * Works out the reply at the next call of cmd, a failure too, but sends it to the front end
         * only when the returned function is called.
         */
        hold: (cmd: keyof Commands) => {
            const reply = byName[cmd];
            if (!reply) throw new Error(`no such command: ${cmd}`);
            let release = () => {};
            const released = new Promise<void>((done) => {
                release = done;
            });
            byName[cmd] = (args) => {
                byName[cmd] = reply;
                const early = new Promise((done) => done(reply(args)));
                // Handled only once it is released.
                early.catch(() => {});
                return released.then(() => early);
            };
            return () => release();
        },
        count: (cmd: string) => calls.filter((c) => c.cmd === cmd).length,
        args: (cmd: string) => calls.filter((c) => c.cmd === cmd).map((c) => c.args),
        actions: () => calls.filter((c) => c.cmd === "act").map((c) => c.args.action as Action),
        changed: (withRows: boolean) => emit("changed", withRows),
        closing: () => emit("closing"),
        flush: () => emit("flush"),
        update: (event: UpdateEvent) => emit("update", event),
    };
}
