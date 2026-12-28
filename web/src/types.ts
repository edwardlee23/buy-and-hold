// The types matching src/app/snapshot.rs and src/app/action.rs on the Rust side; change both
// together.

/** A language the app is translated into. */
export type Lang = "en" | "zh-TW" | "ja" | "de" | "ko";

/** The language setting; "system" is the language of the system. */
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
    /** The same for the user's own tags, by name. */
    my_tags: string[];
    my_tags_all: boolean;
    my_tags_excluded: string[];
    /** Accountids of friends who must all own the game too. */
    friends: number[];
    installed_only: boolean;
    features: number[];
    languages: number[];
    min_rating: number | null;
    min_reviews: number | null;
    min_players: number | null;
    /** Months back from today. */
    updated_within: number | null;
    not_updated_for: number | null;
    year_from: number | null;
    year_to: number | null;
    hours_min: number | null;
    hours_max: number | null;
    name_query: string;
    achievements_min: number | null;
    achievements_max: number | null;
    /** YYYY-MM-DD, both days included. */
    finished_from: string | null;
    finished_to: string | null;
    hidden_statuses: NoteStatus[];
    on_sale_only: boolean;
    at_low_only: boolean;
    at_target_only: boolean;
    /** Only games in the user's play queue. */
    queued_only: boolean;
    price_max: number | null;
    /** The store region that price_max was set in; the backend sets it. */
    price_region: Region | null;
};

/** One item of a filter list. */
export type FilterItem =
    /** A tag is only ever on one side; removing it from either side unpicks it. */
    | { tag_ids: number }
    | { tag_excluded: number }
    | { my_tags: string }
    | { my_tags_excluded: string }
    | { friends: number }
    | { features: number }
    | { languages: number }
    | { hidden_statuses: NoteStatus };

export type Layout = "Table" | "Cards";

/** A column of the table. */
export type Column = {
    /** A fixed code. */
    id: string;
    title: string;
    field: string | null;
    hint: string;
    /** The width the user set, null when never set. */
    width: number | null;
    /** The place of its text in Row.c, whatever the order of the columns; null for the image. */
    cell: number | null;
    shown: boolean;
    can_hide: boolean;
    can_move_up: boolean;
    can_move_down: boolean;
};

/** The filter by friends (FriendMenu in src/app/friends.rs). */
export type FriendMenu = {
    text: string;
    options: {
        id: number;
        /** The id when the name is not known. */
        name: string;
        picked: boolean;
        /** Why the library is not applied, or null. */
        state: string | null;
    }[];
    /** Why no more friends can be picked, or null. */
    full: string | null;
    /** The list was not asked for yet, and can be. */
    ask: boolean;
    /** That the list is on its way, or why there is none. */
    note: string | null;
};

/** One of the user's own tags in the filter menu (MyTag in src/app/my_tags.rs). */
export type MyTag = {
    name: string;
    /** How many games of the account have it; 0 when only the filter names it. */
    games: number;
    included: boolean;
    excluded: boolean;
};

export type Ui = {
    /** The language of all texts in here. */
    lang: Lang;
    /** What the settings window shows. */
    settings: {
        language: LangChoice;
        region: Region;
        /** The store regions in the menu, with their names. */
        regions: { code: Region; name: string }[];
        /** Look for a new version in the background after the start. */
        auto_check: boolean;
        /** Make a backup once a day. */
        automatic_backup: boolean;
    };
    loading: boolean;
    layout: Layout;
    accounts: Option[];
    account: number | null;
    view: { title: string; active: string | null; modified: boolean; names: string[] };
    collections: { choice: Choice; label: string; reason: string | null }[];
    /**
     * The choice actually shown; differs from the saved one while temporarily back on "all
     * collections".
     */
    shown: { choice: Choice; label: string };
    sort: { field: string; label: string; descending: boolean; direction: string }[];
    sort_addable: { field: string; label: string }[];
    /** All columns in the user's order, the hidden ones too. */
    columns: Column[];
    filter: Filter;
    /** The number of active conditions in "more filters". */
    extra_count: number;
    /**
     * The text before and after the price limit, in the currency of the region the limit was set
     * in, which may not be the current store region.
     */
    currency: { before: string; after: string };
    /** What a new price limit starts at, in the currency of the current store region. */
    price_start: number;
    tag_text: string;
    tag_options: Option[];
    my_tag_text: string;
    my_tags: MyTag[];
    friends: FriendMenu;
    features: Option[];
    languages: Option[];
    statuses: { value: NoteStatus; label: string }[];
    this_year: number;
    /** The local day, YYYY-MM-DD. */
    today: string;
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
    /** A message that is not an error, such as where the desktop shortcut was written. */
    notice: string | null;
    /** The change of notes, own tags, target prices or the queue that "undo" takes back; null when none. */
    undo: string | null;
    count: string;
    /** How many games reached the user's target price since the last start; null when none did. */
    reached: string | null;
    /** Conditions not applied for now because their data could not be read. */
    note: string | null;
    has_key: boolean;
    /** Whether there is a key, in lines for the key window; never the key itself. */
    key_status: string[];
    /**
     * The number of actions handled; only when it is not less than the number act returned does it
     * include that action's result.
     */
    version: number;
};

