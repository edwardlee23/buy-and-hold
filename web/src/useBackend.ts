import { useEffect, useState } from "react";
import { getRows, getUi, onChanged } from "./api";
import { setLang } from "./i18n";
import type { Row, Ui } from "./types";

/**
 * 後端狀態的鏡像。收到通知就重新取得；取得期間又有通知時，結束後再取一次，
 * 不會同時有兩個請求，也就不會被較慢的舊結果蓋掉。
 */
export function useBackend(): { ui: Ui | null; rows: Row[]; failure: string | null } {
    const [ui, setUi] = useState<Ui | null>(null);
    const [rows, setRows] = useState<Row[]>([]);
    const [failure, setFailure] = useState<string | null>(null);

    useEffect(() => {
        let stopped = false;
        let busy = false;
        let wantUi = false;
        let wantRows = false;

        const load = async (withRows: boolean) => {
            wantUi = true;
            wantRows ||= withRows;
            if (busy) return;
            busy = true;
            while (wantUi && !stopped) {
                const includeRows = wantRows;
                wantUi = false;
                wantRows = false;
                try {
                    const [nextUi, nextRows] = await Promise.all([
                        getUi(),
                        includeRows ? getRows() : null,
                    ]);
                    if (stopped) return;
                    setLang(nextUi.lang);
                    setUi(nextUi);
                    if (nextRows) setRows(nextRows);
                    setFailure(null);
                } catch (e) {
                    // 這次沒讀到的列，下一次更新時再讀。
                    wantRows ||= includeRows;
                    if (!stopped) setFailure(String(e));
                }
            }
            busy = false;
        };

        // 先訂閱再取第一份，才不會漏掉中間的變更。
        const unlisten = onChanged(load);
        unlisten.then(
            () => load(true),
            (e) => setFailure(String(e)),
        );
        return () => {
            stopped = true;
            unlisten.then(
                (f) => f(),
                () => {},
            );
        };
    }, []);

    return { ui, rows, failure };
}
