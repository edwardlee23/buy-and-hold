import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { Dialog } from "./Dialog";
import { t } from "./i18n";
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
            <span role="status">{many && t("bulk.selected", { count })}</span>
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
                {t("bulk.edit")}
            </button>
            <button type="button" className="small" onClick={clear}>
                {t("bulk.clear")}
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
        <Dialog title={t("bulk.title", { count })} close={close}>
            <Choices
                legend={t("note.status_label")}
                options={statuses}
                value={change.status}
                pick={(status) => setChange({ ...change, status })}
            />
            <Choices
                legend={t("note.rating_label")}
                options={RATINGS.map((r) => ({ value: r, label: "★".repeat(r) }))}
                value={change.rating}
                pick={(rating) => setChange({ ...change, rating })}
            />
            <p>{t("bulk.warning", { count })}</p>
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
                    {t("bulk.apply", { count })}
                </button>
                <button type="button" onClick={close}>
                    {t("button.cancel")}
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
    const all = [
        { value: undefined, label: t("bulk.unchanged") },
        { value: null, label: t("note.not_set") },
        ...options,
    ];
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