/** One table row; field names are short to cut the transfer size. */
export type Row = {
    id: number;
    /** The text of the 18 columns other than the thumbnail. */
    c: string[];
    /** Thumbnail version; goes up by one after a new download. */
    t: number;
    /** No thumbnail is expected for now; one can still come. */
    x: boolean;
    /** The full comment. */
    m: string;
    /** The price badge (lowest ever, discount); left out when there is none. */
    s?: string;
    /** The tooltip of the price column; left out when there is no price record. */
    h?: string;
    /** The score in whole points (0 to 100), for its bar; left out when there is no score. */
    p?: number;
    /** The reviews' rating class, coloured as on Steam; left out when there is none. */
    r?: "positive" | "mixed" | "negative";
    /**
     * The thumbnail opens the store page, as the game is not owned (wishlist); left out when it
     * opens the game's page in the Steam library.
     */
    w?: boolean;
    /** Where the game can go in the play queue; left out when it is not in it. */
    q?: { up: boolean; down: boolean };
};

/** A change of the play queue; add puts the games at the end, in this order. */
export type QueueChange =
    { add: number[] } | { remove: number[] } | { up: number } | { down: number } | { top: number };

export type Note = {
    status: NoteStatus | null;
    rating: number | null;
    text: string;
    /** YYYY-MM-DD; kept under another status, but it only counts for a finished game. */
    finished_on: string | null;
};

/**
 * The note fields to change: missing fields stay, null clears; an empty string clears the comment.
 * Setting the status to finished without finished_on fills in today when there is no day yet.
 */
export type NoteChange = {
    status?: NoteStatus | null;
    rating?: number | null;
    text?: string;
    finished_on?: string | null;
};

/** The user's own tags to add and remove, in the same change as a note. */
export type TagChange = { add_tags?: string[]; remove_tags?: string[] };

/** tags are the user's own, in display order. */
export type NoteEdit = { account: number; id: number; name: string; note: Note; tags: string[] };

/** One of Steam's own actions for a game, its install folder or a desktop shortcut (GameAction in src/app/game_actions.rs). */
export type GameAction =
    | "play"
    | "install"
    | "library"
    | "properties"
    | "desktop_shortcut"
    | "open_folder"
    | "verify"
    | "back_up"
    | "uninstall"
    | "achievements"
    | "news"
    | "community_hub"
    | "discussions"
    | "guides"
    | "reviews"
    | "workshop"
    | "screenshots"
    | "dlc"
    | "points_shop"
    | "support";

/** A game action in a menu, with its label. */
export type GameActionItem = { action: GameAction; label: string };

/** What the target price of a game is set with (TargetEdit in src/app/targets.rs). */
export type TargetEdit = {
    account: number;
    /** The store region whose currency the amount is in. */
    region: Region;
    /** The text before and after the amount. */
    before: string;
    after: string;
    /** In whole main units; null when not set. */
    amount: number | null;
    /** What a new target starts at. */
    start: number;
};

