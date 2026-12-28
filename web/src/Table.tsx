// The table view of the list. What it shows is decided in Rust: the order of the rows, the columns
// and the text of every cell. Three things here are for a library of thousands of games:
//
// - Only the rows in sight are built (visibleRange in list.ts). All rows have the same height, so
//   the scroll position alone says which those are, and the body has the height of all of them for
//   the scroll bar. A row can be gone while it is selected, so the focus stays on the table.
// - The column widths are one CSS variable on the table, so a drag changes one style and draws no
//   row again. The width of a column that was never dragged is not saved: it is worked out from the
//   title, whose length changes with the language.
// - The selection is a set of appids, not of rows, and lives in App: the cards share it, and it
//   survives sorting and scrolling. useSelection adds the keyboard.

import {
    type CSSProperties,
    type KeyboardEvent,
    type MouseEvent,
    memo,
    type PointerEvent,
    useLayoutEffect,
    useMemo,
    useRef,
    useState,
} from "react";
import { explain } from "./api";
import { t, useLang } from "./i18n";
import {
    focusList,
    modifiedDown,
    ROW_HEIGHT,
    type Selection,
    useSelection,
    useViewport,
    visibleRange,
} from "./list";
import { MenuItem, PopupMenu } from "./PopupMenu";
import { RowMenu } from "./RowMenu";
import { ScoreBar } from "./ScoreBar";
import { Thumb } from "./Thumb";
import type { Action, Column, Row, Run, Ui } from "./types";
import { useDraft } from "./useDraft";

/** The height of the header row, as .head in style.css. */
const HEAD_HEIGHT = 28;
const MIN_WIDTH = 50;
/** Wider than any text; also the largest value that a screen reader hears for a width. */
const MAX_WIDTH = 2000;
/** How far one press of an arrow key moves the edge of a column. */
const WIDTH_STEP = 10;
/** Default widths by column id. */
const WIDTHS: Record<string, number> = {
    thumbnail: 96,
    name: 260,
    score: 60,
    tags: 240,
    rating: 220,
    players: 95,
    updated: 95,
    released: 120,
    playtime: 90,
    recent: 150,
    last_played: 95,
    achievements: 120,
    status: 90,
    finished_on: 95,
    my_rating: 90,
    my_tags: 140,
    price: 190,
    discount: 70,
    queue: 60,
};
/** Estimates for a title in bold: one character, and the sort mark with the room beside the title. */
const WIDE_CHAR = 14;
const NARROW_CHAR = 8;
const TITLE_REST = 44;

/** The default width of a column, with room for its title in any language. */
export function defaultWidth(id: string, title: string) {
    // Chinese, Japanese and Korean characters are all after this one.
    const chars = [...title].map((c) => (c.charCodeAt(0) > 0x2000 ? WIDE_CHAR : NARROW_CHAR));
    const needed = chars.reduce((sum, c) => sum + c, TITLE_REST);
    return Math.max(WIDTHS[id] ?? MIN_WIDTH, needed);
}

export type Menu = { id: number; x: number; y: number };

/** The menu of a column title. */
type HeaderMenu = { column: Column; x: number; y: number };

/** The id of a column's grip. */
const gripId = (column: string) => `width-${column}`;

/** A shown column and the place of its text in Row.c; null for the image. */
type Cell = Pick<Column, "id" | "cell">;

