import { useState } from "react";
import type { Bar } from "./types";

/** 時數長條圖，下面是可展開的同一份表格。title 例如「每週總時數」。 */
export function BarChart({ title, unit, bars }: { title: string; unit: string; bars: Bar[] }) {
    const [shown, setShown] = useState<number | null>(null);
    const top = bars.reduce<Bar | null>(
        (best, b) => (b.minutes > (best?.minutes ?? 0) ? b : best),
        null,
    );
    const max = top?.minutes ?? 1;
    const pointed = shown === null ? undefined : bars[shown];
    return (
        <>
            {top && (
                <div>
                    {/* 沒有指著長條時顯示最高的一段，讀圖時就有比例。 */}
                    <p className="readout">
                        {pointed
                            ? `${pointed.short}：${pointed.text}`
                            : `最多：${top.short}，${top.text}`}
                    </p>
                    <div
                        className="bars"
                        role="img"
                        aria-label={`${title}長條圖，最多的是 ${top.label}，${top.text}`}
                    >
                        {bars.map((b, i) => (
                            <div
                                key={b.label}
                                className="day"
                                onPointerEnter={() => setShown(i)}
                                onPointerLeave={() => setShown(null)}
                            >
                                <span style={{ height: `${(b.minutes / max) * 100}%` }} />
                            </div>
                        ))}
                    </div>
                    <div className="axis">
                        <span>{bars[0]?.short}</span>
                        {bars.length > 1 && <span>{bars.at(-1)?.short}</span>}
                    </div>
                </div>
            )}
            <details>
                <summary>{unit}時數表</summary>
                <table>
                    <thead>
                        <tr>
                            <th>日期</th>
                            <th>時數</th>
                        </tr>
                    </thead>
                    <tbody>
                        {bars.map((b) => (
                            <tr key={b.label}>
                                <td>{b.label}</td>
                                <td>{b.text}</td>
                            </tr>
                        ))}
                    </tbody>
                </table>
            </details>
        </>
    );
}
