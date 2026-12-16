import { useEffect, useState } from "react";
import { exportNotes, importNotes, notesPath } from "./api";
import type { FileJob } from "./useFileJob";

/** 備份視窗裡，只處理目前帳號註記的那一區。 */
export function NotesFileSection({ job }: { job: FileJob }) {
    const { busy, result } = job;
    const [path, setPath] = useState("");
    useEffect(() => {
        notesPath().then(setPath, () => {});
    }, []);
    return (
        <section aria-label="只有目前帳號的註記">
            <h3>只有目前帳號的註記</h3>
            <p>
                目前帳號的註記存成 JSON 檔，換電腦時可以帶走；匯入時檔案裡有的遊戲會覆寫現有註記。
            </p>
            <label className="block">
                檔案
                <input value={path} disabled={busy} onChange={(e) => setPath(e.target.value)} />
            </label>
            <div className="inline">
                <button
                    type="button"
                    disabled={busy}
                    onClick={() => job.start("notes", () => exportNotes(path))}
                >
                    匯出
                </button>
                <button
                    type="button"
                    disabled={busy}
                    onClick={() => job.start("notes", () => importNotes(path))}
                >
                    匯入
                </button>
            </div>
            {result?.section === "notes" && <p role="status">{result.message}</p>}
        </section>
    );
}
