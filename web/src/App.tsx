import { type MouseEvent, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { act, finishClose, flushed, getDetails, getNote, onClosing, onFlush } from "./api";
import { BackupDialog } from "./BackupDialog";
import { BulkBar, BulkDialog } from "./Bulk";
import { Cards } from "./Cards";
import { DetailsPanel } from "./DetailsPanel";
import { ErrorBar } from "./ErrorBar";
import { LangContext, t } from "./i18n";
import { KeyDialog } from "./KeyDialog";
import { useSelected } from "./list";
import { MyTagsDialog } from "./MyTags";
import { NoteDialog } from "./NoteDialog";
import { ScoreDialog } from "./ScoreDialog";
import { SettingsDialog } from "./SettingsDialog";
import { SortBar } from "./SortBar";
import { StatsDialog } from "./StatsDialog";
import { Table } from "./Table";
import { TargetDialog } from "./Target";
import { type DialogName, Toolbar } from "./Toolbar";
import type { Action, NoteEdit, TargetEdit } from "./types";
import { CloseButton, UpdateBar } from "./UpdateBar";
import { useBackend } from "./useBackend";
import { announceUndo, flushDrafts, saveDrafts, sendAll, track } from "./useDraft";
import { useFileJob } from "./useFileJob";

/** Whether typing in the element changes a text, so Ctrl+Z there is the field's own undo. */
const isTextField = (el: Element) =>
    el.matches("textarea, input:not([type=checkbox], [type=radio], [type=range])");

function Waiting({ failure }: { failure: string | null }) {
    return (
        <p className="center">
            {failure ? t("app.no_backend", { error: failure }) : t("app.loading")}
        </p>
    );
}

/** The main screen. */
export function App() {
    const { ui, rows, failure } = useBackend();
    const [dialog, setDialog] = useState<DialogName | null>(null);
    const job = useFileJob();
    const [note, setNote] = useState<NoteEdit | null>(null);
    const [target, setTarget] = useState<{ id: number; name: string; edit: TargetEdit } | null>(
        null,
    );
    const [bulk, setBulk] = useState(false);
    const [showDetails, setShowDetails] = useState(false);
    const [actFailure, setActFailure] = useState<string | null>(null);
    /**
     * Why a key was not saved after its dialog was closed. Apart from actFailure, which the next
     * action clears: that may come from a dialog that covers the message.
     */
    const [keyFailure, setKeyFailure] = useState<string | null>(null);

    // The backend handles commands in parallel, so the next one is sent only after one is done;
    // input not sent yet is sent first too, so it applies in the order of the actions.
    const last = useRef<Promise<unknown>>(Promise.resolve());
    const run = useCallback((action: Action) => {
        flushDrafts();
        const result = last.current
            .then(() => act(action))
            .then(
                ({ version, ok }) => {
                    setActFailure(null);
                    return ok ? version : null;
                },
                (e) => {
                    setActFailure(String(e));
                    return null;
                },
            );
        last.current = result;
        // Waited for before an update, so an action still under way is done first and a failed
        // one is reported. What an action opens or writes for the user goes on after this; the
        // backend waits for that itself, before an update and before the program ends.
        track(result.then((version) => version !== null));
        if (action.type === "undo") announceUndo(result);
        return result;
    }, []);
    useEffect(() => {
        const unlisten = onClosing(async () => {
            sendAll();
            await last.current;
            finishClose();
        });
        // Before an update is installed; unlike closing, it waits for the results and reports
        // them, and unsaved input stays.
        const unlistenFlush = onFlush(async () => {
            flushed(await saveDrafts());
        });
        return () => {
            for (const off of [unlisten, unlistenFlush])
                off.then(
                    (f) => f(),
                    () => {},
                );
        };
    }, []);
    useEffect(() => {
        const onKey = (e: KeyboardEvent) => {
            if (!e.ctrlKey || e.shiftKey || e.altKey || e.metaKey) return;
            if (e.key.toLowerCase() !== "z" || isTextField(e.target as Element)) return;
            // A dialog shows what it read when it opened and would not follow.
            if (document.querySelector("dialog[open]")) return;
            e.preventDefault();
            // Once per press: a key held down would take back everything. Sent even when nothing
            // seems left to undo, as run first sends input that is still waiting.
            if (!e.repeat) run({ type: "undo" });
        };
        document.addEventListener("keydown", onKey);
        return () => document.removeEventListener("keydown", onKey);
    }, [run]);
    const editNote = useCallback((id: number) => {
        // Unsaved notes in the details panel are saved first, so the dialog does not get old
        // contents.
        flushDrafts();
        last.current
            .then(() => getNote(id))
            .then(
                (note) => {
                    setActFailure(null);
                    setNote(note);
                },
                (e) => setActFailure(String(e)),
            );
    }, []);
    const editTarget = useCallback((id: number) => {
        // As for the note: an amount typed in the details panel is saved first.
        flushDrafts();
        last.current
            .then(() => getDetails(id))
            .then(
                (details) => {
                    setActFailure(details?.note_problem ?? null);
                    const edit = details?.target;
                    if (edit) setTarget({ id, name: details.name, edit });
                },
                (e) => setActFailure(String(e)),
            );
    }, []);
    // Closed when the account changes, so it does not change another account; if only hidden,
    // switching back would overwrite the new contents with old ones.
    const account = ui?.account;
    useEffect(() => {
        if (note && note.account !== account) setNote(null);
        if (target && target.edit.account !== account) setTarget(null);
    }, [note, target, account]);

    const selected = useSelected(rows, account);
    const { select, toggle, extend } = selected;
    const open = useCallback(
        (id: number) => {
            select(id);
            setShowDetails(true);
        },
        [select],
    );
    const click = useCallback(
        (e: MouseEvent, id: number) => (e.shiftKey ? extend : e.ctrlKey ? toggle : open)(id),
        [extend, toggle, open],
    );
    const selection = useMemo(() => ({ ...selected, open, click }), [selected, open, click]);
    const editMany = useCallback(() => setBulk(true), []);
    // While open, the selection only shrinks; closed when one game is left or the account changes.
    const many = selected.ids.size > 1;
    useEffect(() => {
        if (bulk && !many) setBulk(false);
    }, [bulk, many]);
    const closeDetails = useCallback(() => setShowDetails(false), []);

    if (!ui) {
        return <Waiting failure={failure} />;
    }
    const problem = actFailure ?? failure;
    const List = ui.layout === "Cards" ? Cards : Table;
    return (
        <LangContext value={ui.lang}>
            <div className="app">
                <header>
                    <Toolbar ui={ui} run={run} open={setDialog} />
                    <SortBar ui={ui} run={run} />
                    {/* biome-ignore lint/a11y/noNoninteractiveTabindex: with many messages it must scroll by keyboard */}
                    <section className="errors" aria-label={t("app.messages")} tabIndex={0}>
                        <UpdateBar run={run} />
                        <ErrorBar ui={ui} run={run} />
                        {problem && (
                            <p className="error" role="alert">
                                {t("app.action_failed", { error: problem })}
                            </p>
                        )}
                        {keyFailure && (
                            <p className="error" role="alert">
                                {t("app.action_failed", { error: keyFailure })}
                                <CloseButton close={() => setKeyFailure(null)} />
                            </p>
                        )}
                        {job.result && dialog !== "backup" && (
                            <p role="alert">
                                {t("app.file_job", { message: job.result.message })}
                                <button
                                    type="button"
                                    className="small"
                                    title={t("button.close")}
                                    aria-label={t("app.close_message")}
                                    onClick={job.clear}
                                >
                                    ✕
                                </button>
                            </p>
                        )}
                    </section>
                    {/* Outside the section, which is hidden while empty: a screen reader announces
                        only a change in a status that was there before. */}
                    <div className="notice">
                        <span role="status">{ui.notice}</span>
                        {ui.notice && (
                            <button
                                type="button"
                                className="small"
                                title={t("button.close")}
                                aria-label={t("app.close_message")}
                                onClick={() => run({ type: "dismiss_notice" })}
                            >
                                ✕
                            </button>
                        )}
                    </div>
                </header>
                {ui.loading ? (
                    <p className="center">{t("app.loading")}</p>
                ) : (
                    <main>
                        <p className="count">
                            {ui.count}
                            {ui.reached && <span className="reached">{ui.reached}</span>}
                            {ui.note && <span className="warn">{ui.note}</span>}
                            <BulkBar
                                count={selected.ids.size}
                                edit={editMany}
                                clear={selected.collapse}
                            />
                        </p>
                        <div className="split">
                            <List
                                ui={ui}
                                rows={rows}
                                selection={selection}
                                run={run}
                                editNote={editNote}
                                editMany={editMany}
                                editTarget={editTarget}
                            />
                            {showDetails && selected.id !== null && (
                                <DetailsPanel
                                    id={selected.id}
                                    rows={rows}
                                    ui={ui}
                                    run={run}
                                    close={closeDetails}
                                />
                            )}
                        </div>
                    </main>
                )}
                {dialog === "key" && (
                    <KeyDialog
                        hasKey={ui.has_key}
                        status={ui.key_status}
                        late={setKeyFailure}
                        close={() => setDialog(null)}
                    />
                )}
                {dialog === "score" && (
                    <ScoreDialog
                        score={ui.score}
                        version={ui.version}
                        run={run}
                        close={() => setDialog(null)}
                    />
                )}
                {dialog === "backup" && (
                    <BackupDialog
                        job={job}
                        close={() => {
                            job.clear();
                            setDialog(null);
                        }}
                    />
                )}
                {dialog === "settings" && (
                    <SettingsDialog
                        settings={ui.settings}
                        run={run}
                        close={() => setDialog(null)}
                    />
                )}
                {dialog === "stats" && (
                    <StatsDialog key={ui.account} close={() => setDialog(null)} />
                )}
                {dialog === "my_tags" && ui.account !== null && (
                    <MyTagsDialog
                        key={ui.account}
                        account={ui.account}
                        tags={ui.my_tags}
                        run={run}
                        close={() => setDialog(null)}
                    />
                )}
                {bulk && many && account != null && (
                    <BulkDialog
                        count={selected.ids.size}
                        statuses={ui.statuses}
                        known={ui.my_tags}
                        apply={(change) =>
                            run({ type: "bulk_note", account, ids: [...selected.ids], change })
                        }
                        close={() => setBulk(false)}
                    />
                )}
                {target && target.edit.account === account && (
                    <TargetDialog
                        key={target.id}
                        id={target.id}
                        name={target.name}
                        edit={target.edit}
                        run={run}
                        close={() => setTarget(null)}
                    />
                )}
                {note && note.account === account && (
                    <NoteDialog
                        key={note.id}
                        edit={note}
                        statuses={ui.statuses}
                        known={ui.my_tags}
                        run={run}
                        close={() => setNote(null)}
                    />
                )}
            </div>
        </LangContext>
    );
}
