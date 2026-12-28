import { useState } from "react";
import { PlayChart, Total } from "./BarChart";
import { t } from "./i18n";
import type { GameHistory, PriceItem, Unit } from "./types";

/** The "history" section of the details panel: the hours of the past year and all price changes. */
export function History({ history }: { history: GameHistory }) {
    const { play, price } = history;
    return (
        <section className="history" aria-label={t("game_history.title")}>
            <h3>{t("game_history.play")}</h3>
            {play ? <Play play={play} /> : <p>{t("game_history.no_play")}</p>}
            {price && (
                <>
                    <h3>{t("game_history.price")}</h3>
                    <Prices price={price} />
                </>
            )}
        </section>
    );
}

function chartTitle(unit: Unit): string {
    switch (unit) {
        case "day":
            return t("game_history.play_per.day");
        case "week":
            return t("game_history.play_per.week");
        case "month":
        // Never comes: the section is about one year.
        case "year":
            return t("game_history.play_per.month");
    }
}

function Play({ play }: { play: NonNullable<GameHistory["play"]> }) {
    const since = t("game_history.since", { date: play.since });
    return (
        <>
            {play.minutes > 0 ? <Total time={play.total} /> : <p>{t("game_history.no_gain")}</p>}
            <p className="hint">
                {play.earlier
                    ? t("list.sentences", { first: since, second: t("game_history.earlier") })
                    : since}
            </p>
            {play.minutes > 0 && (
                <PlayChart title={chartTitle(play.unit)} unit={play.unit} bars={play.bars} />
            )}
        </>
    );
}

function Prices({ price }: { price: NonNullable<GameHistory["price"]> }) {
    const { points, future } = price;
    const [only] = points;
    return (
        <>
            {points.length > 1 ? (
                <PriceChart price={price} />
            ) : (
                only && (
                    <p>{t("game_history.only_price", { price: only.price, date: only.date })}</p>
                )
            )}
            {points.length > 1 && (
                <details>
                    <summary>{t("game_history.price_table")}</summary>
                    <PriceTable items={points} />
                </details>
            )}
            {future.length > 0 && (
                <details>
                    <summary>{t("game_history.wrong_dates")}</summary>
                    <p className="hint">{t("game_history.wrong_dates_hint")}</p>
                    <PriceTable items={future} />
                </details>
            )}
        </>
    );
}

/** Newest first. */
function PriceTable({ items }: { items: PriceItem[] }) {
    return (
        <table>
            <thead>
                <tr>
                    <th>{t("table.date")}</th>
                    <th>{t("table.price")}</th>
                    <th>{t("table.discount")}</th>
                </tr>
            </thead>
            <tbody>
                {items.toReversed().map((p) => (
                    <tr key={p.at}>
                        <td>{p.date}</td>
                        <td>
                            {p.price}
                            {p.low && <span className="low">{t("game_history.lowest_mark")}</span>}
                        </td>
                        <td>{p.discount}</td>
                    </tr>
                ))}
            </tbody>
        </table>
    );
}

/**
 * Price step chart: a price holds until the next change, and the last step runs until the last time
 * a price was fetched.
 */
function PriceChart({ price }: { price: NonNullable<GameHistory["price"]> }) {
    const { points, until, low, target } = price;
    const [shown, setShown] = useState<number | null>(null);
    const hover = (i: number) => ({
        onPointerEnter: () => setShown(i),
        onPointerLeave: () => setShown(null),
    });
    const start = points[0]?.at ?? 0;
    const max = Math.max(1, target?.cents ?? 0, ...points.map((p) => p.cents));
    const steps = points.map((p, i) => {
        const left = ((p.at - start) / (until - start)) * 100;
        const right = (((points[i + 1]?.at ?? until) - start) / (until - start)) * 100;
        return {
            ...p,
            left,
            right,
            width: right - left,
            height: (p.cents / max) * 100,
            point: hover(i),
        };
    });
    const line = steps
        .map((s, i) => `${i ? "V" : `M${s.left} `}${100 - s.height}H${s.right}`)
        .join("");
    const pointed = shown === null ? undefined : points[shown];
    return (
        <div>
            <p className="readout">
                {pointed
                    ? t("game_history.price_from", { date: pointed.date, price: pointed.price })
                    : t("game_history.lowest", { price: low })}
            </p>
            <div
                className="prices"
                role="img"
                aria-label={t("game_history.price_chart", { price: low })}
            >
                {/* Shorter ones come later and lie on top: the pointer range has a minimum */}
                {/* width, so the next step does not cover it. */}
                {steps
                    .toSorted((a, b) => b.width - a.width)
                    .map((s) => (
                        <div
                            key={s.at}
                            className="step"
                            style={{ left: `${s.left}%`, width: `${s.width}%` }}
                            {...s.point}
                        />
                    ))}
                {target && (
                    <div className="target" style={{ bottom: `${(target.cents / max) * 100}%` }} />
                )}
                <svg viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true">
                    <path d={line} />
                </svg>
                {steps
                    .filter((s) => s.low)
                    .map((s) => (
                        <i
                            key={s.at}
                            style={{ left: `${s.left}%`, bottom: `${s.height}%` }}
                            {...s.point}
                        />
                    ))}
            </div>
            <div className="axis">
                <span>{points[0]?.date}</span>
                <span>{price.until_date}</span>
            </div>
            {target && <p className="hint">{t("game_history.target", { price: target.price })}</p>}
        </div>
    );
}
