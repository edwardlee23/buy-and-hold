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

    // Every state has all columns, also those that the table hides.
    const cellOf = new Map(ui.columns.map((c) => [c.id, c.cell]));
    const text = (row: Row, id: string) => row.c[cellOf.get(id) ?? -1] ?? "";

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
                            name={text(r, "name")}
                            score={text(r, "score")}
                            reviews={text(r, "rating")}
                            status={text(r, "status")}
                            price={priced ? text(r, "price") : null}
                            index={start + i}
                            count={rows.length}
                            left={GAP + ((start + i) % columns) * (cardWidth + GAP)}
                            top={GAP + Math.floor((start + i) / columns) * rowHeight}
                            width={cardWidth}
                            height={rowHeight - GAP}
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
        </>
    );
}

const Card = memo(function Card({
    row,
    name,
    score,
    reviews,
    status,
    price,
    index,
    count,
    left,
    top,
    width,
    height,
    selected,
    click,
    openMenu,
}: {
    row: Row;
    name: string;
    score: string;
    reviews: string;
    status: string;
    /** Null where the cards show no price. */
    price: string | null;
    index: number;
    count: number;
    left: number;
    top: number;
    width: number;
    height: number;
    selected: boolean;
    click: Selection["click"];
    openMenu: (m: Menu) => void;
}) {
    useLang();
    // The value alone, so it fits; the label stays in the tooltip and the accessible name.
    const labelled = reviews ? t("card.reviews", { reviews }) : undefined;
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
            title={name}
            style={{ transform: `translate(${left}px, ${top}px)`, width, height }}
            onMouseDown={modifiedDown}
            onClick={(e) => click(e, row.id)}
            onContextMenu={context}
        >
            <div className="picture">
                <Picture image={row} />
                <ScoreBar share={row.p} />
            </div>
            <strong>{name}</strong>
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
            {price !== null && (
                <span>
                    {row.s && <span className="mark">{row.s}</span>}
                    {price}
                </span>
            )}
        </div>
    );
});
