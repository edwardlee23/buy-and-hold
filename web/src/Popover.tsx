import { type ReactNode, useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";

/** 面板和視窗右緣至少留這麼寬。 */
const MARGIN = 8;

/** 按鈕加下拉面板；點外面或按 Esc 關閉。 */
export function Popover({
    label,
    name,
    className,
    children,
}: {
    label: string;
    /** The whole name for assistive technology, for a label that is only the current value. */
    name?: string;
    className?: string;
    children: (close: () => void) => ReactNode;
}) {
    const [open, setOpen] = useState(false);
    const box = useRef<HTMLDivElement>(null);
    const button = useRef<HTMLButtonElement>(null);
    const panel = useRef<HTMLDivElement>(null);

    // 靠左對齊按鈕，超出視窗右緣時往左移。面板的內容與按鈕的位置都可能在開啟後改變。
    useLayoutEffect(() => {
        const [around, el] = [box.current, panel.current];
        if (!open || !around || !el) return;
        const place = () => {
            const right = around.getBoundingClientRect().left + el.offsetWidth;
            const room = document.documentElement.clientWidth - MARGIN;
            el.style.left = `${Math.min(0, room - right)}px`;
        };
        place();
        const observer = new ResizeObserver(place);
        observer.observe(around);
        observer.observe(el);
        window.addEventListener("resize", place);
        return () => {
            observer.disconnect();
            window.removeEventListener("resize", place);
        };
    }, [open]);

    const close = useCallback(() => {
        setOpen(false);
        button.current?.focus();
    }, []);

    useEffect(() => {
        if (!open) return;
        const outside = (e: PointerEvent) => {
            if (!box.current?.contains(e.target as Node)) setOpen(false);
        };
        const onKey = (e: KeyboardEvent) => {
            if (e.key === "Escape") close();
        };
        document.addEventListener("pointerdown", outside);
        document.addEventListener("keydown", onKey);
        return () => {
            document.removeEventListener("pointerdown", outside);
            document.removeEventListener("keydown", onKey);
        };
    }, [open, close]);

    return (
        <div className="popover" ref={box}>
            <button
                type="button"
                ref={button}
                className={`drop ${className ?? ""}`}
                title={label}
                aria-label={name}
                aria-expanded={open}
                onClick={() => setOpen(!open)}
            >
                <span>{label}</span>
            </button>
            {open && (
                <div className="panel" ref={panel}>
                    {children(close)}
                </div>
            )}
        </div>
    );
}
