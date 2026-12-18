import {
    type KeyboardEvent,
    type MouseEvent,
    type RefObject,
    useCallback,
    useLayoutEffect,
    useMemo,
    useRef,
    useState,
} from "react";
import type { Menu } from "./Table";
import type { Row } from "./types";

/**
 * Row height is fixed, so only the visible rows need to be built; must equal --row-height in
 * style.css.
 */
export const ROW_HEIGHT = 50;
/** Extra rows built above and below the visible range, so fast scrolling shows no blank space. */
const OVERSCAN = 8;
/**
 * When the context menu opens by keyboard, its distance from the left edge of that game; right of
 * the table thumbnail.
 */
const MENU_LEFT = 100;

/** The row range for a scroll position: [start, end). */
export function visibleRange(
    scrollTop: number,
    height: number,
    count: number,
    rowHeight = ROW_HEIGHT,
    overscan = OVERSCAN,
): [number, number] {
    const first = Math.floor(scrollTop / rowHeight) - overscan;
    const last = Math.ceil((scrollTop + height) / rowHeight) + overscan;
    const end = Math.min(count, Math.max(0, last));
    return [Math.min(end, Math.max(0, first)), end];
}

/**
 * Which item an arrow key selects; null when it is not an arrow key. With nothing selected it
 * starts at the first.
 */
export function moveIndex(
    key: string,
    index: number,
    count: number,
    columns: number,
): number | null {
    const steps: Record<string, number> = {
        ArrowDown: columns,
        ArrowUp: -columns,
        Home: -count,
        End: count,
        // The table has one column only; left and right are kept for horizontal scrolling.
        ...(columns > 1 && { ArrowRight: 1, ArrowLeft: -1 }),
    };
    const step = steps[key];
    if (step === undefined || count === 0) return null;
    if (index < 0) return key === "End" ? count - 1 : 0;
    return Math.min(count - 1, Math.max(0, index + step));
}

/**
 * id is the game with the keyboard, shown in the details panel; ids are all selected ones; anchor
 * is where a Shift range starts.
 */
type Selected = { id: number | null; anchor: number | null; ids: ReadonlySet<number> };

const NONE: Selected = { id: null, anchor: null, ids: new Set() };
const only = (id: number): Selected => ({ id, anchor: id, ids: new Set([id]) });

/** Keeps only those still in the list. id stays: the details panel still shows that game. */
function prune(s: Selected, rows: Row[]): Selected {
    const ids = rows.map((r) => r.id).filter((id) => s.ids.has(id));
    const anchor = rows.some((r) => r.id === s.anchor) ? s.anchor : null;
    if (ids.length === s.ids.size && anchor === s.anchor) return s;
    return { ...s, anchor, ids: new Set(ids) };
}

/**
 * The selected games; shared by the table and the cards, so the selection stays after switching the
 * display.
 */
export function useSelected(rows: Row[], account: number | null | undefined) {
    const [state, setState] = useState(NONE);
    const [seen, setSeen] = useState({ rows, account });
    const latest = useRef(rows);
    latest.current = rows;

    const actions = useMemo(
        () => ({
            select: (id: number) => setState(only(id)),
            /** Adds to or removes from the selection. */
            toggle: (id: number) =>
                setState((s) => {
                    const ids = new Set(prune(s, latest.current).ids);
                    if (!ids.delete(id)) ids.add(id);
                    return { id, anchor: id, ids };
                }),
            /** Selects from the anchor to this game. */
            extend: (id: number) =>
                setState((s) => {
                    const all = latest.current.map((r) => r.id);
                    const from = s.anchor === null ? -1 : all.indexOf(s.anchor);
                    const to = all.indexOf(id);
                    if (from < 0 || to < 0) return only(id);
                    const ids = all.slice(Math.min(from, to), Math.max(from, to) + 1);
                    return { ...s, id, ids: new Set(ids) };
                }),
            all: () => setState((s) => ({ ...s, ids: new Set(latest.current.map((r) => r.id)) })),
            /**
             * Cancels the multi-selection, keeping only the game with the keyboard; one already
             * removed from the selection is not selected again.
             */
            collapse: () =>
                setState((s) =>
                    s.id !== null && s.ids.has(s.id) ? only(s.id) : { ...NONE, id: s.id },
                ),
        }),
        [],
    );

    // Removed before the screen updates, so there is no moment when hidden games can be changed.
    // With one selected it stays, so it is still that game after the filters are cleared.
    if (seen.rows !== rows || seen.account !== account) {
        setSeen({ rows, account });
        if (state.ids.size > 1) {
            if (seen.account !== account) actions.collapse();
            else setState(prune(state, rows));
        }
    }
    return useMemo(() => ({ id: state.id, ids: state.ids, ...actions }), [state, actions]);
}

