import {
    Fragment,
    type KeyboardEvent as ReactKeyboardEvent,
    type ReactNode,
    useEffect,
    useLayoutEffect,
    useRef,
} from "react";
import type { Action, GameActionItem } from "./types";

/**
 * A menu at a point of the window; a click or scrolling outside, Esc or Tab closes it, and focus
 * goes back to the element focused before it opened. Arrow keys, Home and End move between its
 * items.
 */
export function PopupMenu({
    x,
    y,
    label,
    anchor,
    close,
    children,
}: {
    x: number;
    y: number;
    label?: string;
    /** The button that opened it: a press on it is left to the button, which closes the menu. */
    anchor?: HTMLElement | null;
    close: () => void;
    children: ReactNode;
}) {
    const ref = useRef<HTMLDivElement>(null);

    // Remembered before focus moves below.
    useLayoutEffect(() => {
        const from = document.activeElement as HTMLElement | null;
        return () => from?.focus({ preventScroll: true });
    }, []);

    // Moved back near the window edge, so the menu is not cut off; again when items arrive later.
    useLayoutEffect(() => {
        const el = ref.current;
        if (!el) return;
        const place = () => {
            const { width, height } = el.getBoundingClientRect();
            el.style.left = `${Math.max(0, Math.min(x, window.innerWidth - width))}px`;
            el.style.top = `${Math.max(0, Math.min(y, window.innerHeight - height))}px`;
        };
        place();
        const observer = new ResizeObserver(place);
        observer.observe(el);
        return () => observer.disconnect();
    }, [x, y]);

    useLayoutEffect(() => {
        ref.current?.querySelector("button")?.focus();
    }, []);

    useEffect(() => {
        const outside = (e: Event) => {
            const target = e.target as Node;
            if (ref.current?.contains(target) || anchor?.contains(target)) return;
            close();
        };
        const onKey = (e: KeyboardEvent) => {
            if (e.key === "Escape") close();
        };
        document.addEventListener("pointerdown", outside);
        document.addEventListener("scroll", outside, true);
        document.addEventListener("keydown", onKey);
        return () => {
            document.removeEventListener("pointerdown", outside);
            document.removeEventListener("scroll", outside, true);
            document.removeEventListener("keydown", onKey);
        };
    }, [close, anchor]);

    const onKeyDown = (e: ReactKeyboardEvent<HTMLDivElement>) => {
        if (e.key === "Tab") {
            e.preventDefault();
            close();
            return;
        }
        const items = [...e.currentTarget.querySelectorAll("button")];
        const i = items.indexOf(document.activeElement as HTMLButtonElement);
        const to = { ArrowDown: i + 1, ArrowUp: i - 1, Home: 0, End: -1 }[e.key];
        if (to === undefined) return;
        e.preventDefault();
        items.at(to % items.length)?.focus();
    };

    return (
        <div
            className="menu"
            role="menu"
            aria-label={label}
            ref={ref}
            style={{ left: x, top: y }}
            onKeyDown={onKeyDown}
        >
            {children}
        </div>
    );
}

/** One item of a PopupMenu; the menu closes after it is chosen. */
export function MenuItem({
    label,
    onClick,
    close,
}: {
    label: string;
    onClick: () => void;
    close: () => void;
}) {
    return (
        <button
            type="button"
            role="menuitem"
            className="item"
            onClick={() => {
                onClick();
                close();
            }}
        >
            {label}
        </button>
    );
}

/**
 * Steam's own actions for a game, as the back end offers them, with a line between groups; with
 * `after`, also a line before the first, which then follows other items of the menu.
 */
export function GameActionItems({
    id,
    groups,
    after = false,
    run,
    close,
}: {
    id: number;
    groups: GameActionItem[][];
    after?: boolean;
    run: (a: Action) => void;
    close: () => void;
}) {
    return groups.map((group, i) => (
        <Fragment key={group[0]?.action}>
            {(after || i > 0) && <hr className="separator" />}
            {group.map((item) => (
                <MenuItem
                    key={item.action}
                    label={item.label}
                    onClick={() => run({ type: "game", id, action: item.action })}
                    close={close}
                />
            ))}
        </Fragment>
    ));
}
