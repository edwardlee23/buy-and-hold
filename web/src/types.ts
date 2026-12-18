// Rust 端 src/app/snapshot.rs 與 src/app/action.rs 的對應型別；兩邊要一起改。

/** A language the app is translated into. */
export type Lang = "en" | "zh-TW" | "ja" | "de" | "ko";

/** The language setting; "system" is the language of Windows. */
export type LangChoice = "system" | Lang;

/** A Steam store region, by its ISO 3166 code; the euro area is DE. */
export type Region = "TW" | "US" | "JP" | "GB" | "DE" | "HK" | "KR" | "CA" | "AU";

export type Choice = "AllCollections" | "Library" | "Wishlist" | { One: string };

export type Option = { id: number; name: string };

export type NoteStatus = "want" | "playing" | "finished" | "abandoned";

export type Filter = {
    unplayed_only: boolean;
    show_non_games: boolean;
    tag_ids: number[];
    tags_all: boolean;
    tag_excluded: number[];
    installed_only: boolean;
    features: number[];
    languages: number[];
    min_rating: number | null;
    min_reviews: number | null;
    year_from: number | null;
    year_to: number | null;
    hours_min: number | null;
    hours_max: number | null;
    name_query: string;
    achievements_min: number | null;
    achievements_max: number | null;
    hidden_statuses: NoteStatus[];
    on_sale_only: boolean;
    at_low_only: boolean;
    price_max: number | null;
    /** The store region that price_max was set in; the backend sets it. */
    price_region: Region | null;
};

/** 篩選清單裡的一項。 */
export type FilterItem =
    /** 同一個標籤只會在其中一邊；取消任一邊就是不選。 */
    | { tag_ids: number }
    | { tag_excluded: number }
    | { features: number }
    | { languages: number }
    | { hidden_statuses: NoteStatus };

export type Layout = "Table" | "Cards";

export type Ui = {
    /** The language of all texts in here. */
    lang: Lang;
    /** What the settings window shows. */
    settings: {
        language: LangChoice;
        region: Region;
        /** The store regions in the menu, with their names. */
        regions: { code: Region; name: string }[];
    };
    loading: boolean;
    layout: Layout;
    accounts: Option[];
    account: number | null;
    view: { title: string; active: string | null; modified: boolean; names: string[] };
    collections: { choice: Choice; label: string; reason: string | null }[];
    /** 畫面上實際顯示的選擇；暫時退回「所有收藏」時和存檔的不同。 */
    shown: { choice: Choice; label: string };
    sort: { field: string; label: string; descending: boolean }[];
    sort_addable: { field: string; label: string }[];
    /** id 是固定的代碼；width 是使用者調整過的欄寬，沒調整過為 null。 */
    columns: {
        id: string;
        title: string;
        field: string | null;
        hint: string;
        width: number | null;
    }[];
    filter: Filter;
    /** 「更多篩選」裡生效的條件數。 */
    extra_count: number;
    /** The text before and after an amount in the currency of the store region. */
    currency: { before: string; after: string };
    tag_text: string;
    tag_options: Option[];
    features: Option[];
    languages: Option[];
    statuses: { value: NoteStatus; label: string }[];
    this_year: number;
    score: {
        presets: { id: string; label: string }[];
        /** The id of the preset equal to the current weights. */
        preset: string | null;
        weights: { label: string; value: number }[];
        weight_max: number;
        tags: (Option & { pref: number })[];
        pref_max: number;
        addable: Option[];
    };
    progress: string | null;
    errors: string[];
    dropped: string | null;
    count: string;
    /** 因為讀不到資料而暫不套用的條件。 */
    note: string | null;
    has_key: boolean;
    /** 已處理的動作數；不小於 act 回傳的數字時，才包含那次動作的結果。 */
    version: number;
};

/** 表格的一列；欄位名稱縮短以減少傳輸量。 */
export type Row = {
    id: number;
    /** 縮圖以外的 14 欄文字。 */
    c: string[];
    /** 縮圖版本；重新下載後加一。 */
    t: number;
    /** 縮圖確定沒有（下載失敗）。 */
    x: boolean;
    /** 備註全文。 */
    m: string;
    /** 價格的標示（史低、降價）；沒有時省略。 */
    s?: string;
    /** 價格欄的滑鼠提示；沒有價格紀錄時省略。 */
    h?: string;
};

export type Note = { status: NoteStatus | null; rating: number | null; text: string };

/** 註記要改的欄位：沒有的欄位不動，null 是清除；備註用空字串清除。 */
export type NoteChange = { status?: NoteStatus | null; rating?: number | null; text?: string };

export type NoteEdit = { account: number; id: number; name: string; note: Note };

