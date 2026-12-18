import { useEffect, useRef, useState } from "react";

const DELAY_MS = 150;

/** Fields with input not sent yet. */
const waiting = new Set<() => void>();

/** Fields where an input method is composing. */
let composing: Element | null = null;
document.addEventListener("compositionstart", (e) => {
    composing = e.target as Element;
});
document.addEventListener("compositionend", () => {
    composing = null;
    window.setTimeout(flushDrafts, DELAY_MS);
});

/**
 * Sends all input not sent yet at once, in the order it was typed; not during composition, unless
 * the window is closing.
 */
export function flushDrafts(closing = false) {
    // A field removed during composition gets no compositionend.
    if (composing?.isConnected && !closing) return;
    const all = [...waiting];
    // Cleared first: sending calls this again, and later input must not go first.
    waiting.clear();
    for (const flush of all) flush();
}

/**
 * Returns "there is new input": calls flush after a pause; also called when a dialog or panel
 * closes, to send what is left.
 */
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
 * The typed value shows on screen first and goes to the backend after a pause. send returns the
 * state version it was handled in; the backend value replaces the input only from that version on,
 * because an old state fetched before sending may arrive later. null means it was not done: the
 * input stays until it changes again and is sent.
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
            // When new input comes while sending, wait until that send is done.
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
