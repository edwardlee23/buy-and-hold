// Input on its way from a field to the back end. The field shows what is typed at once, and nothing
// typed may get lost or overtake another change, so all fields share one path:
//
// 1. Typing puts the field in waiting. After a pause flushDrafts sends all of waiting, in order. An
//    action (run in App.tsx) and a field that goes away do so at once, so that input is handled
//    before what came after it. While an input method composes, the text is not final and waits.
// 2. The send is in sending until the back end answers. useDraft then shows the draft until a state
//    that includes it arrives, as an older one may still come.
// 3. A send that fails is not repeated by itself, which could fail forever: App shows the error, and
//    the input stays in the field until it changes again or the app is about to end.
//
// Before the app ends, sendAll sends what waits, half-composed text too, and through checks what
// failed and what a field holds back until it is left (OptionalNumber in Filters.tsx). Closing the
// window cannot be put off for long (CLOSE_WAIT in src/shell/mod.rs), so a second failure there
// loses the input. An update can wait: saveDrafts looks at every result and at every field shown,
// and unless all is saved the update is not installed.

import { useEffect, useRef, useState } from "react";

const DELAY_MS = 150;

/** Fields with input not sent yet. */
const waiting = new Set<() => void>();

/** Sends and actions under way; each resolves to whether it was saved or done. */
const sending = new Set<Promise<boolean>>();

/**
 * One entry per field shown: whether all of its input is saved, and how to queue input that is not
 * in waiting: its last send failed, or the field holds it back until it is left.
 */
const checks = new Set<{ saved: () => boolean; resend: () => void }>();

/** Keeps a send in sending until it is done; returns it. */
export function track(send: Promise<boolean>): Promise<boolean> {
    const settled = send.catch(() => false);
    sending.add(settled);
    settled.then(() => sending.delete(settled));
    return settled;
}

/**
 * Registers check for as long as the field is shown; before the app ends, resend is called to
 * queue input that is not in waiting (see checks).
 */
export function useSavedCheck(check: () => boolean, resend: () => void) {
    const latest = useRef({ check, resend });
    latest.current = { check, resend };
    useEffect(() => {
        const f = { saved: () => latest.current.check(), resend: () => latest.current.resend() };
        checks.add(f);
        return () => {
            checks.delete(f);
        };
    }, []);
}

/** The fields that must know of an undo (useUndo). */
const undoWatchers = new Set<(done: Promise<number | null>) => void>();

/** Tells the fields of an undo just asked for; done resolves as send does in useDraft. */
export function announceUndo(done: Promise<number | null>) {
    for (const watch of undoWatchers) watch(done);
}

/** Calls watch at every undo for as long as the field is shown. */
export function useUndo(watch: (done: Promise<number | null>) => void) {
    const latest = useRef(watch);
    latest.current = watch;
    useEffect(() => {
        const f = (done: Promise<number | null>) => latest.current(done);
        undoWatchers.add(f);
        return () => {
            undoWatchers.delete(f);
        };
    }, []);
}

/**
 * Before the app ends: sends all input not sent yet, also during composition or held back by its
 * field, and again input whose last send failed.
 */
export function sendAll() {
    for (const field of checks) field.resend();
    flushDrafts(true);
}

/**
 * Before an update: sends all input as sendAll does, waits for every send and action under way, and
 * returns whether all of it was saved. Input that was not saved stays, as after any failure.
 */
export async function saveDrafts(): Promise<boolean> {
    sendAll();
    let saved = true;
    while (sending.size > 0) {
        const results = await Promise.all(sending);
        saved = saved && results.every(Boolean);
    }
    return saved && [...checks].every((field) => field.saved());
}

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
    /** The latest input until the backend has saved it. */
    const unsaved = useRef<typeof draft>(null);
    /** The latest input when its send failed. */
    const failed = useRef<typeof draft>(null);
    const schedule = useDelayed(() => {
        const next = pending.current;
        pending.current = null;
        if (!next) return;
        track(
            send(next.value).then((sent) => {
                // When new input comes while sending, wait until that send is done.
                // Kept as it is on failure, so a resend of the same input is recognized.
                setDraft((d) => (d === next && sent !== null ? { ...d, sent } : d));
                if (unsaved.current === next) {
                    if (sent !== null) unsaved.current = null;
                    else failed.current = next;
                }
                return sent !== null;
            }),
        );
    });
    useSavedCheck(
        () => unsaved.current === null,
        () => {
            const again = failed.current;
            failed.current = null;
            // Only while it is still the latest input and no newer one waits.
            if (!again || again !== unsaved.current || pending.current) return;
            pending.current = again;
            schedule();
        },
    );

    useEffect(() => {
        if (!draft || draft.sent === null || version < draft.sent) return;
        setDraft((d) => (d === draft ? null : d));
    }, [draft, version]);

    const change = (v: T) => {
        pending.current = { value: v, sent: null };
        unsaved.current = pending.current;
        setDraft(pending.current);
        schedule();
    };
    return [draft ? draft.value : value, change];
}