/** 詳細面板的內容。 */
export type Details = {
    id: number;
    name: string;
    /** 縮圖版本與是否確定沒有，同 Row。 */
    t: number;
    x: boolean;
    tags: Option[];
    /** Look fields up by id; the label is only for display. */
    fields: { id: string; label: string; value: string }[];
    /** The language of the achievement names that came from the API; read the list again when it changes. */
    achievement_lang: string | null;
    /** 分數各因子的值與權重，一行一個。 */
    score: string;
    history: GameHistory;
    /** 註記；沒讀到時為 null，原因在 note_problem。 */
    note: NoteEdit | null;
    note_problem: string | null;
    /** 同 Ui。 */
    version: number;
};

/** 詳細面板的一個成就；已依顯示順序排好。 */
export type Achievement = {
    id: number;
    name: string;
    desc: string;
    /** 隱藏且未解鎖：先不顯示內容。 */
    secret: boolean;
    status: string;
};

/** 圖上的一根長條。 */
export type Bar = {
    /** 完整的日期、月份或起訖日期。 */
    label: string;
    /** 圖上用的短日期。 */
    short: string;
    minutes: number;
    text: string;
};

/** 統計的期間；all 是開始記錄以來。 */
export type Period = "days30" | "days90" | "year" | "all";

/** How long one bar of a chart is. */
export type Unit = "day" | "week" | "month";

/** 一段期間的遊玩統計。 */
export type Stats = {
    /** 從哪天開始記錄；還沒有紀錄時為 null。 */
    since: string | null;
    total: string;
    /** 有時數可能含這段期間以前的。 */
    earlier: boolean;
    unit: Unit;
    bars: Bar[];
    games: { id: number; name: string; minutes: number; text: string }[];
};

export type PriceItem = {
    /** Unix 秒。 */
    at: number;
    cents: number;
    date: string;
    price: string;
    discount: string;
    /** 是記錄以來的最低價，而且有過更高的價格。 */
    low: boolean;
};

/** 一款遊戲的歷史。 */
export type GameHistory = {
    /** 近一年的時數；沒有紀錄時為 null。 */
    play: {
        since: string;
        total: string;
        minutes: number;
        earlier: boolean;
        unit: Unit;
        bars: Bar[];
    } | null;
    /** 沒有價格紀錄時為 null。 */
    price: {
        /** 依時間遞增。 */
        points: PriceItem[];
        /** 時鐘曾調快時記的，不畫進圖。 */
        future: PriceItem[];
        /** 最後一次抓到價格的時間（Unix 秒）與日期；圖畫到這裡。 */
        until: number;
        until_date: string;
        low: string;
    } | null;
};

export type ViewAction =
    "Save" | "Delete" | "Revert" | { Switch: string } | { SaveAs: string } | { Rename: string };

export type Action =
    | { type: "account"; id: number }
    | { type: "collection"; choice: Choice }
    | { type: "view"; action: ViewAction }
    | { type: "refresh" }
    | { type: "layout"; layout: Layout }
    | { type: "language"; choice: LangChoice }
    /** The store region whose prices are shown; the language stays as it is. */
    | { type: "region"; region: Region }
    /** The widths that the user chose, in the order of Ui.columns; null has the default width. */
    | { type: "column_widths"; widths: (number | null)[] }
    /** 只帶要改的欄位，其餘不變。 */
    | { type: "filter"; filter: Partial<Filter> }
    | { type: "filter_item"; item: FilterItem; on: boolean }
    | { type: "clear_extra" }
    | { type: "move_sort"; field: string; forward: boolean }
    | { type: "flip_sort"; field: string }
    | { type: "remove_sort"; field: string }
    | { type: "add_sort"; field: string }
    | { type: "header"; field: string; shift: boolean }
    | { type: "weight"; index: number; value: number }
    | { type: "preset"; index: number }
    | { type: "tag_pref"; id: number; pref: number | null }
    | { type: "save_note"; account: number; id: number; change: NoteChange }
    | { type: "bulk_note"; account: number; ids: number[]; change: NoteChange }
    | { type: "force"; id: number }
    | { type: "open_steam"; id: number }
    | { type: "open_store"; id: number }
    | { type: "dismiss_error"; line: string }
    | { type: "dismiss_dropped" };

/** ok 是 false 時動作沒有做到（註記沒存成、檢視名稱重複），原因在錯誤列。 */
export type Acted = { version: number; ok: boolean };

/** What was moved from the app's earlier name (Report in src/migrate.rs). */
export type MigrationReport = {
    notes: number;
    play_records: number;
    price_records: number;
    /** A key that was not moved is not in here but in key_failed. */
    damaged: ("notes" | "history" | "settings" | "cache" | "thumbs")[];
    key_failed: boolean;
};

/** 送出動作；回傳包含結果的狀態版本，沒有做到是 null（原因顯示在畫面上）。 */
export type Run = (action: Action) => Promise<number | null>;
