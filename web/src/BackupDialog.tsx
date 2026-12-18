import { useEffect, useState } from "react";
import { backupPath, checkBackup, exportBackup, restoreBackup } from "./api";
import { Dialog } from "./Dialog";
import { t } from "./i18n";
import { NotesFileSection } from "./NotesFileDialog";
import type { FileJob } from "./useFileJob";

export function BackupDialog({ job, close }: { job: FileJob; close: () => void }) {
    return (
        <Dialog title={t("backup.title")} close={close}>
            <BackupSection job={job} />
            <NotesFileSection job={job} />
        </Dialog>
    );
}

function BackupSection({ job }: { job: FileJob }) {
    const { busy, result } = job;
    const [path, setPath] = useState("");
    /** The checked backup contents; restoring needs a value. */
    const [summary, setSummary] = useState<string[] | null>(null);
    useEffect(() => {
        backupPath().then(setPath, () => {});
    }, []);
    const run = (work: () => Promise<string | null>) => {
        setSummary(null);
        job.start("all", work);
    };
    const check = async () => {
        setSummary(await checkBackup(path));
        return null;
    };
    return (
        <section aria-label={t("backup.all")}>
            <h3>{t("backup.all")}</h3>
            <p>{t("backup.all_hint")}</p>
            <p className="hint">{t("backup.private_hint")}</p>
            <label className="block">
                {t("backup.file")}
                <input
                    value={path}
                    disabled={busy}
                    onChange={(e) => {
                        setPath(e.target.value);
                        setSummary(null);
                    }}
                />
            </label>
            <div className="inline">
                <button type="button" disabled={busy} onClick={() => run(() => exportBackup(path))}>
                    {t("backup.start")}
                </button>
                <button type="button" disabled={busy} onClick={() => run(check)}>
                    {t("backup.check")}
                </button>
            </div>
            {summary && (
                <>
                    <ul>
                        {summary.map((line) => (
                            <li key={line}>{line}</li>
                        ))}
                    </ul>
                    <p>{t("backup.restore_hint")}</p>
                    <button type="button" disabled={busy} onClick={() => run(restoreBackup)}>
                        {t("backup.restore")}
                    </button>
                </>
            )}
            {result?.section === "all" && <p role="status">{result.message}</p>}
        </section>
    );
}
