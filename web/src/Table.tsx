import {
    type CSSProperties,
    type MouseEvent,
    memo,
    type PointerEvent,
    useMemo,
    useRef,
    useState,
} from "react";
import { explain } from "./api";
import { t, useLang } from "./i18n";
import {
    modifiedDown,
    ROW_HEIGHT,
    type Selection,
    useSelection,
    useViewport,
    visibleRange,
} from "./list";
import { RowMenu } from "./RowMenu";
import { ScoreBar } from "./ScoreBar";
import { Thumb } from "./Thumb";
import type { Action, Row, Run, Ui } from "./types";
import { useDraft } from "./useDraft";

/** The height of the header row, as .head in style.css. */
const HEAD_HEIGHT = 28;
const MIN_WIDTH = 50;
/** Default widths of the image and the 15 text columns, in the order of ui.columns. */
const WIDTHS = [96, 260, 60, 240, 220, 95, 95, 120, 90, 150, 95, 120, 90, 90, 190, 70];
/** Estimates for a title in bold: one character, and the padding with the sort mark. */
const WIDE_CHAR = 14;
const NARROW_CHAR = 8;
const TITLE_REST = 32;
const SCORE_CELL = 1;
const REVIEWS_CELL = 3;
const STATUS_CELL = 11;
const PRICE_CELL = 13;

/** The default width of a column, with room for its title in any language. */
export function defaultWidth(index: number, title: string) {
    // Chinese, Japanese and Korean characters are all after this one.
    const chars = [...title].map((c) => (c.charCodeAt(0) > 0x2000 ? WIDE_CHAR : NARROW_CHAR));
    const needed = chars.reduce((sum, c) => sum + c, TITLE_REST);
    return Math.max(WIDTHS[index] ?? MIN_WIDTH, needed);
}

export type Menu = { id: number; x: number; y: number };

export function Table({
    ui,
    rows,
    selection,
    run,
    editNote,
    editMany,
}: {
    ui: Ui;
    rows: Row[];
    selection: Selection;
    run: Run;
    editNote: (id: number) => void;
    editMany: () => void;
}) {
    const box = useRef<HTMLDivElement>(null);
    const view = useViewport(box);
    // Earlier versions saved the widths of all columns after one was dragged, so a saved width
    // equal to the default was most likely not chosen. It would cut off a longer title.
    const [chosen, setChosen] = useDraft(
        ui.columns.map((c, i) => (c.width === WIDTHS[i] ? null : c.width)),
        ui.version,
        (widths) => run({ type: "column_widths", widths }),
    );
    const widths = ui.columns.map((c, i) => chosen[i] ?? defaultWidth(i, c.title));
    // A text column saved with width 0 is left out (dragging never goes below MIN_WIDTH, so only
    // a settings file does that, as the demo's does for a column it has no data for). The image
    // column always stays.
    const shownKey = widths.map((w, i) => (w > 0 || i === 0 ? "1" : "0")).join("");
    const shown = useMemo(() => [...shownKey].map((c) => c === "1"), [shownKey]);
    const [menu, setMenu] = useState<Menu | null>(null);
    const keys = useSelection(box, rows, selection, setMenu, { top: HEAD_HEIGHT });

    const [start, end] = visibleRange(view.top, view.height, rows.length);
    const style = {
        "--columns": widths
            .filter((_, i) => shown[i])
            .map((w) => `${w}px`)
            .join(" "),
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
                    {ui.columns.map(
                        (c, i) =>
                            shown[i] && (
                                <Header
                                    key={c.id}
                                    column={c}
                                    sort={ui.sort}
                                    run={run}
                                    resize={(delta, from) =>
                                        setChosen(
                                            chosen.map((w, j) =>
                                                i === j
                                                    ? Math.max(MIN_WIDTH, Math.round(from + delta))
                                                    : w,
                                            ),
                                        )
                                    }
                                    width={widths[i] ?? MIN_WIDTH}
                                />
                            ),
                    )}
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
                            shown={shown}
                        />
                    ))}
                </div>
            </div>
            {/* Outside the list, so the menu keys do not also move the list selection. */}
            {menu && (
                <RowMenu
                    menu={menu}
                    many={selection.ids.has(menu.id) ? selection.ids.size : 1}
                    run={run}
                    editNote={editNote}
                    editMany={editMany}
                    close={() => setMenu(null)}
                />
            )}
        </>
    );
}

function Header({
    column,
    sort,
    run,
    resize,
    width,
}: {
    column: Ui["columns"][number];
    sort: Ui["sort"];
    run: (a: Action) => void;
    resize: (delta: number, from: number) => void;
    width: number;
}) {
    const { title, field, hint } = column;
    const level = sort.findIndex((k) => k.field === field);
    const key = sort[level];
    const drag = (e: PointerEvent<HTMLSpanElement>) => {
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
    return (
        // biome-ignore lint/a11y/useSemanticElements: as in the table
        // biome-ignore lint/a11y/useFocusableInteractive: the button in the column title can take focus
        <div role="columnheader" aria-sort={key && (key.descending ? "descending" : "ascending")}>
            {field ? (
                <button
                    type="button"
                    className="sort"
                    title={hint}
                    onClick={(e) => run({ type: "header", field, shift: e.shiftKey })}
                >
                    {title}
                    {key && ` ${key.descending ? "↓" : "↑"}${level + 1}`}
                </button>
            ) : (
                title
            )}
            <span className="grip" onPointerDown={drag} />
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
    shown,
}: {
    row: Row;
    index: number;
    selected: boolean;
    click: Selection["click"];
    run: (a: Action) => void;
    editNote: (id: number) => void;
    openMenu: (m: Menu) => void;
    /** Whether each column of ui.columns is shown; the image, the first, always is. */
    shown: boolean[];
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
            {/* biome-ignore lint/a11y/useSemanticElements: as in the table */}
            {/* biome-ignore lint/a11y/useFocusableInteractive: selected row by row */}
            <div role="gridcell">
                <Thumb row={row} open={() => run({ type: "open_thumb", id: row.id })} />
            </div>
            {row.c.map((text, i) =>
                !shown[i + 1] ? null : i === SCORE_CELL ? (
                    <ScoreCell key="score" id={row.id} text={text} share={row.p} />
                ) : (
                    // biome-ignore lint/a11y/useSemanticElements: as in the table
                    // biome-ignore lint/a11y/useFocusableInteractive: selected row by row
                    <div
                        role="gridcell"
                        // biome-ignore lint/suspicious/noArrayIndexKey: the column order and count are fixed
                        key={i}
                        title={cellHint(row, i)}
                        className={i === REVIEWS_CELL && row.r ? `review-${row.r}` : undefined}
                    >
                        {i === PRICE_CELL && row.s && <span className="mark">{row.s}</span>}
                        {text}
                    </div>
                ),
            )}
        </div>
    );
});

/**
 * Comments and price records go in the tooltip; other columns show their full text there, to read
 * it when the column is too narrow.
 */
function cellHint(row: Row, i: number): string | undefined {
    if (i === STATUS_CELL && row.m) return row.m;
    if (i === PRICE_CELL && row.h) return `${row.c[i]}\n${row.h}`;
    return row.c[i];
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
