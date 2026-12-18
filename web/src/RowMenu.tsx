import {
    type KeyboardEvent as ReactKeyboardEvent,
    useEffect,
    useLayoutEffect,
    useRef,
    useState,
} from "react";
import { t } from "./i18n";
import type { Menu } from "./Table";
import type { Action } from "./types";

/**
 * The context menu of a row; a click outside, scrolling, Esc or Tab closes it, and focus goes back
 * to the element focused before it opened.
 */
export function RowMenu({
    menu,
    many,
    run,
    editNote,
    editMany,
    close,
}: {
    menu: Menu;
    /** The selected game count when clicked inside a multi-selection, otherwise 1. */
    many: number;
    run: (a: Action) => void;
    editNote: (id: number) => void;
    editMany: () => void;
    close: () => void;
}) {
    const ref = useRef<HTMLDivElement>(null);
    const [at, setAt] = useState({ left: menu.x, top: menu.y });

    // Remembered before focus moves below.
    useLayoutEffect(() => {
        const from = document.activeElement as HTMLElement | null;
        return () => from?.focus({ preventScroll: true });
    }, []);

    useLayoutEffect(() => {
        const el = ref.current;
        if (!el) return;
        // Moved back near the window edge, so the menu is not cut off.
        const { width, height } = el.getBoundingClientRect();
        setAt({
            left: Math.max(0, Math.min(menu.x, window.innerWidth - width)),
            top: Math.max(0, Math.min(menu.y, window.innerHeight - height)),
        });
        el.querySelector("button")?.focus();
    }, [menu]);

    useEffect(() => {
        const outside = (e: Event) => {
            if (!ref.current?.contains(e.target as Node)) close();
        };
        const onKey = (e: KeyboardEvent) => {
            if (e.key === "Escape") close();
        };
        document.addEventListener("pointerdown", outside);
        document.addEventListener("scroll", close, true);
        document.addEventListener("keydown", onKey);
        return () => {
            document.removeEventListener("pointerdown", outside);
            document.removeEventListener("scroll", close, true);
            document.removeEventListener("keydown", onKey);
        };
    }, [close]);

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

    const { id } = menu;
    const item = (label: string, f: () => void) => (
        <button
            type="button"
            role="menuitem"
            className="item"
            onClick={() => {
                f();
                close();
            }}
        >
            {label}
        </button>
    );
    return (
        <div className="menu" role="menu" ref={ref} style={at} onKeyDown={onKeyDown}>
            {many > 1 && item(t("menu.edit_many", { count: many }), editMany)}
            {item(many > 1 ? t("menu.edit_this_note") : t("menu.edit_note"), () => editNote(id))}
            {item(t("menu.force"), () => run({ type: "force", id }))}
            {item(many > 1 ? t("menu.open_this_steam") : t("menu.open_steam"), () =>
                run({ type: "open_steam", id }),
            )}
            {item(many > 1 ? t("menu.open_this_store") : t("menu.open_store"), () =>
                run({ type: "open_store", id }),
            )}
        </div>
    );
}
