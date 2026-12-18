import { type ReactNode, useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";

/** The minimum gap between the panel and the right edge of the window. */
const MARGIN = 8;

/** A button with a drop-down panel; a click outside or Esc closes it. */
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

    // Aligned to the left of the button, moved left when past the right edge of the window. The
    // panel contents and the button position may both change after opening.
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
