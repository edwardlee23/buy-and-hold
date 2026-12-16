import { useEffect, useRef, useState } from "react";
import type { Note, NoteChange } from "./types";
import { useDelayed } from "./useDraft";

type Field = keyof Note;
type Value = Note[Field];
/** 一個欄位的輸入，和它送到哪一步。 */
type Item = { value: Value; step: "new" | "sending" | "failed" | "saved" };
type Draft = Partial<Record<Field, Item>>;

/** 備註只有空白時，後端存成空的。 */
const plain = (v: Value) => (typeof v === "string" && !v.trim() ? "" : v);

const fields = (draft: Draft) => Object.entries(draft) as [Field, Item][];
const values = (items: [Field, Item][]): NoteChange =>
    Object.fromEntries(items.map(([field, item]) => [field, item.value]));

/**
 * 註記的輸入；和 useDraft 一樣先顯示、停頓一下才送，但每個欄位各自記錄送到哪一步：
 * 存成功的不再重送，沒存成的留著，下次改動時一起送。後端的值之後在別處變了就放掉輸入，
 * 才不會拿舊的蓋掉新的。
 * send 回傳處理完的狀態版本，沒有存成是 null。
 */
export function useNoteDraft(
    note: Note,
    version: number,
    send: (change: NoteChange) => Promise<number | null>,
): [Note, (change: NoteChange) => void] {
    const [draft, setDraft] = useState<Draft>({});
    // 送出與收到結果都不在繪製時，要讀得到最新的輸入。
    const now = useRef(draft);
    const update = (next: Draft) => {
        now.current = next;
        setDraft(next);
    };
    const latest = useRef({ note, version });
    latest.current = { note, version };
    /** 後端在那一版的值：自己最後存成功的，或存檔失敗時看到的。 */
    const known = useRef<Partial<Record<Field, { value: Value; version: number }>>>({});

    const schedule = useDelayed(async () => {
        const items = fields(now.current);
        if (!items.some(([, item]) => item.step === "new")) return;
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
                // 自己存成功的值還沒顯示出來時不記，不然它到了會被當成別處改的。
                const { note, version } = latest.current;
                known.current[field] = { value: note[field], version };
            }
            // 送出期間又有新的輸入時，等那一次送完。
            if (next[field] === item)
                next[field] = { ...item, step: done === null ? "failed" : "saved" };
        }
        update(next);
    });

    // 每次都比對：後端的值不是預期的那個，就是別處改過。
    useEffect(() => {
        const kept = fields(draft).filter(([field, item]) => {
            const base = known.current[field];
            if (item.step === "new" || item.step === "sending" || !base) return true;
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
