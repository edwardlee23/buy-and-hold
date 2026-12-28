import { useCallback, useEffect, useRef, useState } from "react";
import { AchievementList } from "./AchievementList";
import { getDetails } from "./api";
import { Dlc } from "./Dlc";
import { History } from "./History";
import { t, useLang } from "./i18n";
import { focusList } from "./list";
import { TagsField } from "./MyTags";
import { News } from "./News";
import { NoteFields } from "./NoteDialog";
import { GameActionItems, PopupMenu } from "./PopupMenu";
import { TargetField } from "./Target";
import { Picture } from "./Thumb";
import type { Details, Option, Row, Run, Ui } from "./types";
import { type TagPick, useMyTagPick, useTagPick } from "./useTagPick";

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
    /** Where the menu of Steam's other actions opens; null while it is closed. */
    const [more, setMore] = useState<{ x: number; y: number } | null>(null);
    const moreButton = useRef<HTMLButtonElement>(null);
    const closeMore = useCallback(() => setMore(null), []);
    const panel = useRef<HTMLElement>(null);
    /** Closed by the user: focus goes back to the list, so the arrow keys keep working. */
    const leave = useCallback(() => {
        close();
        focusList();
    }, [close]);

    // biome-ignore lint/correctness/useExhaustiveDependencies: new rows can mean new data, and the backend words the details in lang
    useEffect(() => {
        let stopped = false;
        getDetails(id).then(
            (d) => {
                if (stopped) return;
                setDetails(d);
                if (d) return;
                // The collection, the account or a filter changed, and the list no longer has this
                // game. Focus elsewhere stays, such as in the search box that is being typed in.
                if (panel.current?.contains(document.activeElement)) leave();
                else close();
            },
            () => {},
        );
        return () => {
            stopped = true;
        };
    }, [id, rows, close, leave, lang]);

    // Capture phase: it must see the menu still open before the menu closes itself.
    useEffect(() => {
        const onKey = (e: KeyboardEvent) => {
            if (e.key !== "Escape" || e.isComposing) return;
            if ((e.target as Element).closest?.("header, dialog")) return;
            if (document.querySelector(".panel, .menu, dialog[open]")) return;
            leave();
        };
        document.addEventListener("keydown", onKey, true);
        return () => document.removeEventListener("keydown", onKey, true);
    }, [leave]);

    if (!details) return null;
    const { note, target } = details;
    return (
        <aside
            className="details"
            aria-label={t("details.title", { game: details.name })}
            ref={panel}
        >
            <h2>
                {details.name}
                <button
                    type="button"
                    className="small"
                    aria-label={t("button.close")}
                    onClick={leave}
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
                {/* Quiet icons on the right: they are used far less than the two above, and with
                    their words the row would not fit on one line in German. */}
                <button
                    type="button"
                    className="small apart"
                    aria-label={t("details.force")}
                    title={t("details.force")}
                    onClick={() => run({ type: "force", id: details.id })}
                >
                    <span aria-hidden="true">↻</span>
                </button>
                {details.actions.length > 0 && (
                    <button
                        type="button"
                        className="small"
                        ref={moreButton}
                        aria-label={t("game_action.more")}
                        title={t("game_action.more")}
                        aria-haspopup="menu"
                        aria-expanded={more !== null}
                        onClick={(e) => {
                            const r = e.currentTarget.getBoundingClientRect();
                            setMore(more ? null : { x: r.left, y: r.bottom + 3 });
                        }}
                    >
                        <span aria-hidden="true">⋯</span>
                    </button>
                )}
            </div>
            {more && details.actions.length > 0 && (
                <PopupMenu
                    x={more.x}
                    y={more.y}
                    label={t("game_action.more")}
                    anchor={moreButton.current}
                    close={closeMore}
                >
                    <GameActionItems
                        id={details.id}
                        groups={details.actions}
                        run={run}
                        close={closeMore}
                    />
                </PopupMenu>
            )}
            <h3>{t("details.tags")}</h3>
            <div className="inline">
                {details.tags.length === 0 && t("value.no_data")}
                {details.tags.map((tag) => (
                    <SteamTag key={tag.id} tag={tag} ui={ui} run={run} />
                ))}
            </div>
            {/* Without the notes the tags were not read either; why is said below. */}
            {note && (
                <>
                    <h3>{t("details.my_tags")}</h3>
                    <TagsField
                        key={`tags-${note.account}-${note.id}`}
                        tags={note.tags}
                        known={ui.my_tags}
                        save={(change) =>
                            run({
                                type: "save_note",
                                account: note.account,
                                id: note.id,
                                change,
                            })
                        }
                        chip={(name) => <OwnTag name={name} ui={ui} run={run} />}
                    />
                </>
            )}
            <dl>
                {details.fields.map((f) => (
                    <div key={f.id}>
                        <dt>{f.label}</dt>
                        <dd>{f.value}</dd>
                    </div>
                ))}
            </dl>
            {note && (
                <div className="inline">
                    <button
                        type="button"
                        onClick={() => {
                            const games = [details.id];
                            run({
                                type: "queue",
                                account: note.account,
                                change: details.queued ? { remove: games } : { add: games },
                            });
                        }}
                    >
                        {details.queued ? t("queue.remove") : t("queue.add")}
                    </button>
                </div>
            )}
            {target && (
                <TargetField
                    key={`target-${target.account}-${details.id}-${target.region}`}
                    id={details.id}
                    edit={target}
                    version={details.version}
                    run={run}
                />
            )}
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
                    today={ui.today}
                    run={run}
                />
            ) : (
                <p>{details.note_problem}</p>
            )}
            <News key={`news-${details.id}`} id={details.id} news={details.news} run={run} />
            <Dlc
                id={details.id}
                count={details.dlc.count}
                changes={details.dlc.changes}
                run={run}
            />
            {/* Two accounts may have the same completion, so switching accounts reads it again. */}
            <AchievementList
                key={ui.account}
                id={details.id}
                completion={details.fields.find((f) => f.id === "achievements")?.value}
                namesIn={details.achievement_lang}
                ratesAt={details.achievement_rates_at}
            />
        </aside>
    );
}

function SteamTag({ tag, ui, run }: { tag: Option; ui: Ui; run: Run }) {
    return <Tag name={tag.name} state={useTagPick(tag.id, ui, run)} />;
}

function OwnTag({ name, ui, run }: { name: string; ui: Ui; run: Run }) {
    return <Tag name={name} state={useMyTagPick(name, ui, run)} />;
}

/** A tag that a click adds to the filter or takes out of it. */
function Tag({
    name,
    state: [pick, setPick],
}: {
    name: string;
    state: [TagPick, (to: TagPick) => void];
}) {
    const on = pick === "included";
    return (
        <button
            type="button"
            className="tag"
            aria-pressed={on}
            onClick={() => setPick(on ? null : "included")}
        >
            {pick === "excluded" ? t("details.tag_excluded", { tag: name }) : name}
        </button>
    );
}
