import { useEffect, useRef, useState } from "react";

const DELAY_MS = 150;

/** 還有輸入沒送出的欄位。 */
const waiting = new Set<() => void>();

/** 輸入法正在組字的欄位。 */
let composing: Element | null = null;
document.addEventListener("compositionstart", (e) => {
    composing = e.target as Element;
});
document.addEventListener("compositionend", () => {
    composing = null;
    window.setTimeout(flushDrafts, DELAY_MS);
});

/** 依輸入的順序，立刻送出所有還沒送出的輸入；組字途中先不送，除非視窗正在關閉。 */
export function flushDrafts(closing = false) {
    // 組字途中欄位被移除時不會收到 compositionend。
    if (composing?.isConnected && !closing) return;
    const all = [...waiting];
    // 先清空：送出時會再呼叫這裡，不能讓後面的先送。
    waiting.clear();
    for (const flush of all) flush();
}

/** 回傳「有新的輸入」：停頓一下才呼叫 flush；對話框或面板關掉時也呼叫，把還沒送出的送完。 */
export function useDelayed(flush: () => void): () => void {
    const latest = useRef(flush);
    latest.current = flush;
    const timer = useRef<number | null>(null);
    const run = useRef(() => {
        if (timer.current !== null) window.clearTimeout(timer.current);
        timer.current = null;
        latest.current();
    });
    useEffect(() => {
        const f = run.current;
        return () => {
            waiting.delete(f);
            f();
        };
    }, []);
    return () => {
        waiting.add(run.current);
        if (timer.current !== null) window.clearTimeout(timer.current);
        timer.current = window.setTimeout(flushDrafts, DELAY_MS);
    };
}

/**
 * 輸入中的值先顯示在畫面上，停頓一下才送到後端。
 * send 回傳處理完的狀態版本；後端的值要到那一版才取代輸入，因為送出前取得的舊狀態
 * 可能比較晚到。回傳 null 是沒有做到：留著輸入，直到再次改動並送出成功。
 */
export function useDraft<T>(
    value: T,
    version: number,
    send: (v: T) => Promise<number | null>,
): [T, (v: T) => void] {
    const [draft, setDraft] = useState<{ value: T; sent: number | null } | null>(null);
    const pending = useRef<typeof draft>(null);
    const schedule = useDelayed(() => {
        const next = pending.current;
        pending.current = null;
        if (!next) return;
        send(next.value).then((sent) => {
            // 送出期間又有新的輸入時，等那一次送完。
            setDraft((d) => (d === next ? { ...d, sent } : d));
        });
    });

    useEffect(() => {
        if (!draft || draft.sent === null || version < draft.sent) return;
        setDraft((d) => (d === draft ? null : d));
    }, [draft, version]);

    const change = (v: T) => {
        pending.current = { value: v, sent: null };
        setDraft(pending.current);
        schedule();
    };
    return [draft ? draft.value : value, change];
}
