import { type MouseEvent, memo, useRef, useState } from "react";
import { t, useLang } from "./i18n";
import { modifiedDown, type Selection, useSelection, useViewport, visibleRange } from "./list";
import { RowMenu } from "./RowMenu";
import { ScoreBar } from "./ScoreBar";
import type { Menu } from "./Table";
import { Picture } from "./Thumb";
import type { Row, Run, Ui } from "./types";

const GAP = 10;
const MIN_WIDTH = 220;
/** The height of the text below the image; the wishlist has one more line for the price. */
const TEXT_HEIGHT = 76;
const PRICE_HEIGHT = 22;
const OVERSCAN = 2;

/** Positions in Row.c, which do not follow the order of the table's columns. */
const NAME = 0;
const SCORE = 1;
const RATING = 3;
const STATUS = 11;
const PRICE = 14;

/** Cards per row and card size from the container width; the image ratio is 460x215. */
export function cardLayout(width: number, textHeight: number) {
    const columns = Math.max(1, Math.floor((width - GAP) / (MIN_WIDTH + GAP)));
    const cardWidth = Math.max(MIN_WIDTH, (width - GAP * (columns + 1)) / columns);
    return { columns, cardWidth, rowHeight: (cardWidth * 215) / 460 + textHeight + GAP };
}

export function Cards({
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
    const [menu, setMenu] = useState<Menu | null>(null);
    const priced = ui.shown.choice === "Wishlist";
    const { columns, cardWidth, rowHeight } = cardLayout(
        view.width,
        TEXT_HEIGHT + (priced ? PRICE_HEIGHT : 0),
    );
    const keys = useSelection(box, rows, selection, setMenu, { columns, rowHeight, top: GAP });

    const lines = Math.ceil(rows.length / columns);
    const [first, last] = visibleRange(view.top, view.height, lines, rowHeight, OVERSCAN);
    const start = first * columns;
    return (
        <>
            <div
                className="cards"
                role="listbox"
                aria-label={t("games.list")}
                aria-multiselectable={true}
                aria-activedescendant={selection.id === null ? undefined : `game-${selection.id}`}
                tabIndex={0}
                ref={box}
                {...keys}
            >
                <div className="body" style={{ height: lines * rowHeight + GAP }}>
                    {rows.slice(start, last * columns).map((r, i) => (
                        <Card
                            key={r.id}
                            row={r}
                            index={start + i}
                            count={rows.length}
                            left={GAP + ((start + i) % columns) * (cardWidth + GAP)}
                            top={GAP + Math.floor((start + i) / columns) * rowHeight}
                            width={cardWidth}
                            height={rowHeight - GAP}
                            priced={priced}
                            selected={selection.ids.has(r.id)}
                            click={selection.click}
                            openMenu={setMenu}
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
                    editTarget={rows.find((r) => r.id === menu.id)?.w ? editTarget : undefined}
                    close={() => setMenu(null)}
                />
            )}
        </>
    );
}

const Card = memo(function Card({
    row,
    index,
    count,
    left,
    top,
    width,
    height,
    priced,
    selected,
    click,
    openMenu,
}: {
    row: Row;
    index: number;
    count: number;
    left: number;
    top: number;
    width: number;
    height: number;
    priced: boolean;
    selected: boolean;
    click: Selection["click"];
    openMenu: (m: Menu) => void;
}) {
    useLang();
    const { c } = row;
    // The value alone, so it fits; the label stays in the tooltip and the accessible name.
    const reviews = c[RATING] ?? "";
    const labelled = reviews ? t("card.reviews", { reviews }) : undefined;
    const score = c[SCORE] ?? "";
    const status = c[STATUS];
    const context = (e: MouseEvent) => {
        e.preventDefault();
        openMenu({ id: row.id, x: e.clientX, y: e.clientY });
    };
    return (
        // biome-ignore lint/a11y/useFocusableInteractive: focus is on the list, which points here with aria-activedescendant
        // biome-ignore lint/a11y/useKeyWithClickEvents: the list handles the keyboard
        <div
            role="option"
            id={`game-${row.id}`}
            className="card"
            aria-selected={selected}
            aria-posinset={index + 1}
            aria-setsize={count}
            title={c[NAME]}
            style={{ transform: `translate(${left}px, ${top}px)`, width, height }}
            onMouseDown={modifiedDown}
            onClick={(e) => click(e, row.id)}
            onContextMenu={context}
        >
            <div className="picture">
                <Picture image={row} />
                <ScoreBar share={row.p} />
            </div>
            <strong>{c[NAME]}</strong>
            <span title={labelled}>
                <span className="sr-only">{labelled}</span>
                <span aria-hidden="true" className={row.r && `review-${row.r}`}>
                    {reviews}
                </span>
            </span>
            <span>
                {status
                    ? t("card.score_and_status", { score, status })
                    : t("card.score", { score })}
            </span>
            {priced && (
                <span>
                    {row.s && <span className="mark">{row.s}</span>}
                    {c[PRICE]}
                </span>
            )}
        </div>
    );
});
