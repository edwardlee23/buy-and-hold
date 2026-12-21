import { useEffect, useState } from "react";
import { AchievementList } from "./AchievementList";
import { getDetails } from "./api";
import { History } from "./History";
import { t, useLang } from "./i18n";
import { NoteFields } from "./NoteDialog";
import { Picture } from "./Thumb";
import type { Details, Option, Row, Run, Ui } from "./types";
import { useTagPick } from "./useTagPick";

/** The details panel of one game; fetched again when the row changes. */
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
    const lang = useLang();
    const [details, setDetails] = useState<Details | null>(null);

    // biome-ignore lint/correctness/useExhaustiveDependencies: new rows can mean new data, and the backend words the details in lang
    useEffect(() => {
        let stopped = false;
        getDetails(id).then(
            (d) => {
                if (stopped) return;
                setDetails(d);
                // The collection or account changed, and the list no longer has this game.
                if (!d) close();
            },
            () => {},
        );
        return () => {
            stopped = true;
        };
    }, [id, rows, close, lang]);

    // Capture phase: it must see the menu still open before the menu closes itself.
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
        <aside className="details" aria-label={t("details.title", { game: details.name })}>
            <h2>
                {details.name}
                <button
                    type="button"
                    className="small"
                    aria-label={t("button.close")}
                    onClick={close}
                >
                    ✕
                </button>
            </h2>
            <div className="picture">
                <Picture image={details} />
            </div>
            <div className="inline actions">
                <button type="button" onClick={() => run({ type: "open_steam", id: details.id })}>
                    {t("details.open_steam")}
                </button>
                <button type="button" onClick={() => run({ type: "open_store", id: details.id })}>
                    {t("details.open_browser")}
                </button>
                {/* A quiet icon on the right: it is used far less than the two above, and with its
                    words the three would not fit on one row in German. */}
                <button
                    type="button"
                    className="small"
                    aria-label={t("details.force")}
                    title={t("details.force")}
                    onClick={() => run({ type: "force", id: details.id })}
                >
                    <span aria-hidden="true">↻</span>
                </button>
            </div>
            <h3>{t("details.tags")}</h3>
            <div className="inline">
                {details.tags.length === 0 && t("value.no_data")}
                {details.tags.map((tag) => (
                    <Tag key={tag.id} tag={tag} ui={ui} run={run} />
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
            <h3>{t("details.score")}</h3>
            <p className="lines">{details.score}</p>
            <h3>{t("details.note")}</h3>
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
            {/* Two accounts may have the same completion, so switching accounts reads it again. */}
            <AchievementList
                key={ui.account}
                id={details.id}
                completion={details.fields.find((f) => f.id === "achievements")?.value}
                namesIn={details.achievement_lang}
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
            {pick === "tag_excluded" ? t("details.tag_excluded", { tag: tag.name }) : tag.name}
        </button>
    );
}
