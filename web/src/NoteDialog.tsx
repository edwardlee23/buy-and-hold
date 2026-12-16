import { useId } from "react";
import { Dialog } from "./Dialog";
import type { NoteEdit, Run, Ui } from "./types";
import { useNoteDraft } from "./useNoteDraft";

export const RATINGS = [1, 2, 3, 4, 5];

type Props = {
    edit: NoteEdit;
    statuses: Ui["statuses"];
    run: Run;
};

export function NoteDialog({ close, ...props }: Props & { close: () => void }) {
    return (
        <Dialog title={`編輯註記：${props.edit.name}`} close={close}>
            {/* 內容是開視窗時取得的，不會更新，所以一直顯示輸入的文字。 */}
            <NoteFields {...props} version={0} />
        </Dialog>
    );
}

/** 註記的輸入欄；每次改動都會存檔。換帳號或遊戲時要換 key，才不會存到別的地方。 */
export function NoteFields({ edit, version, statuses, run }: Props & { version: number }) {
    const { account, id } = edit;
    const [note, set] = useNoteDraft(edit.note, version, (change) =>
        run({ type: "save_note", account, id, change }),
    );
    // 編輯視窗與詳細面板可能同時開著，各用各的單選群組。
    const group = useId();
    return (
        <>
            <fieldset>
                <legend>狀態</legend>
                <Radio
                    name={`status-${group}`}
                    label="未設定"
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
            <fieldset>
                <legend>自評</legend>
                <Radio
                    name={`rating-${group}`}
                    label="未設定"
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
                備註
                <textarea
                    rows={5}
                    value={note.text}
                    onChange={(e) => set({ text: e.target.value })}
                />
            </label>
            <div className="inline">
                <button type="button" onClick={() => set({ status: null, rating: null, text: "" })}>
                    全部清除
                </button>
                改動會立刻存檔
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
