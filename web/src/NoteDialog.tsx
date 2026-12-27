import { useId, useState } from "react";
import { DateField } from "./DateField";
import { Dialog } from "./Dialog";
import { t } from "./i18n";
import { NoteTags } from "./MyTags";
import type { MyTag, NoteEdit, Run, Ui } from "./types";
import { useNoteDraft } from "./useNoteDraft";

export const RATINGS = [1, 2, 3, 4, 5];

/** The number of the note fields opened last. */
let lastEditor = 0;

type Props = {
    edit: NoteEdit;
    statuses: Ui["statuses"];
    run: Run;
};

export function NoteDialog({
    close,
    known,
    ...props
}: Props & { known: MyTag[]; close: () => void }) {
    return (
        <Dialog title={t("note.edit_title", { game: props.edit.name })} close={close}>
            {/* Fetched when the dialog opened and never updated, so the typed text always shows. For
                the same reason it has no finish date: it would not learn the day filled in. */}
            <NoteFields {...props} version={0} />
            <NoteTags edit={props.edit} known={known} run={props.run} />
        </Dialog>
    );
}

/**
 * The note input fields; every change is saved. The key changes with the account or game, so
 * nothing is saved to the wrong place. With today, the finish date of a finished game can be changed.
 */
export function NoteFields({
    edit,
    version,
    statuses,
    today,
    run,
}: Props & { version: number; today?: string }) {
    const { account, id } = edit;
    // A remark is saved many times while it is typed; the back end undoes the saves of one editor
    // together.
    const [editor] = useState(() => ++lastEditor);
    const [note, set] = useNoteDraft(edit.note, version, (change) =>
        run({ type: "save_note", account, id, change, editor }),
    );
    // The edit dialog and the details panel may be open at once; each has its own radio group.
    const group = useId();
    return (
        <>
            <fieldset>
                <legend>{t("note.status_label")}</legend>
                <Radio
                    name={`status-${group}`}
                    label={t("note.not_set")}
                    on={note.status === null}
                    pick={() => set({ status: null })}
                />
                {statuses.map((s) => (
                    <Radio
                        key={s.value}
                        name={`status-${group}`}
                        label={s.label}
                        on={note.status === s.value}
                        pick={() => set({ status: s.value })}
                    />
                ))}
            </fieldset>
            {today && note.status === "finished" && (
                <div className="inline">
                    {t("column.finished_on")}
                    <DateField
                        label={t("column.finished_on")}
                        value={note.finished_on}
                        max={today}
                        change={(finished_on) => set({ finished_on })}
                    />
                    {note.finished_on !== null && (
                        <button type="button" onClick={() => set({ finished_on: null })}>
                            {t("note.clear_day")}
                        </button>
                    )}
                </div>
            )}
            <fieldset>
                <legend>{t("note.rating_label")}</legend>
                <Radio
                    name={`rating-${group}`}
                    label={t("note.not_set")}
                    on={note.rating === null}
                    pick={() => set({ rating: null })}
                />
                {RATINGS.map((r) => (
                    <Radio
                        key={r}
                        name={`rating-${group}`}
                        label={"★".repeat(r)}
                        on={note.rating === r}
                        pick={() => set({ rating: r })}
                    />
                ))}
            </fieldset>
            <label className="block">
                {t("note.text_label")}
                <textarea
                    rows={5}
                    value={note.text}
                    onChange={(e) => set({ text: e.target.value })}
                />
            </label>
            <div className="inline">
                <button
                    type="button"
                    onClick={() => set({ status: null, rating: null, text: "", finished_on: null })}
                >
                    {t("note.clear")}
                </button>
                {t("note.saved_at_once")}
            </div>
        </>
    );
}

export function Radio({
    name,
    label,
    on,
    pick,
}: {
    name: string;
    label: string;
    on: boolean;
    pick: () => void;
}) {
    return (
        <label>
            <input type="radio" name={name} checked={on} onChange={pick} />
            {label}
        </label>
    );
}
