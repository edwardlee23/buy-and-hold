import { useEffect, useState } from "react";
import { finishClose, onClosing, runMigration, skipMigration } from "./api";
import { t } from "./i18n";
import type { MigrationReport } from "./types";

/** What happens with a damaged item. The cache and the images can be fetched again. */
function consequence(item: MigrationReport["damaged"][number]): string {
    switch (item) {
        case "notes":
            return t("migrate.reset.notes");
        case "history":
            return t("migrate.reset.history");
        case "settings":
            return t("migrate.reset.settings");
        case "cache":
            return t("migrate.reset.cache");
        case "thumbs":
            return t("migrate.reset.thumbs");
    }
}

/** Takes the whole window: until the user decides, there is nothing else to show. */
export function MigrateDialog({ done }: { done: () => void }) {
    const [busy, setBusy] = useState(false);
    const [report, setReport] = useState<MigrationReport | null>(null);
    const [failure, setFailure] = useState<{ retry: boolean; reason: string } | null>(null);

    // Nothing to save here, so do not let the backend wait for an answer.
    useEffect(() => {
        const unlisten = onClosing(finishClose);
        return () => {
            unlisten.then(
                (f) => f(),
                () => {},
            );
        };
    }, []);

    const start = async <T,>(work: () => Promise<T>, then: (result: T) => void, retry: boolean) => {
        setBusy(true);
        setFailure(null);
        try {
            then(await work());
        } catch (e) {
            setFailure({ retry, reason: String(e) });
        }
        setBusy(false);
    };

    return (
        <section className="migrate" aria-label={t("migrate.title")}>
            <h1>{t("migrate.title")}</h1>
            {report ? (
                <Result report={report} done={done} />
            ) : (
                <>
                    <p>{t("migrate.question")}</p>
                    <p>{t("migrate.close_old_app")}</p>
                    <p>{t("migrate.about_skipping")}</p>
                    {failure && (
                        <p className="error" role="alert">
                            {failure.reason}
                        </p>
                    )}
                    <p role="status">{busy && t("migrate.busy")}</p>
                    <div className="inline">
                        <button
                            type="button"
                            disabled={busy}
                            onClick={() => start(runMigration, setReport, true)}
                        >
                            {failure?.retry ? t("migrate.retry") : t("migrate.start")}
                        </button>
                        <button
                            type="button"
                            disabled={busy}
                            onClick={() => start(skipMigration, done, false)}
                        >
                            {t("migrate.skip")}
                        </button>
                    </div>
                </>
            )}
        </section>
    );
}

function Result({ report, done }: { report: MigrationReport; done: () => void }) {
    return (
        <>
            <p role="status">
                {t("migrate.done", {
                    notes: report.notes,
                    play_records: report.play_records,
                    price_records: report.price_records,
                })}
            </p>
            {report.damaged.length > 0 && (
                <>
                    <p className="error">{t("migrate.damaged_list")}</p>
                    <ul>
                        {report.damaged.map((item) => (
                            <li key={item}>{consequence(item)}</li>
                        ))}
                    </ul>
                </>
            )}
            {report.key_failed && <p className="error">{t("migrate.key_failed")}</p>}
            <div className="inline">
                <button type="button" onClick={done}>
                    {t("migrate.finish")}
                </button>
            </div>
        </>
    );
}