/** The contents of the details panel. */
export type Details = {
    id: number;
    name: string;
    /** Thumbnail version and whether none is expected for now, as in Row. */
    t: number;
    x: boolean;
    tags: Option[];
    /** Look fields up by id; the label is only for display. */
    fields: { id: string; label: string; value: string }[];
    /**
     * The language of the achievement names that came from the API; read the list again when it
     * changes.
     */
    achievement_lang: string | null;
    /** When the achievements' rates were fetched; read the list again when it changes. */
    achievement_rates_at: number | null;
    news: News;
    dlc: DlcState;
    /** The value and weight of each score factor, one per line. */
    score: string;
    history: GameHistory;
    /** The notes; null when not read, with the reason in note_problem. */
    note: NoteEdit | null;
    note_problem: string | null;
    /** Whether the game is in the play queue. */
    queued: boolean;
    /** To set the target price with; null when the game has no price here. */
    target: TargetEdit | null;
    /** Steam's own actions for the game, in menu groups; the back end decides which. */
    actions: GameActionItem[][];
    /** As in Ui. */
    version: number;
};

/** A game's news in the details panel (News in src/app/news.rs), the newest first. */
export type News = {
    /** The titles are plain text; link tells whether the item can be opened. */
    items: { id: string; title: string; about: string; link: boolean }[];
    /** Said in place of the items; null when there are some. */
    note: string | null;
    /** A reply may be on its way. */
    awaited: boolean;
};

/** What the details say about the game's DLC list (DlcState in src/app/dlc.rs). */
export type DlcState = {
    /** How many are known by now. */
    count: number;
    /** Read the list again when it changes. */
    changes: number;
};

/** A game's DLC in the details panel (DlcList in src/app/dlc.rs), in display order. */
export type DlcList = {
    /** A name is plain text, and null while it is on its way. */
    items: { id: number; name: string | null; marks: string[] }[];
    /** Said in place of the items; null when there are some. */
    note: string | null;
    /** What to know about the list. */
    hints: string[];
    /** The list, or some of the names, may be on their way. */
    awaited: boolean;
};

/** The order of the achievement list (AchievementOrder in src/app/achievements.rs). */
export type AchievementOrder = "locked_first" | "rarest_first";

/** One achievement in the details panel; already in display order. */
export type Achievement = {
    id: number;
    name: string;
    desc: string;
    /** Hidden and not unlocked: the contents are not shown yet. */
    secret: boolean;
    status: string;
    /** How many of all players have it; null when that is not known. */
    rate: string | null;
    /** The player has it and few others do. */
    rare: boolean;
};

/** One bar of the chart. */
export type Bar = {
    /** The full date, month, or start and end dates. */
    label: string;
    /** The short date used on the chart. */
    short: string;
    /** Its height: minutes, or a number of achievements. */
    value: number;
    text: string;
};

/** A statistics period; all is every day known of, year the last 365 days. */
export type Period = "days30" | "days90" | "year" | "all" | { calendar: number };

/** How long one bar of a chart is. */
export type Unit = "day" | "week" | "month" | "year";

/** A game in a list of the statistics, which is sorted by value (as in Bar). */
export type StatsGame = { id: number; name: string; value: number; text: string };

/** Play statistics of one period. */
export type Stats = {
    /** The day recording began; null when there is no record yet. */
    since: string | null;
    /** Whether any day of the period was recorded; without one there is no total to show. */
    recorded: boolean;
    total: string;
    /** Hours may include time from before this period. */
    earlier: boolean;
    unit: Unit;
    bars: Bar[];
    games: StatsGame[];
    /** The games finished in this period, the latest first; date is YYYY-MM-DD. */
    finished: { id: number; name: string; date: string }[];
    achievements: {
        /** How many were unlocked in how many games, or why that is not told. */
        summary: string;
        /** What the numbers leave out, in sentences. */
        notes: string[];
        unit: Unit;
        bars: Bar[];
        /** Those with the most; empty when none was unlocked in this period. */
        games: StatsGame[];
    };
    /** More about a calendar year, in sentences; empty for the other periods. */
    facts: string[];
    /** The calendar years that can be chosen, the latest first. */
    years: number[];
};

export type PriceItem = {
    /** Unix seconds. */
    at: number;
    cents: number;
    date: string;
    price: string;
    discount: string;
    /** The lowest price since recording began, and there was a higher price. */
    low: boolean;
};

