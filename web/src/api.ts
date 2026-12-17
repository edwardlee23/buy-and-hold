import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type {
    Achievement,
    Acted,
    Action,
    Details,
    MigrationReport,
    NoteEdit,
    Period,
    Row,
    Stats,
    Ui,
} from "./types";

export const getUi = () => invoke<Ui>("get_ui");

/** 列以位元組傳回，省掉 IPC 對大量資料的重複編碼。 */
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
/** 回傳內容的摘要；restoreBackup 還原的就是這一份。 */
export const checkBackup = (path: string) => invoke<string[]>("check_backup", { path });
export const restoreBackup = () => invoke<string>("restore_backup");

/** While this is "pending", only the two commands below and finishClose work. */
export const getMigration = () => invoke<"none" | "pending">("get_migration");
export const runMigration = () => invoke<MigrationReport>("run_migration");
export const skipMigration = () => invoke<void>("skip_migration");

/** 後端狀態有變；payload 為 true 表示表格的列也變了。 */
export const onChanged = (f: (rows: boolean) => void) =>
    listen<boolean>("changed", (e) => f(e.payload));

/** 視窗要關閉了；送完輸入後呼叫 finishClose，太久沒呼叫時後端會直接關閉。 */
export const onClosing = (f: () => void) => listen("closing", f);
export const finishClose = () => invoke<void>("finish_close");

/** 縮圖網址（src/shell/thumb.rs 的自訂協定）。 */
export const thumbUrl = (id: number, version: number) =>
    `http://thumb.localhost/${id}?v=${version}`;

/** 不在目前的清單裡時為 null。 */
export const getDetails = (id: number) => invoke<Details | null>("get_details", { id });

/** 沒有清單可顯示時以原因拒絕。 */
export const getAchievements = (id: number) => invoke<Achievement[]>("get_achievements", { id });

export const getStats = (period: Period) => invoke<Stats>("get_stats", { period });
