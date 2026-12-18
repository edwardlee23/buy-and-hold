import { type ReactNode, useLayoutEffect, useRef } from "react";
import { t } from "./i18n";

/** A native dialog: focus stays inside it, and Esc closes it. */
export function Dialog({
    title,
    close,
    children,
}: {
    title: string;
    close: () => void;
    children: ReactNode;
}) {
    const ref = useRef<HTMLDialogElement>(null);
    useLayoutEffect(() => {
        const dialog = ref.current;
        dialog?.showModal();
        // Closed before it is removed, so the browser gives focus back to the element focused
        // before it opened.
        return () => dialog?.close();
    }, []);
    return (
        <dialog
            ref={ref}
            aria-label={title}
            // The close event comes later: by then the dialog may be removed, or open again under
            // StrictMode.
            onClose={() => ref.current?.open === false && close()}
        >
            <h2>
                {title}
                <button
                    type="button"
                    className="small"
                    aria-label={t("button.close")}
                    onClick={close}
                >
                    ✕
                </button>
            </h2>
            {children}
        </dialog>
    );
}
