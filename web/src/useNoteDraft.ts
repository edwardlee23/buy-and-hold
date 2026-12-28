import { useEffect, useRef, useState } from "react";
import type { Note, NoteChange } from "./types";
import { track, useDelayed, useSavedCheck, useUndo } from "./useDraft";

type Field = keyof Note;
type Value = Note[Field];
/** The input of one field, and how far it has been sent. */
type Item = { value: Value; step: "new" | "sending" | "failed" | "saved" };
type Draft = Partial<Record<Field, Item>>;

/** A comment of only whitespace is saved as empty by the backend. */
const plain = (v: Value) => (typeof v === "string" && !v.trim() ? "" : v);

const fields = (draft: Draft) => Object.entries(draft) as [Field, Item][];
const values = (items: [Field, Item][]): NoteChange =>
    Object.fromEntries(items.map(([field, item]) => [field, item.value]));

/**
 * Note input; like useDraft it shows first and sends after a pause, but each field records how far
 * it got: a saved one is not sent again, an unsaved one stays and goes with the next change. When
 * the backend value later changes elsewhere, the input is dropped, so the old value does not
 * overwrite the new one. An undo is the exception: it takes back an older, saved value and could not
 * bring back input that failed to save, so that input stays. send returns the state version it was
 * handled in, or null when not saved.
 */
export function useNoteDraft(
    note: Note,
    version: number,
    send: (change: NoteChange) => Promise<number | null>,
): [Note, (change: NoteChange) => void] {
    const [draft, setDraft] = useState<Draft>({});
    // Sending and receiving results happen outside rendering, and must read the latest input.
    const now = useRef(draft);
    const update = (next: Draft) => {
        now.current = next;
        setDraft(next);
    };
    const latest = useRef({ note, version });
    latest.current = { note, version };
    /**
     * The backend value at that version: what this field last saved, or what it saw when saving
     * failed.
     */
    const known = useRef<Partial<Record<Field, { value: Value; version: number }>>>({});

    /** The undos not answered yet, and the version that the last one was done in. */
    const undo = useRef({ open: 0, version: 0 });
    useUndo(async (done) => {
        undo.current.open += 1;
        const version = await done;
        undo.current.open -= 1;
        if (version !== null) undo.current.version = version;
        // Compared again: a value seen before the answer was not judged.
        update({ ...now.current });
    });

    /** Sends the new input, with the failed one; resolves to whether it was saved. With again, failed
     * input alone is sent too. */
    const sendNew = async (again = false) => {
        const items = fields(now.current);
        const due = (item: Item) => item.step === "new" || (again && item.step === "failed");
        if (!items.some(([, item]) => due(item))) return true;
        const sent = items
            .filter(([, item]) => item.step === "new" || item.step === "failed")
            .map(([field, item]): [Field, Item] => [field, { ...item, step: "sending" }]);
        update({ ...now.current, ...Object.fromEntries(sent) });
        const done = await send(values(sent));
        const next = { ...now.current };
        for (const [field, item] of sent) {
            if (done !== null) {
                known.current[field] = { value: item.value, version: done };
            } else if (latest.current.version >= (known.current[field]?.version ?? 0)) {
                // Not recorded while the value this field saved is not shown yet; otherwise its
                // arrival would count as a change made elsewhere.
                const { note, version } = latest.current;
                known.current[field] = { value: note[field], version };
            }
            // When new input comes while sending, wait until that send is done.
            if (next[field] === item)
                next[field] = { ...item, step: done === null ? "failed" : "saved" };
        }
        update(next);
        return done !== null;
    };
    /** The next send includes failed input even without new input (before the app ends). */
    const resend = useRef(false);
    const schedule = useDelayed(() => {
        const again = resend.current;
        resend.current = false;
        track(sendNew(again));
    });
    useSavedCheck(
        () => fields(now.current).every(([, item]) => item.step === "saved"),
        () => {
            if (!fields(now.current).some(([, item]) => item.step === "failed")) return;
            resend.current = true;
            schedule();
        },
    );

    // Compared every time: a backend value other than the expected one was changed elsewhere.
    useEffect(() => {
        const kept = fields(draft).filter(([field, item]) => {
            const base = known.current[field];
            if (item.step === "new" || item.step === "sending" || !base) return true;
            // Input that failed before the last undo: the value after that undo is the expected one.
            const undone = undo.current.open > 0 ? Infinity : undo.current.version;
            if (item.step === "failed" && base.version < undone) {
                if (version >= undone) known.current[field] = { value: note[field], version };
                return true;
            }
            return version < base.version || plain(base.value) === plain(note[field]);
        });
        if (kept.length < fields(draft).length) {
            now.current = Object.fromEntries(kept);
            setDraft(now.current);
        }
    }, [draft, note, version]);

    const change = (patch: NoteChange) => {
        const items = Object.entries(patch).map(([field, value]) => [
            field,
            { value, step: "new" },
        ]);
        update({ ...now.current, ...Object.fromEntries(items) });
        schedule();
    };
    return [{ ...note, ...values(fields(draft)) }, change];
}