export function Table({
    ui,
    rows,
    selection,
    run,
    editNote,
    editMany,
    editTarget,
}: {
    ui: Ui;
    rows: Row[];
    selection: Selection;
    run: Run;
    editNote: (id: number) => void;
    editMany: () => void;
    editTarget: (id: number) => void;
}) {
    const box = useRef<HTMLDivElement>(null);
    const view = useViewport(box);
    // Every saved width is one that the user chose, also one equal to the default: what versions
    // before 1.0.0 saved for the other columns is dropped on loading (clean_columns in
    // src/settings.rs).
    const [chosen, setChosen] = useDraft<Record<string, number>>(
        Object.fromEntries(
            ui.columns.flatMap(({ id, width }) => (width === null ? [] : [[id, width]])),
        ),
        ui.version,
        (widths) => run({ type: "column_widths", widths }),
    );
    const shown = ui.columns.filter((c) => c.shown);
    const widthOf = (c: Column) => chosen[c.id] ?? defaultWidth(c.id, c.title);
    // Every state has new columns; the rows are drawn again only when what they show changes.
    const cellsKey = JSON.stringify(shown.map(({ id, cell }) => ({ id, cell })));
    const cells = useMemo<Cell[]>(() => JSON.parse(cellsKey), [cellsKey]);
    const [menu, setMenu] = useState<Menu | null>(null);
    const [headerMenu, setHeaderMenu] = useState<HeaderMenu | null>(null);
    // The title that had the focus goes away with its column.
    const hiding = useRef<string | null>(null);
    useLayoutEffect(() => {
        if (hiding.current === null || cells.some((c) => c.id === hiding.current)) return;
        hiding.current = null;
        if (document.activeElement === document.body) focusList();
    }, [cells]);
    // The grip that gets the focus once the menu is closed, which first gives it back to the title.
    const resizing = useRef<string | null>(null);
    useLayoutEffect(() => {
        if (headerMenu || resizing.current === null) return;
        document.getElementById(gripId(resizing.current))?.focus();
        resizing.current = null;
    }, [headerMenu]);
    const keys = useSelection(box, rows, selection, setMenu, { top: HEAD_HEIGHT });

    const [start, end] = visibleRange(view.top, view.height, rows.length);
    const style = {
        "--columns": shown.map((c) => `${widthOf(c)}px`).join(" "),
        "--body-height": `${rows.length * ROW_HEIGHT}px`,
    } as CSSProperties;
    return (
        <>
            {/* biome-ignore lint/a11y/useSemanticElements: only visible rows are built, which a native table layout cannot do */}
            <div
                className="table"
                role="grid"
                aria-label={t("games.list")}
                aria-multiselectable={true}
                aria-rowcount={rows.length + 1}
                aria-activedescendant={selection.id === null ? undefined : `game-${selection.id}`}
                tabIndex={0}
                ref={box}
                style={style}
                {...keys}
            >
                {/* biome-ignore lint/a11y/useSemanticElements: as above */}
                {/* biome-ignore lint/a11y/useFocusableInteractive: the buttons in the header row can take focus */}
                <div className="row head" role="row">
                    {shown.map((c) => (
                        <Header
                            key={c.id}
                            column={c}
                            sort={ui.sort}
                            run={run}
                            openMenu={setHeaderMenu}
                            resize={(delta, from) =>
                                setChosen({
                                    ...chosen,
                                    [c.id]: Math.min(
                                        MAX_WIDTH,
                                        Math.max(MIN_WIDTH, Math.round(from + delta)),
                                    ),
                                })
                            }
                            width={widthOf(c)}
                        />
                    ))}
                </div>
                <div className="body">
                    {rows.slice(start, end).map((r, i) => (
                        <GameRow
                            key={r.id}
                            row={r}
                            index={start + i}
                            selected={selection.ids.has(r.id)}
                            click={selection.click}
                            run={run}
                            editNote={editNote}
                            openMenu={setMenu}
                            cells={cells}
                        />
                    ))}
                </div>
            </div>
            {/* Outside the list, so the menu keys do not also move the list selection. */}
            {menu && (
                <RowMenu
                    menu={menu}
                    picked={rows.filter((r) =>
                        selection.ids.has(menu.id) ? selection.ids.has(r.id) : r.id === menu.id,
                    )}
                    account={ui.account}
                    run={run}
                    editNote={editNote}
                    editMany={editMany}
                    editTarget={rows.find((r) => r.id === menu.id)?.w ? editTarget : undefined}
                    close={() => setMenu(null)}
                />
            )}
            {headerMenu && (
                <PopupMenu x={headerMenu.x} y={headerMenu.y} close={() => setHeaderMenu(null)}>
                    {headerMenu.column.can_hide && (
                        <MenuItem
                            label={t("columns.hide")}
                            onClick={() => {
                                const { id } = headerMenu.column;
                                hiding.current = id;
                                run({ type: "show_column", id, shown: false });
                            }}
                            close={() => setHeaderMenu(null)}
                        />
                    )}
                    <MenuItem
                        label={t("columns.resize")}
                        onClick={() => {
                            resizing.current = headerMenu.column.id;
                        }}
                        close={() => setHeaderMenu(null)}
                    />
                </PopupMenu>
            )}
        </>
    );
}

