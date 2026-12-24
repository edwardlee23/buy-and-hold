import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { Dialog, useShown } from "./Dialog";
import { t } from "./i18n";
import { focusList } from "./list";
import { RATINGS, Radio } from "./NoteDialog";
import type { NoteChange, Ui } from "./types";

/** The game count and actions when two or more games are selected. */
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
            {/* Stays on screen, so screen readers read it out when its contents change. */}
            <span role="status">{many && t("bulk.selected", { count })}</span>
            {many && <BulkButtons edit={edit} clear={clear} />}
        </>
    );
}

function BulkButtons({ edit, clear }: { edit: () => void; clear: () => void }) {
    const ref = useRef<HTMLSpanElement>(null);
    // When the buttons disappear, focus goes back to the list, so the arrow keys keep working.
    useLayoutEffect(() => {
        const el = ref.current;
        return () => {
            if (el?.contains(document.activeElement)) focusList();
        };
    }, []);
    // Captured on window, before the details panel gets it: first the multi-selection is cancelled,
    // a second press closes the panel.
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

/** Changes many games at once: pick the fields to change, see the game count, then apply. */
export function BulkDialog({
    count,
    statuses,
    apply,
    close,
}: {
    count: number;
    statuses: Ui["statuses"];
    /** null when it was not saved. */
    apply: (change: NoteChange) => Promise<number | null>;
    close: () => void;
}) {
    const [change, setChange] = useState<NoteChange>({});
    const [busy, setBusy] = useState(false);
    const shown = useShown();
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
                        // When not saved, the dialog stays so it can be pressed again; the reason
                        // is in the error bar.
                        if ((await apply(change)) !== null && shown.current) close();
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

/** undefined leaves it unchanged, null clears it. */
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
