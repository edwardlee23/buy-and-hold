import { useEffect, useState } from "react";
import { AchievementList } from "./AchievementList";
import { getDetails } from "./api";
import { History } from "./History";
import { NoteFields } from "./NoteDialog";
import { Picture } from "./Thumb";
import type { Details, Option, Row, Run, Ui } from "./types";
import { useTagPick } from "./useTagPick";

/** 一款遊戲的詳細面板；列有變就重新取得。 */
export function DetailsPanel({
    id,
    rows,
    ui,
    run,
    close,
}: {
    id: number;
    rows: Row[];
    ui: Ui;
    run: Run;
    close: () => void;
}) {
    const [details, setDetails] = useState<Details | null>(null);

    // biome-ignore lint/correctness/useExhaustiveDependencies: 列換新表示資料可能也變了
    useEffect(() => {
        let stopped = false;
        getDetails(id).then(
            (d) => {
                if (stopped) return;
                setDetails(d);
                // 換了收藏或帳號，清單裡已經沒有這一款。
                if (!d) close();
            },
            () => {},
        );
        return () => {
            stopped = true;
        };
    }, [id, rows, close]);

    // 用捕捉階段：要在選單自己關掉之前，看到它還開著。
    useEffect(() => {
        const onKey = (e: KeyboardEvent) => {
            if (e.key !== "Escape" || e.isComposing) return;
            if ((e.target as Element).closest?.("header, dialog")) return;
            if (document.querySelector(".panel, .menu, dialog[open]")) return;
            close();
        };
        document.addEventListener("keydown", onKey, true);
        return () => document.removeEventListener("keydown", onKey, true);
    }, [close]);

    if (!details) return null;
    const { note } = details;
    return (
        <aside className="details" aria-label={`詳細資料：${details.name}`}>
            <h2>
                {details.name}
                <button type="button" className="small" aria-label="關閉" onClick={close}>
                    ✕
                </button>
            </h2>
            <div className="picture">
                <Picture image={details} />
            </div>
            <div className="inline">
                <button type="button" onClick={() => run({ type: "open_steam", id: details.id })}>
                    在 Steam 開啟
                </button>
                <button type="button" onClick={() => run({ type: "open_store", id: details.id })}>
                    在瀏覽器開啟
                </button>
                <button type="button" onClick={() => run({ type: "force", id: details.id })}>
                    強制更新
                </button>
            </div>
            <h3>標籤（點一下加進篩選，再點移除）</h3>
            <div className="inline">
                {details.tags.length === 0 && "無資料"}
                {details.tags.map((t) => (
                    <Tag key={t.id} tag={t} ui={ui} run={run} />
                ))}
            </div>
            <dl>
                {details.fields.map((f) => (
                    <div key={f.id}>
                        <dt>{f.label}</dt>
                        <dd>{f.value}</dd>
                    </div>
                ))}
            </dl>
            <History key={`history-${details.id}`} history={details.history} />
            <h3>分數明細</h3>
            <p className="lines">{details.score}</p>
            <h3>註記</h3>
            {note ? (
                <NoteFields
                    key={`${note.account}-${note.id}`}
                    edit={note}
                    version={details.version}
                    statuses={ui.statuses}
                    run={run}
                />
            ) : (
                <p>{details.note_problem}</p>
            )}
            {/* 兩個帳號的完成度可能一樣，切換帳號要重讀。 */}
            <AchievementList
                key={ui.account}
                id={details.id}
                completion={details.fields.find((f) => f.id === "achievements")?.value}
            />
        </aside>
    );
}

function Tag({ tag, ui, run }: { tag: Option; ui: Ui; run: Run }) {
    const [pick, setPick] = useTagPick(tag.id, ui, run);
    const on = pick === "tag_ids";
    return (
        <button
            type="button"
            className="tag"
            aria-pressed={on}
            onClick={() => setPick(on ? null : "tag_ids")}
        >
            {tag.name}
            {pick === "tag_excluded" && "（已排除）"}
        </button>
    );
}
