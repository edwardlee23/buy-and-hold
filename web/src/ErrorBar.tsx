import { t } from "./i18n";
import type { Action, Ui } from "./types";

export function ErrorBar({ ui, run }: { ui: Ui; run: (a: Action) => void }) {
    if (!ui.dropped && ui.errors.length === 0) return null;
    return (
        <div role="alert">
            {ui.dropped && (
                <Line text={ui.dropped} close={() => run({ type: "dismiss_dropped" })} />
            )}
            {ui.errors.map((line) => (
                <Line key={line} text={line} close={() => run({ type: "dismiss_error", line })} />
            ))}
        </div>
    );
}

function Line({ text, close }: { text: string; close: () => void }) {
    return (
        <p className="error">
            {text}
            <button
                type="button"
                className="small"
                title={t("button.close")}
                aria-label={t("button.close")}
                onClick={close}
            >
                ✕
            </button>
        </p>
    );
}
