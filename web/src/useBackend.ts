import { useEffect, useState } from "react";
import { getRows, getUi, onChanged } from "./api";
import { setLang } from "./i18n";
import type { Row, Ui } from "./types";

/**
 * A mirror of the backend state. A notice fetches it again; a notice during a fetch fetches once
 * more after it ends, so two requests never run at once, and a slower old result never overwrites a
 * newer one.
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
                    // Rows not read this time are read at the next update.
                    wantRows ||= includeRows;
                    if (!stopped) setFailure(String(e));
                }
            }
            busy = false;
        };

        // Subscribe before fetching the first state, so no change in between is missed.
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
