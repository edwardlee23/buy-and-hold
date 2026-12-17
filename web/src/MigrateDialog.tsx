import { useEffect, useState } from "react";
import { finishClose, onClosing, runMigration, skipMigration } from "./api";
import type { MigrationReport } from "./types";

const ITEMS: Record<MigrationReport["damaged"][number], string> = {
    notes: "註記",
    history: "遊玩與價格紀錄",
    settings: "設定",
    cache: "快取",
    thumbs: "縮圖",
    key: "API key",
};

/** Files that can be fetched again; a damaged one is not kept. */
const REPLACEABLE = ["cache", "thumbs"];

/** Takes the whole window: until the user decides, there is nothing else to show. */
export function MigrateDialog({ done }: { done: () => void }) {
    const [busy, setBusy] = useState(false);
    const [report, setReport] = useState<MigrationReport | null>(null);
    const [failure, setFailure] = useState<{ retry: boolean; reason: string } | null>(null);

    // Nothing to save here, so do not let the backend wait for an answer.
    useEffect(() => {
        const unlisten = onClosing(finishClose);
        return () => {
            unlisten.then(
                (f) => f(),
                () => {},
            );
        };
    }, []);

    const start = async <T,>(work: () => Promise<T>, then: (result: T) => void, retry: boolean) => {
        setBusy(true);
        setFailure(null);
        try {
            then(await work());
        } catch (e) {
            setFailure({ retry, reason: String(e) });
        }
        setBusy(false);
    };

    return (
        <section className="migrate" aria-label="搬移舊資料">
            <h1>搬移舊資料</h1>
            {report ? (
                <Result report={report} done={done} />
            ) : (
                <>
                    <p>
                        這台電腦上有這個程式以前用舊名稱存的資料。要把註記、遊玩與價格紀錄、設定、快取和
                        API key 複製過來嗎？
                    </p>
                    <p>搬移前請先關閉舊版程式。舊資料只會被讀取，不會變動或刪除。</p>
                    <p>
                        選「略過」會以空白資料開始：舊資料會留在原處，但這個程式之後不會再詢問要不要搬移。
                    </p>
                    {failure && (
                        <p className="error" role="alert">
                            {failure.reason}
                        </p>
                    )}
                    <p role="status">{busy && "搬移中，資料多時要等一下…"}</p>
                    <div className="inline">
                        <button
                            type="button"
                            disabled={busy}
                            onClick={() => start(runMigration, setReport, true)}
                        >
                            {failure?.retry ? "重試" : "搬移"}
                        </button>
                        <button
                            type="button"
                            disabled={busy}
                            onClick={() => start(skipMigration, done, false)}
                        >
                            略過
                        </button>
                    </div>
                </>
            )}
        </section>
    );
}

function Result({ report, done }: { report: MigrationReport; done: () => void }) {
    return (
        <>
            <p role="status">
                搬移完成：{report.notes} 筆註記、{report.play_records} 筆遊玩紀錄、
                {report.price_records} 筆價格紀錄。舊資料仍在原處。
            </p>
            {report.damaged.length > 0 && (
                <>
                    <p className="error">以下項目的舊檔案已經損壞，沒有搬移：</p>
                    <ul>
                        {report.damaged.map((item) => (
                            <li key={item}>
                                {ITEMS[item]}：
                                {REPLACEABLE.includes(item)
                                    ? "會重新下載。"
                                    : "從空白開始，原檔在新的資料夾另存為 .bak。"}
                            </li>
                        ))}
                    </ul>
                </>
            )}
            {report.key_failed && (
                <p className="error">API key 沒有搬移成功，請在開始使用後重新輸入。</p>
            )}
            <div className="inline">
                <button type="button" onClick={done}>
                    開始使用
                </button>
            </div>
        </>
    );
}
