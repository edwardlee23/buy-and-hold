import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { getUpdate, installUpdate, onUpdate } from "./api";
import { t, useLang } from "./i18n";
import type { Run, UpdateEvent } from "./types";

const MIB = 1024 * 1024;

/**
 * A new version and its notes, with "Update now", "Later" and "Skip this version"; the progress of
 * the download; and the reason when something failed. The backend decides what to show: an
 * automatic check that fails sends nothing.
 */
export function UpdateBar({ run }: { run: Run }) {
    const [event, setEvent] = useState<UpdateEvent | null>(null);
    /** "Update now" was pressed and the backend has not answered yet. */
    const [starting, setStarting] = useState(false);
    useEffect(() => {
        /** An event that came first is newer than the state asked for at the start. */
        let heard = false;
        const off = onUpdate((e) => {
            heard = true;
            // At once, not at the next render: from now on the input is being saved.
            if (e.state === "installing" && document.activeElement instanceof HTMLElement)
                document.activeElement.blur();
            setStarting(false);
            setEvent(e);
        });
        // An automatic check may have found a version before the page listened.
        off.then(getUpdate)
            .then((e) => {
                if (!heard && e) setEvent(e);
            })
            .catch(() => {});
        return () => {
            off.then(
                (f) => f(),
                () => {},
            );
        };
    }, []);
    if (!event) return null;
    const close = () => setEvent(null);
    if (event.state === "installing") return <Installing />;
    if (event.state === "none")
        return (
            <p role="status">
                {t("update.latest")}
                <CloseButton close={close} />
            </p>
        );
    const { version, notes } = event;
    // Only a failed check has no version.
    if (version === undefined)
        return (
            <p className="error" role="alert">
                {event.state === "failed" && event.message}
                <CloseButton close={close} />
            </p>
        );
    const busy = starting || event.state === "downloading";
    const update = () => {
        setStarting(true);
        installUpdate().catch((e) => {
            setStarting(false);
            setEvent({ state: "failed", version, notes, message: String(e) });
        });
    };
    return (
        <section className="update" aria-label={t("update.bar")}>
            {/* The notes come last: they can be longer than the messages may be high. */}
            <p className="update-head">
                <strong>{t("update.available", { version })}</strong>
                <button type="button" disabled={busy} onClick={update}>
                    {t("update.now")}
                </button>
                <button type="button" disabled={busy} onClick={close}>
                    {t("update.later")}
                </button>
                <button
                    type="button"
                    disabled={busy}
                    onClick={() => {
                        run({ type: "skip_update", version });
                        close();
                    }}
                >
                    {t("update.skip")}
                </button>
            </p>
            {event.state === "downloading" && <Progress done={event.done} total={event.total} />}
            {event.state === "failed" && (
                <p className="error" role="alert">
                    {event.message}
                </p>
            )}
            {notes && <p className="notes">{notes}</p>}
        </section>
    );
}

function Progress({ done, total }: { done: number; total?: number }) {
    const lang = useLang();
    const size = (done / MIB).toLocaleString(lang, {
        minimumFractionDigits: 1,
        maximumFractionDigits: 1,
    });
    const text = total
        ? t("update.progress", { percent: Math.floor((Math.min(done, total) * 100) / total) })
        : t("update.progress_size", { size });
    return (
        <p>
            <progress value={total ? Math.min(done, total) : undefined} max={total} />
            <span role="status">{text}</span>
        </p>
    );
}

/** Covers the window, so nothing can be typed while the input is saved and the app closes. */
function Installing() {
    const ref = useRef<HTMLDialogElement>(null);
    useLayoutEffect(() => {
        const dialog = ref.current;
        dialog?.showModal();
        // Chromium lets a page refuse the cancel event of Esc only once per click or key press, so
        // the key itself is refused too; on the document, as the focus may be outside the dialog.
        const refuse = (e: KeyboardEvent) => e.key === "Escape" && e.preventDefault();
        document.addEventListener("keydown", refuse);
        return () => {
            document.removeEventListener("keydown", refuse);
            dialog?.close();
        };
    }, []);
    return (
        <dialog
            ref={ref}
            className="installing"
            aria-label={t("update.bar")}
            // Esc does not close it.
            onCancel={(e) => e.preventDefault()}
        >
            <p role="status">{t("update.installing")}</p>
        </dialog>
    );
}

export function CloseButton({ close }: { close: () => void }) {
    return (
        <button
            type="button"
            className="small"
            title={t("button.close")}
            aria-label={t("app.close_message")}
            onClick={close}
        >
            ✕
        </button>
    );
}
