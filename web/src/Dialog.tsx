import { type ReactNode, useLayoutEffect, useRef } from "react";
import { t } from "./i18n";

/** 用原生 dialog：焦點會留在視窗內，按 Esc 關閉。 */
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
        // 先關閉再移除，瀏覽器才會把焦點還給開啟前的元素。
        return () => dialog?.close();
    }, []);
    return (
        <dialog
            ref={ref}
            aria-label={title}
            // close 事件稍後才到：這時視窗可能已經移除，或在 StrictMode 下又開啟。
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
