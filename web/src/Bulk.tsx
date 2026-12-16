import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { Dialog } from "./Dialog";
import { focusList } from "./list";
import { RATINGS, Radio } from "./NoteDialog";
import type { NoteChange, Ui } from "./types";

/** 選了兩款以上時的款數與操作。 */
export function BulkBar({
    count,
    edit,
    clear,
}: {
    count: number;
    edit: () => void;
    clear: () => void;
}) {
    const many = count > 1;
    return (
        <>
            {/* 一直留在畫面上，內容改變時螢幕閱讀器才會讀出來。 */}
            <span role="status">{many && `已選 ${count} 款`}</span>
            {many && <BulkButtons edit={edit} clear={clear} />}
        </>
    );
}

function BulkButtons({ edit, clear }: { edit: () => void; clear: () => void }) {
    const ref = useRef<HTMLSpanElement>(null);
    // 按鈕消失時焦點還給清單，才能接著用方向鍵。
    useLayoutEffect(() => {
        const el = ref.current;
        return () => {
            if (el?.contains(document.activeElement)) focusList();
        };
    }, []);
    // 在 window 捕捉，比詳細面板先收到：先取消多選，再按一次才關面板。
    useEffect(() => {
        const onKey = (e: KeyboardEvent) => {
            if (e.key !== "Escape" || e.isComposing) return;
            if ((e.target as Element).closest?.("header, dialog, .details")) return;
            if (document.querySelector(".panel, .menu, dialog[open]")) return;
            e.stopPropagation();
            clear();
        };
        window.addEventListener("keydown", onKey, true);
        return () => window.removeEventListener("keydown", onKey, true);
    }, [clear]);
    return (
        <span className="bulk" ref={ref}>
            <button type="button" className="small" onClick={edit}>
                設定狀態與自評…
            </button>
            <button type="button" className="small" onClick={clear}>
                取消多選
            </button>
        </span>
    );
}

/** 一次改多款：選好要改的欄位，看過款數再套用。 */
export function BulkDialog({
    count,
    statuses,
    apply,
    close,
}: {
    count: number;
    statuses: Ui["statuses"];
    /** 沒有存成時回傳 null。 */
    apply: (change: NoteChange) => Promise<number | null>;
    close: () => void;
}) {
    const [change, setChange] = useState<NoteChange>({});
    const [busy, setBusy] = useState(false);
    return (
        <Dialog title={`設定 ${count} 款的狀態與自評`} close={close}>
            <Choices
                legend="狀態"
                options={statuses}
                value={change.status}
                pick={(status) => setChange({ ...change, status })}
            />
            <Choices
                legend="自評"
                options={RATINGS.map((r) => ({ value: r, label: "★".repeat(r) }))}
                value={change.rating}
                pick={(rating) => setChange({ ...change, rating })}
            />
            <p>這 {count} 款原本的設定會被取代，無法復原。備註文字不變。</p>
            <div className="inline">
                <button
                    type="button"
                    disabled={busy || (change.status === undefined && change.rating === undefined)}
                    onClick={async () => {
                        setBusy(true);
                        // 沒有存成時留著視窗，可以再按一次；原因在錯誤列。
                        if ((await apply(change)) !== null) close();
                        setBusy(false);
                    }}
                >
                    套用到 {count} 款
                </button>
                <button type="button" onClick={close}>
                    取消
                </button>
            </div>
        </Dialog>
    );
}

/** undefined 是不改，null 是清除。 */
function Choices<T extends string | number>({
    legend,
    options,
    value,
    pick,
}: {
    legend: string;
    options: { value: T; label: string }[];
    value: T | null | undefined;
    pick: (value: T | null | undefined) => void;
}) {
    const group = useId();
    const all = [{ value: undefined, label: "不改" }, { value: null, label: "未設定" }, ...options];
    return (
        <fieldset>
            <legend>{legend}</legend>
            {all.map((o) => (
                <Radio
                    key={String(o.value)}
                    name={`bulk-${group}`}
                    label={o.label}
                    on={value === o.value}
                    pick={() => pick(o.value)}
                />
            ))}
        </fieldset>
    );
}
