import { useEffect, useState } from "react";
import { exportNotes, importNotes, notesPath } from "./api";
import { t } from "./i18n";
import type { FileJob } from "./useFileJob";

/** The section of the backup dialog that handles only the current account's notes. */
export function NotesFileSection({ job }: { job: FileJob }) {
    const { busy, result } = job;
    const [path, setPath] = useState("");
    useEffect(() => {
        notesPath().then(setPath, () => {});
    }, []);
    return (
        <section aria-label={t("notes.file_title")}>
            <h3>{t("notes.file_title")}</h3>
            <p>{t("notes.file_hint")}</p>
            <label className="block">
                {t("notes.file")}
                <input value={path} disabled={busy} onChange={(e) => setPath(e.target.value)} />
            </label>
            <div className="inline">
                <button
                    type="button"
                    disabled={busy}
                    onClick={() => job.start("notes", () => exportNotes(path))}
                >
                    {t("notes.export")}
                </button>
                <button
                    type="button"
                    disabled={busy}
                    onClick={() => job.start("notes", () => importNotes(path))}
                >
                    {t("notes.import")}
                </button>
            </div>
            {result?.section === "notes" && <p role="status">{result.message}</p>}
        </section>
    );
}
