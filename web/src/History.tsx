import { useState } from "react";
import { BarChart, Total } from "./BarChart";
import { t } from "./i18n";
import type { GameHistory, PriceItem, Unit } from "./types";

/** 詳細面板的「歷史」區：近一年的時數與全部的價格變化。 */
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
                <BarChart title={chartTitle(play.unit)} unit={play.unit} bars={play.bars} />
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

/** 新的在前。 */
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

/** 價格階梯圖：價格維持到下一次變動，最後一段到最後一次抓到價格為止。 */
function PriceChart({ price }: { price: NonNullable<GameHistory["price"]> }) {
    const { points, until, low } = price;
    const [shown, setShown] = useState<number | null>(null);
    const hover = (i: number) => ({
        onPointerEnter: () => setShown(i),
        onPointerLeave: () => setShown(null),
    });
    const start = points[0]?.at ?? 0;
    const max = Math.max(1, ...points.map((p) => p.cents));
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
                {/* 短的排在後面，疊在上面：指向範圍有最小寬度，才不會被下一段蓋住。 */}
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
        </div>
    );
}