function Header({
    column,
    sort,
    run,
    openMenu,
    resize,
    width,
}: {
    column: Column;
    sort: Ui["sort"];
    run: (a: Action) => void;
    openMenu: (m: HeaderMenu) => void;
    resize: (delta: number, from: number) => void;
    width: number;
}) {
    const { title, field, hint } = column;
    const level = sort.findIndex((k) => k.field === field);
    const key = sort[level];
    const drag = (e: PointerEvent<HTMLDivElement>) => {
        const x = e.clientX;
        const el = e.currentTarget;
        el.setPointerCapture(e.pointerId);
        const move = (m: globalThis.PointerEvent) => resize(m.clientX - x, width);
        el.addEventListener("pointermove", move);
        el.addEventListener(
            "lostpointercapture",
            () => el.removeEventListener("pointermove", move),
            {
                once: true,
            },
        );
    };
    const onKeyDown = (e: KeyboardEvent) => {
        const step = { ArrowLeft: -WIDTH_STEP, ArrowRight: WIDTH_STEP }[e.key];
        if (step === undefined || e.altKey || e.ctrlKey || e.metaKey) return;
        // The table would scroll.
        e.preventDefault();
        resize(step, width);
    };
    // The grip moves with the width: with the focus on it, it stays in sight.
    const grip = useRef<HTMLDivElement>(null);
    // biome-ignore lint/correctness/useExhaustiveDependencies: as above
    useLayoutEffect(() => {
        if (document.activeElement === grip.current)
            grip.current?.scrollIntoView({ block: "nearest", inline: "nearest" });
    }, [width]);
    // Also from the keyboard (Shift+F10 or the menu key) with the focus on the title.
    const context = (e: MouseEvent) => {
        e.preventDefault();
        openMenu({ column, x: e.clientX, y: e.clientY });
    };
    return (
        // biome-ignore lint/a11y/useSemanticElements: as in the table
        // biome-ignore lint/a11y/useFocusableInteractive: the button in the column title can take focus
        <div
            role="columnheader"
            aria-label={title}
            aria-sort={key && (key.descending ? "descending" : "ascending")}
            onContextMenu={context}
        >
            {field ? (
                <button
                    type="button"
                    className="sort"
                    title={hint}
                    onClick={(e) => run({ type: "header", field, shift: e.shiftKey })}
                >
                    <span className="title">{title}</span>
                    {key && (
                        <>
                            {" "}
                            <span>{`${key.descending ? "↓" : "↑"}${level + 1}`}</span>
                        </>
                    )}
                </button>
            ) : (
                <span className="title">{title}</span>
            )}
            {/* Tab stops once per column: at the title, whose menu leads to the grip, or at the grip
                of a column that has no button in its title. */}
            {/* biome-ignore lint/a11y/useSemanticElements: an <hr> cannot be moved */}
            <div
                role="separator"
                id={gripId(column.id)}
                className="grip"
                aria-label={t("columns.width", { column: title })}
                aria-orientation="vertical"
                aria-valuenow={width}
                aria-valuemin={MIN_WIDTH}
                aria-valuemax={MAX_WIDTH}
                tabIndex={field ? -1 : 0}
                ref={grip}
                onPointerDown={drag}
                onMouseDown={(e) => {
                    // As on the rest of the table, a press leaves the keyboard with the list.
                    e.preventDefault();
                    focusList();
                }}
                onKeyDown={onKeyDown}
            />
        </div>
    );
}

