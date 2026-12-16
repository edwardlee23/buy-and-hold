import { useEffect, useState } from "react";
import { backupPath, checkBackup, exportBackup, restoreBackup } from "./api";
import { Dialog } from "./Dialog";
import { NotesFileSection } from "./NotesFileDialog";
import type { FileJob } from "./useFileJob";

export function BackupDialog({ job, close }: { job: FileJob; close: () => void }) {
    return (
        <Dialog title="備份與還原" close={close}>
            <BackupSection job={job} />
            <NotesFileSection job={job} />
        </Dialog>
    );
}

function BackupSection({ job }: { job: FileJob }) {
    const { busy, result } = job;
    const [path, setPath] = useState("");
    /** 檢查過的備份內容；有值才能還原。 */
    const [summary, setSummary] = useState<string[] | null>(null);
    useEffect(() => {
        backupPath().then(setPath, () => {});
    }, []);
    const run = (work: () => Promise<string | null>) => {
        setSummary(null);
        job.start("all", work);
    };
    const check = async () => {
        setSummary(await checkBackup(path));
        return null;
    };
    return (
        <section aria-label="全部資料">
            <h3>全部資料</h3>
            <p>
                所有帳號的註記、遊玩與價格紀錄，以及設定與檢視，存成一個檔案。不含 API
                key，換電腦後要重新輸入。
            </p>
            <p className="hint">
                檔案含這台電腦上所有帳號的 Steam 帳號代號、遊玩時數與你寫的備註，請不要公開分享。
            </p>
            <label className="block">
                檔案
                <input
                    value={path}
                    disabled={busy}
                    onChange={(e) => {
                        setPath(e.target.value);
                        setSummary(null);
                    }}
                />
            </label>
            <div className="inline">
                <button type="button" disabled={busy} onClick={() => run(() => exportBackup(path))}>
                    備份
                </button>
                <button type="button" disabled={busy} onClick={() => run(check)}>
                    檢查檔案
                </button>
            </div>
            {summary && (
                <>
                    <ul>
                        {summary.map((line) => (
                            <li key={line}>{line}</li>
                        ))}
                    </ul>
                    <p>
                        還原會合併註記與紀錄：註記留較新的，紀錄兩邊都留。刪掉過的註記如果在備份裡，會再出現。還原前會先把現有資料另存一份。
                    </p>
                    <button type="button" disabled={busy} onClick={() => run(restoreBackup)}>
                        還原
                    </button>
                </>
            )}
            {result?.section === "all" && <p role="status">{result.message}</p>}
        </section>
    );
}
