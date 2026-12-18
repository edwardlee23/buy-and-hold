import { useState } from "react";
import { around, SLOT, t } from "./i18n";
import type { Bar, Unit } from "./types";

/** The total of a period, with the time in bold. */
export function Total({ time }: { time: string }) {
    const [before, after] = around(t("stats.total", { time: SLOT }));
    return (
        <p>
            {before}
            <strong>{time}</strong>
            {after}
        </p>
    );
}

function tableTitle(unit: Unit): string {
    switch (unit) {
        case "day":
            return t("chart.table.day");
        case "week":
            return t("chart.table.week");
        case "month":
            return t("chart.table.month");
    }
}

/** A bar chart of playtime, and below it the same as a table that can be opened. */
export function BarChart({ title, unit, bars }: { title: string; unit: Unit; bars: Bar[] }) {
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
                    {/* With no bar pointed at, the highest shows, so the chart has a scale. */}
                    <p className="readout">
                        {pointed
                            ? t("chart.bar", { date: pointed.short, time: pointed.text })
                            : t("chart.highest", { date: top.short, time: top.text })}
                    </p>
                    <div
                        className="bars"
                        role="img"
                        aria-label={t("chart.label", { title, date: top.label, time: top.text })}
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
                <summary>{tableTitle(unit)}</summary>
                <table>
                    <thead>
                        <tr>
                            <th>{t("table.date")}</th>
                            <th>{t("table.playtime")}</th>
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
