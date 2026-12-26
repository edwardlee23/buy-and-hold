import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type {
    Achievement,
    AchievementOrder,
    Acted,
    Action,
    AutomaticBackup,
    Details,
    DlcList,
    GameActionItem,
    NoteEdit,
    Period,
    Row,
    Stats,
    Ui,
    UpdateEvent,
} from "./types";

export const getUi = () => invoke<Ui>("get_ui");

/** Rows come back as bytes, which saves IPC encoding large data again. */
export async function getRows(): Promise<Row[]> {
    const bytes = await invoke<ArrayBuffer>("get_rows");
    return JSON.parse(new TextDecoder().decode(bytes));
}

export const act = (action: Action) => invoke<Acted>("act", { action });
export const explain = (id: number) => invoke<string>("explain", { id });
export const getNote = (id: number) => invoke<NoteEdit>("get_note", { id });
export const setKey = (key: string) => invoke<void>("set_key", { key });
export const deleteKey = () => invoke<void>("delete_key");
export const notesPath = () => invoke<string>("notes_path");
export const exportNotes = (path: string) => invoke<string>("export_notes", { path });
export const importNotes = (path: string) => invoke<string>("import_notes", { path });

export const backupPath = () => invoke<string>("backup_path");
export const exportBackup = (path: string) => invoke<string>("export_backup", { path });
/** The backups the app made by itself, the newest first. */
export const automaticBackups = () => invoke<AutomaticBackup[]>("automatic_backups");
/** Returns a summary of the contents; restoreBackup restores this one. */
export const checkBackup = (path: string) => invoke<string[]>("check_backup", { path });
export const restoreBackup = () => invoke<string>("restore_backup");

/** The backend state changed; a payload of true means the table rows changed too. */
export const onChanged = (f: (rows: boolean) => void) =>
    listen<boolean>("changed", (e) => f(e.payload));

/**
 * The window is about to close; call finishClose once input is sent. If it is not called for too
 * long, the backend closes anyway.
 */
export const onClosing = (f: () => void) => listen("closing", f);
export const finishClose = () => invoke<void>("finish_close");

/**
 * An update is about to be installed; send all unsaved input, then report with flushed whether
 * all of it was saved. Without true the update is not installed.
 */
export const onFlush = (f: () => void) => listen("flush", f);
export const flushed = (ok: boolean) => invoke<void>("flushed", { ok });

/** What the update bar shows when the page starts; later changes come with onUpdate. */
export const getUpdate = () => invoke<UpdateEvent | null>("get_update");
/** Looks for a new version; the result comes with onUpdate. */
export const checkUpdate = () => invoke<void>("check_update");
/** Downloads and installs the version last offered; progress and failures come with onUpdate. */
export const installUpdate = () => invoke<void>("install_update");
export const onUpdate = (f: (e: UpdateEvent) => void) =>
    listen<UpdateEvent>("update", (e) => f(e.payload));

/** The thumbnail URL (the custom protocol of src/shell/thumb.rs), whose form depends on the system. */
export const thumbUrl = (id: number, version: number) =>
    `${convertFileSrc(String(id), "thumb")}?v=${version}`;

/** null when not in the current list. */
export const getDetails = (id: number) => invoke<Details | null>("get_details", { id });

/** Steam's own actions for the game, in menu groups; none when it is not in the current list. */
export const getGameActions = (id: number) =>
    invoke<GameActionItem[][]>("get_game_actions", { id });

/** Rejects with the reason when there is no list to show. */
export const getAchievements = (id: number, order: AchievementOrder) =>
    invoke<Achievement[]>("get_achievements", { id, order });

/** Asks for the game's news when it is not known, or old; it comes with the details. */
export const requestNews = (id: number) => invoke<void>("request_news", { id });

/** The game's DLC; what is not known, or old, is asked for, and Details.dlc then changes. */
export const getDlc = (id: number) => invoke<DlcList>("get_dlc", { id });

export const getStats = (period: Period) => invoke<Stats>("get_stats", { period });
