import { useState } from "react";
import { BarChart } from "./BarChart";
import type { GameHistory, PriceItem } from "./types";

/** 詳細面板的「歷史」區：近一年的時數與全部的價格變化。 */
export function History({ history }: { history: GameHistory }) {
    const { play, price } = history;
    return (
        <section className="history" aria-label="歷史">
            <h3>近一年遊玩時數</h3>
            {play ? <Play play={play} /> : <p>還沒有這款遊戲的遊玩紀錄。</p>}
            {price && (
                <>
                    <h3>價格</h3>
                    <Prices price={price} />
                </>
            )}
        </section>
    );
}

function Play({ play }: { play: NonNullable<GameHistory["play"]> }) {
    return (
        <>
            {play.minutes > 0 ? (
                <p>
                    合計 <strong>{play.total}</strong>
                </p>
            ) : (
                <p>近一年沒有增加時數。</p>
            )}
            <p className="hint">
                從 {play.since} 開始記錄，之前的時數不知道是哪天玩的。
                {play.earlier && "標示「含更早」的時數隔了很久才讀取，其中可能有一年以前玩的。"}
            </p>
            {play.minutes > 0 && (
                <BarChart title={`${play.unit}遊玩時數`} unit={play.unit} bars={play.bars} />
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
                    <p>
                        只有一種價格：{only.price}（{only.date} 起）。價格變了才會有圖。
                    </p>
                )
            )}
            {points.length > 1 && (
                <details>
                    <summary>價格表</summary>
                    <PriceTable items={points} />
                </details>
            )}
            {future.length > 0 && (
                <details>
                    <summary>日期不準的價格</summary>
                    <p className="hint">
                        電腦時鐘曾經調快，這幾筆的日期比今天晚，所以不畫在圖上；最低價仍包含它們。
                    </p>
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
                    <th>日期</th>
                    <th>售價</th>
                    <th>折扣</th>
                </tr>
            </thead>
            <tbody>
                {items.toReversed().map((p) => (
                    <tr key={p.at}>
                        <td>{p.date}</td>
                        <td>
                            {p.price}
                            {p.low && <span className="low">最低</span>}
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
                {pointed ? `${pointed.date} 起：${pointed.price}` : `記錄以來最低：${low}`}
            </p>
            <div className="prices" role="img" aria-label={`價格階梯圖，記錄以來最低 ${low}`}>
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
