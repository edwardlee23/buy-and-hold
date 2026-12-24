import { type SubmitEvent, useState } from "react";
import { deleteKey, setKey } from "./api";
import { Dialog, useShown } from "./Dialog";
import { t } from "./i18n";

/**
 * The key only goes to the backend, which never sends it back; once saved the dialog closes,
 * leaving nothing on screen.
 */
export function KeyDialog({
    hasKey,
    status,
    late,
    close,
}: {
    hasKey: boolean;
    /** Whether there is a key, one paragraph per line. */
    status: string[];
    /** Told why a save failed after the dialog was closed; null once a save succeeds. */
    late: (failure: string | null) => void;
    close: () => void;
}) {
    const [key, setInput] = useState("");
    const [error, setError] = useState<string | null>(null);
    const shown = useShown();
    const finish = (p: Promise<void>) =>
        p.then(
            () => {
                late(null);
                if (shown.current) close();
            },
            (e) => (shown.current ? setError : late)(String(e)),
        );
    const submit = (e: SubmitEvent) => {
        e.preventDefault();
        finish(setKey(key));
    };
    return (
        <Dialog title={t("key.title")} close={close}>
            {status.map((line) => (
                <p key={line}>{line}</p>
            ))}
            <form onSubmit={submit}>
                <label className="block">
                    {t("key.enter")}
                    <input
                        type="password"
                        autoComplete="off"
                        value={key}
                        onChange={(e) => setInput(e.target.value)}
                    />
                </label>
                {error && (
                    <p className="error" role="alert">
                        {error}
                    </p>
                )}
                <div className="inline">
                    <button type="submit">{t("key.save")}</button>
                    {hasKey && (
                        <button type="button" onClick={() => finish(deleteKey())}>
                            {t("key.delete")}
                        </button>
                    )}
                    <button type="button" onClick={close}>
                        {t("button.cancel")}
                    </button>
                </div>
            </form>
        </Dialog>
    );
}
