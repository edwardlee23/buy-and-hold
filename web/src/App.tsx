import { type MouseEvent, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { act, finishClose, getMigration, getNote, onClosing } from "./api";
import { BackupDialog } from "./BackupDialog";
import { BulkBar, BulkDialog } from "./Bulk";
import { Cards } from "./Cards";
import { DetailsPanel } from "./DetailsPanel";
import { ErrorBar } from "./ErrorBar";
import { LangContext, t } from "./i18n";
import { KeyDialog } from "./KeyDialog";
import { focusList, useSelected } from "./list";
import { MigrateDialog } from "./MigrateDialog";
import { NoteDialog } from "./NoteDialog";
import { ScoreDialog } from "./ScoreDialog";
import { SettingsDialog } from "./SettingsDialog";
import { SortBar } from "./SortBar";
import { StatsDialog } from "./StatsDialog";
import { Table } from "./Table";
import { type DialogName, Toolbar } from "./Toolbar";
import type { Action, NoteEdit } from "./types";
import { useBackend } from "./useBackend";
import { flushDrafts } from "./useDraft";
import { useFileJob } from "./useFileJob";

/** The normal screen, or first the question what to do with data from the earlier name. */
export function App() {
    const [migration, setMigration] = useState<"none" | "pending" | null>(null);
    const [failure, setFailure] = useState<string | null>(null);
    useEffect(() => {
        getMigration().then(setMigration, (e) => setFailure(String(e)));
    }, []);
    if (migration === "none") return <Main />;
    if (migration === "pending") return <MigrateDialog done={() => setMigration("none")} />;
    return <Waiting failure={failure} />;
}

function Waiting({ failure }: { failure: string | null }) {
    return (
        <p className="center">
            {failure ? t("app.no_backend", { error: failure }) : t("app.loading")}
        </p>
    );
}

function Main() {
    const { ui, rows, failure } = useBackend();
    const [dialog, setDialog] = useState<DialogName | null>(null);
    const job = useFileJob();
    const [note, setNote] = useState<NoteEdit | null>(null);
    const [bulk, setBulk] = useState(false);
    const [showDetails, setShowDetails] = useState(false);
    const [actFailure, setActFailure] = useState<string | null>(null);

    // 後端平行處理各個 command，所以一個做完才送下一個；還沒送出的輸入也要先送，
    // 才會照操作的順序套用。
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
        return result;
    }, []);
    useEffect(() => {
        const unlisten = onClosing(async () => {
            flushDrafts(true);
            await last.current;
            finishClose();
        });
        return () => {
            unlisten.then(
                (f) => f(),
                () => {},
            );
        };
    }, []);
    const editNote = useCallback((id: number) => {
        // 詳細面板裡還沒存的備註要先存完，視窗才不會拿到舊內容。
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
    // 切換帳號就關掉，免得改到別的帳號；只藏起來的話，切回來會拿舊內容蓋掉新的。
    const account = ui?.account;
    useEffect(() => {
        if (note && note.account !== account) setNote(null);
    }, [note, account]);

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
    // 開著時選取只會變少；剩一款或換帳號就關掉。
    const many = selected.ids.size > 1;
    useEffect(() => {
        if (bulk && !many) setBulk(false);
    }, [bulk, many]);
    const closeDetails = useCallback(() => {
        setShowDetails(false);
        // 焦點還給清單，才能接著用方向鍵。
        focusList();
    }, []);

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
                    {/* biome-ignore lint/a11y/noNoninteractiveTabindex: 訊息多時要能用鍵盤捲動 */}
                    <section className="errors" aria-label={t("app.messages")} tabIndex={0}>
                        <ErrorBar ui={ui} run={run} />
                        {problem && (
                            <p className="error" role="alert">
                                {t("app.action_failed", { error: problem })}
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
                </header>
                {ui.loading ? (
                    <p className="center">{t("app.loading")}</p>
                ) : (
                    <main>
                        <p className="count">
                            {ui.count}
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
                    <KeyDialog hasKey={ui.has_key} close={() => setDialog(null)} />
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
                {bulk && many && account != null && (
                    <BulkDialog
                        count={selected.ids.size}
                        statuses={ui.statuses}
                        apply={(change) =>
                            run({ type: "bulk_note", account, ids: [...selected.ids], change })
                        }
                        close={() => setBulk(false)}
                    />
                )}
                {note && note.account === account && (
                    <NoteDialog
                        key={note.id}
                        edit={note}
                        statuses={ui.statuses}
                        run={run}
                        close={() => setNote(null)}
                    />
                )}
            </div>
        </LangContext>
    );
}