/** The history of one game. */
export type GameHistory = {
    /** The hours of the past year; null when there is no record. */
    play: {
        since: string;
        total: string;
        minutes: number;
        earlier: boolean;
        unit: Unit;
        bars: Bar[];
    } | null;
    /** null when there is no price record. */
    price: {
        /** In ascending time. */
        points: PriceItem[];
        /** Recorded while the clock was set ahead; not drawn on the chart. */
        future: PriceItem[];
        /** The time (Unix seconds) and date a price was last fetched; the chart runs to here. */
        until: number;
        until_date: string;
        low: string;
        /** The user's target price, drawn as a line. */
        target: { cents: number; price: string } | null;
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
    /** The widths that the user chose, by column id; one left out has the default width. */
    | { type: "column_widths"; widths: Record<string, number> }
    | { type: "show_column"; id: string; shown: boolean }
    /** One place up, that is to the left in the table, or down. */
    | { type: "move_column"; id: string; up: boolean }
    /** Show the columns of a new installation, in their order; the widths stay. */
    | { type: "reset_columns" }
    /** Carries only the fields to change; the rest stay. */
    | { type: "filter"; filter: Partial<Filter> }
    | { type: "filter_item"; item: FilterItem; on: boolean }
    /** The menu of the filter by friends was opened; asks Steam who they are. */
    | { type: "friend_list" }
    | { type: "clear_extra" }
    | { type: "move_sort"; field: string; forward: boolean }
    | { type: "flip_sort"; field: string }
    | { type: "remove_sort"; field: string }
    | { type: "add_sort"; field: string }
    | { type: "header"; field: string; shift: boolean }
    | { type: "weight"; index: number; value: number }
    | { type: "preset"; index: number }
    | { type: "tag_pref"; id: number; pref: number | null }
    /** The saves of a remark with the same editor, a number for one open editor, are undone at once. */
    | {
          type: "save_note";
          account: number;
          id: number;
          change: NoteChange & TagChange;
          editor?: number;
      }
    | { type: "bulk_note"; account: number; ids: number[]; change: NoteChange & TagChange }
    /** Everywhere in the account, and in the filter and the views. */
    | { type: "rename_my_tag"; account: number; from: string; to: string }
    | { type: "delete_my_tag"; account: number; name: string }
    /** Null clears it. */
    | { type: "set_target"; account: number; id: number; region: Region; amount: number | null }
    | { type: "queue"; account: number; change: QueueChange }
    /** Take back the last change of notes, own tags, target prices or the queue. */
    | { type: "undo" }
    | { type: "force"; id: number }
    | { type: "open_steam"; id: number }
    /** A click on the table thumbnail; the back end decides between library and store page. */
    | { type: "open_thumb"; id: number }
    | { type: "open_store"; id: number }
    /** An item of the game's news; the back end has its address. */
    | { type: "open_news"; id: number; item: string }
    /** One of Steam's own actions for the game, or its install folder; done only when offered. */
    | { type: "game"; id: number; action: GameAction }
    | { type: "dismiss_error"; line: string }
    | { type: "dismiss_dropped" }
    | { type: "dismiss_notice" }
    /** Turn the automatic update check on or off. */
    | { type: "auto_check"; on: boolean }
    /** Turn the automatic backups on or off. */
    | { type: "automatic_backup"; on: boolean }
    /** Do not offer this version again after an automatic check. */
    | { type: "skip_update"; version: string };

/** A backup the app made by itself. */
export interface AutomaticBackup {
    path: string;
    /** The local date and time it was made. */
    date: string;
}

/** A version found by a check; notes are shown as plain text. */
export type UpdateOffer = { version: string; notes?: string };

/** The "update" event (UpdateEvent in src/update.rs). */
export type UpdateEvent =
    | ({ state: "available" } & UpdateOffer)
    /** total is missing when the server does not say. */
    | ({ state: "downloading"; done: number; total?: number } & UpdateOffer)
    /** Input is blocked while the app gets ready and the installer starts. */
    | ({ state: "installing" } & UpdateOffer)
    /** Without a version, a check the user asked for failed; with one, it can be tried again. */
    | { state: "failed"; version?: string; notes?: string; message: string }
    /** A check the user asked for found no newer version. */
    | { state: "none" };

/**
 * When ok is false the action was not done (notes not saved, duplicate view name); the reason is in
 * the error bar.
 */
export type Acted = { version: number; ok: boolean };

/**
 * Sends an action; returns the state version that holds its result, or null when it was not done
 * (the reason shows on screen).
 */
export type Run = (action: Action) => Promise<number | null>;