export type Selection = ReturnType<typeof useSelected> & {
    /** Selects and opens the details panel. */
    open: (id: number) => void;
    /**
     * A click on a game: Ctrl adds or removes, Shift selects a range, otherwise the details panel
     * opens.
     */
    click: (e: MouseEvent, id: number) => void;
};

export function focusList() {
    document.querySelector<HTMLElement>(".table, .cards")?.focus({ preventScroll: true });
}

/**
 * A Shift click makes the browser select the text between; a fast Ctrl double click selects a word.
 * Once that is blocked, focus must be moved to the list by hand.
 */
export function modifiedDown(e: MouseEvent) {
    if (!e.shiftKey && !e.ctrlKey) return;
    e.preventDefault();
    focusList();
}

/** The scroll position and size of the scroll container. */
export function useViewport(box: RefObject<HTMLDivElement | null>) {
    const [view, setView] = useState({ top: 0, width: 800, height: 800 });
    useLayoutEffect(() => {
        const el = box.current;
        if (!el) return;
        const read = () =>
            setView({ top: el.scrollTop, width: el.clientWidth, height: el.clientHeight });
        read();
        el.addEventListener("scroll", read, { passive: true });
        const observer = new ResizeObserver(read);
        observer.observe(el);
        return () => {
            el.removeEventListener("scroll", read);
            observer.disconnect();
        };
    }, [box]);
    return view;
}

/**
 * Arrow keys move (Shift selects a range), Ctrl+A selects all, Enter opens the panel, Shift+F10 and
 * the menu key open the context menu, and the selected game stays on screen. top is the fixed
 * height before the first row (the header row).
 */
export function useSelection(
    box: RefObject<HTMLDivElement | null>,
    rows: Row[],
    selection: Selection,
    openMenu: (m: Menu) => void,
    { columns = 1, rowHeight = ROW_HEIGHT, top = 0 } = {},
) {
    const { id, select, extend, all, open } = selection;
    const index = useCallback(() => rows.findIndex((r) => r.id === id), [rows, id]);
    const latest = useRef(index);
    latest.current = index;

    const reveal = () => {
        const el = box.current;
        const i = latest.current();
        if (!el || i < 0) return;
        const y = Math.floor(i / columns) * rowHeight;
        if (y < el.scrollTop) el.scrollTop = y;
        else if (y + rowHeight + top > el.scrollTop + el.clientHeight)
            el.scrollTop = y + rowHeight + top - el.clientHeight;
    };
    // Scrolls only when the selection or layout changed; not when a background update re-sorts, so
    // the screen does not jump by itself.
    // biome-ignore lint/correctness/useExhaustiveDependencies: as above
    useLayoutEffect(reveal, [id, columns, rowHeight, top]);

    const onContextMenu = (e: MouseEvent) => {
        const i = index();
        // The list itself gets a menu called up by keyboard; each game handles a right click
        // (button 2).
        if (e.target !== e.currentTarget || e.button === 2 || id === null || i < 0) return;
        e.preventDefault();
        reveal();
        // Scrolling closes the menu, so it opens after the scroll events are sent.
        requestAnimationFrame(() => {
            const el = box.current;
            if (!el) return;
            const at = el.getBoundingClientRect();
            const line = Math.floor(i / columns);
            openMenu({
                id,
                x: at.left + (i % columns) * (el.clientWidth / columns) + MENU_LEFT,
                y: at.top + top + (line + 0.5) * rowHeight - el.scrollTop,
            });
        });
    };

    const onKeyDown = (e: KeyboardEvent) => {
        // With focus on a button such as a column title, Enter presses that button.
        if (e.key === "Enter" && e.target === e.currentTarget && index() >= 0 && id !== null) {
            open(id);
            return;
        }
        if (e.altKey || e.metaKey) return;
        if (e.ctrlKey) {
            if (e.shiftKey || e.key.toLowerCase() !== "a") return;
            e.preventDefault();
            all();
            return;
        }
        const next = moveIndex(e.key, index(), rows.length, columns);
        const row = next === null ? undefined : rows[next];
        if (!row) return;
        e.preventDefault();
        (e.shiftKey ? extend : select)(row.id);
    };
    return { onKeyDown, onContextMenu };
}