const GameRow = memo(function GameRow({
    row,
    index,
    selected,
    click,
    run,
    editNote,
    openMenu,
    cells,
}: {
    row: Row;
    index: number;
    selected: boolean;
    click: Selection["click"];
    run: (a: Action) => void;
    editNote: (id: number) => void;
    openMenu: (m: Menu) => void;
    /** The shown columns, in order. */
    cells: Cell[];
}) {
    useLang();
    const context = (e: MouseEvent) => {
        e.preventDefault();
        openMenu({ id: row.id, x: e.clientX, y: e.clientY });
    };
    return (
        // biome-ignore lint/a11y/useSemanticElements: as in the table
        // biome-ignore lint/a11y/useFocusableInteractive: focus is on the list, which points here with aria-activedescendant
        // biome-ignore lint/a11y/useKeyWithClickEvents: the list handles the keyboard
        <div
            role="row"
            id={`game-${row.id}`}
            aria-rowindex={index + 2}
            aria-selected={selected}
            className={index % 2 ? "row odd" : "row"}
            style={{ transform: `translateY(${index * ROW_HEIGHT}px)` }}
            onMouseDown={modifiedDown}
            onClick={(e) => {
                // Releasing after dragging to select text is not a click; Ctrl and Shift do not
                // select text, so text selected before does not count.
                const modified = e.ctrlKey || e.shiftKey;
                if (modified || window.getSelection()?.isCollapsed !== false) click(e, row.id);
            }}
            onDoubleClick={(e) => {
                // Clicks with Ctrl or Shift held are selecting.
                if (!e.ctrlKey && !e.shiftKey) editNote(row.id);
            }}
            onContextMenu={context}
        >
            {cells.map(({ id, cell }) => {
                const text = cell === null ? "" : (row.c[cell] ?? "");
                if (id === "score")
                    return <ScoreCell key={id} id={row.id} text={text} share={row.p} />;
                return (
                    // biome-ignore lint/a11y/useSemanticElements: as in the table
                    // biome-ignore lint/a11y/useFocusableInteractive: selected row by row
                    <div
                        role="gridcell"
                        key={id}
                        title={cell === null ? undefined : cellHint(row, id, text)}
                        className={id === "rating" && row.r ? `review-${row.r}` : undefined}
                    >
                        {cell === null && (
                            <Thumb row={row} open={() => run({ type: "open_thumb", id: row.id })} />
                        )}
                        {id === "price" && row.s && <span className="mark">{row.s}</span>}
                        {text}
                    </div>
                );
            })}
        </div>
    );
});

/**
 * Comments and price records go in the tooltip; other columns show their full text there, to read
 * it when the column is too narrow.
 */
function cellHint(row: Row, id: string, text: string): string {
    if (id === "status" && row.m) return row.m;
    if (id === "price" && row.h) return `${text}\n${row.h}`;
    return text;
}

/** Asks the backend for the factor details only on mouse-over. */
function ScoreCell({ id, text, share }: { id: number; text: string; share?: number }) {
    const [hint, setHint] = useState("");
    return (
        // biome-ignore lint/a11y/useSemanticElements: as in the table
        // biome-ignore lint/a11y/useFocusableInteractive: selected row by row
        <div
            role="gridcell"
            className="score"
            title={hint}
            onPointerEnter={() => {
                explain(id).then(setHint, () => {});
            }}
        >
            {text}
            <ScoreBar share={share} />
        </div>
    );
}
