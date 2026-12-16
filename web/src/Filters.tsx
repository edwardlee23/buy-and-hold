import { useState } from "react";
import { Popover } from "./Popover";
import type { Filter, FilterItem, Option, Run, Ui } from "./types";
import { useDraft } from "./useDraft";
import { useTagPick } from "./useTagPick";

type KeysOf<T> = { [K in keyof Filter]: T extends Filter[K] ? K : never }[keyof Filter];

type Props = { ui: Ui; run: Run };

export function Filters({ ui, run }: Props) {
    const [name, setName] = useDraft(ui.filter.name_query, ui.version, (name_query) =>
        run({ type: "filter", filter: { name_query } }),
    );
    return (
        <>
            <input
                type="search"
                aria-label="搜尋名稱"
                placeholder="搜尋名稱"
                title="名稱含這段文字（不分大小寫）"
                value={name}
                onChange={(e) => setName(e.target.value)}
            />
            <Flag ui={ui} run={run} name="unplayed_only" label="只顯示沒玩過" />
            <Flag ui={ui} run={run} name="show_non_games" label="顯示非遊戲" />
            <Popover label={ui.tag_text} className="wide">
                {() => <TagFilters ui={ui} run={run} />}
            </Popover>
            <Popover label={ui.extra_count ? `更多篩選（${ui.extra_count}）…` : "更多篩選…"}>
                {() => <MoreFilters ui={ui} run={run} />}
            </Popover>
        </>
    );
}

function TagFilters({ ui, run }: Props) {
    const [all, setAll] = useDraft(ui.filter.tags_all, ui.version, (tags_all) =>
        run({ type: "filter", filter: { tags_all } }),
    );
    const mode = (value: boolean, label: string) => (
        <label>
            <input
                type="radio"
                name="tags_all"
                checked={all === value}
                onChange={() => setAll(value)}
            />
            {label}
        </label>
    );
    return (
        <>
            <button
                type="button"
                onClick={() =>
                    run({
                        type: "filter",
                        filter: { tag_ids: [], tags_all: false, tag_excluded: [] },
                    })
                }
            >
                全部清除
            </button>
            <fieldset>
                <legend>勾選的標籤</legend>
                {mode(false, "任一符合")}
                {mode(true, "全部符合")}
            </fieldset>
            {ui.tag_options.map((t) => (
                <TagFilter key={t.id} tag={t} ui={ui} run={run} />
            ))}
        </>
    );
}

/** 一個標籤：勾選是包含，「排除」是不顯示有這個標籤的遊戲。 */
function TagFilter({ tag, ui, run }: Props & { tag: Option }) {
    const [pick, setPick] = useTagPick(tag.id, ui, run);
    const excluded = pick === "tag_excluded";
    return (
        <div className="tag-filter">
            <label className={excluded ? "excluded" : undefined}>
                <input
                    type="checkbox"
                    checked={pick === "tag_ids"}
                    onChange={(e) => setPick(e.target.checked ? "tag_ids" : null)}
                />
                {tag.name}
            </label>
            <button
                type="button"
                className="tag"
                aria-label={`排除${tag.name}`}
                aria-pressed={excluded}
                onClick={() => setPick(excluded ? null : "tag_excluded")}
            >
                排除
            </button>
        </div>
    );
}

function MoreFilters({ ui, run }: Props) {
    const f = ui.filter;
    const number = (
        key: KeysOf<null>,
        label: string,
        initial: number,
        min: number,
        max: number,
        unit: string,
    ) => (
        <OptionalNumber
            label={label}
            value={f[key]}
            version={ui.version}
            initial={initial}
            min={min}
            max={max}
            unit={unit}
            send={(v) => run({ type: "filter", filter: { [key]: v } })}
        />
    );
    return (
        <>
            <h3>狀態</h3>
            <Flag ui={ui} run={run} name="installed_only" label="已安裝" />
            <p>隱藏註記狀態（符合任一個就隱藏）</p>
            <div className="inline">
                {ui.statuses.map((s) => (
                    <Check
                        key={s.value}
                        label={s.label}
                        on={f.hidden_statuses.includes(s.value)}
                        version={ui.version}
                        send={(on) =>
                            run({ type: "filter_item", item: { hidden_statuses: s.value }, on })
                        }
                    />
                ))}
            </div>
            <h3>功能與硬體（全部符合）</h3>
            <Items
                ui={ui}
                run={run}
                options={ui.features}
                selected={f.features}
                item={(id) => ({ features: id })}
            />
            <h3>數值</h3>
            {number("min_rating", "好評率至少", 80, 0, 100, "%")}
            {number("min_reviews", "評論數至少", 100, 0, 10_000_000, "則")}
            {number("year_from", "發行年份從", ui.this_year - 5, 1970, 2100, "年")}
            {number("year_to", "發行年份到", ui.this_year, 1970, 2100, "年")}
            {number("hours_min", "遊玩時數至少", 1, 0, 100_000, "小時")}
            {number("hours_max", "遊玩時數至多", 10, 0, 100_000, "小時")}
            {number("achievements_min", "成就完成度至少", 50, 0, 100, "%")}
            {number("achievements_max", "成就完成度至多", 99, 0, 100, "%")}
            <Flag
                ui={ui}
                run={run}
                name="on_sale_only"
                label="特價中"
                title="願望清單上有折扣的遊戲；沒有價格資料的不顯示"
            />
            <Flag
                ui={ui}
                run={run}
                name="at_low_only"
                label="目前是記錄以來最低價"
                title="只和本程式記錄到的價格比，不是 Steam 的歷史最低價"
            />
            {number("price_max", "價格至多", 300, 0, 100_000, "元")}
            <h3>語言（任一符合）</h3>
            <Items
                ui={ui}
                run={run}
                options={ui.languages}
                selected={f.languages}
                item={(id) => ({ languages: id })}
            />
            <button type="button" onClick={() => run({ type: "clear_extra" })}>
                清除這些篩選
            </button>
        </>
    );
}

type CheckProps = {
    label: string;
    title?: string;
    on: boolean;
    version: number;
    send: (on: boolean) => Promise<number | null>;
};

function Check({ label, title, on, version, send }: CheckProps) {
    const [shown, change] = useDraft(on, version, send);
    return (
        <label title={title}>
            <input type="checkbox" checked={shown} onChange={(e) => change(e.target.checked)} />
            {label}
        </label>
    );
}

/** 開或關的條件。 */
function Flag({
    ui,
    run,
    name,
    ...text
}: Props & { name: KeysOf<boolean>; label: string; title?: string }) {
    return (
        <Check
            {...text}
            on={ui.filter[name]}
            version={ui.version}
            send={(on) => run({ type: "filter", filter: { [name]: on } })}
        />
    );
}

/** 可以複選的清單；一次只送出勾選或取消的那一項。 */
function Items({
    ui,
    run,
    options,
    selected,
    item,
}: Props & { options: Option[]; selected: number[]; item: (id: number) => FilterItem }) {
    return options.map((o) => (
        <Check
            key={o.id}
            label={o.name}
            on={selected.includes(o.id)}
            version={ui.version}
            send={(on) => run({ type: "filter_item", item: item(o.id), on })}
        />
    ));
}

/** 勾選後才出現數字欄，取消勾選就是不設。輸入無效時改回開始編輯前的值，離開欄位後顯示它。 */
function OptionalNumber({
    label,
    value,
    version,
    initial,
    min,
    max,
    unit,
    send,
}: {
    label: string;
    value: number | null;
    version: number;
    initial: number;
    min: number;
    max: number;
    unit: string;
    send: (v: number | null) => Promise<number | null>;
}) {
    const [shown, change] = useDraft(value, version, send);
    const [edit, setEdit] = useState<{ text: string; from: number } | null>(null);
    return (
        <div className="inline">
            <label>
                <input
                    type="checkbox"
                    checked={shown !== null}
                    onChange={(e) => change(e.target.checked ? initial : null)}
                />
                {label}
            </label>
            {shown !== null && (
                <span>
                    <input
                        type="number"
                        aria-label={`${label}（${unit}）`}
                        min={min}
                        max={max}
                        value={edit?.text ?? shown}
                        onChange={(e) => {
                            const from = edit?.from ?? shown;
                            setEdit({ text: e.target.value, from });
                            const n = e.target.valueAsNumber;
                            change(Number.isInteger(n) && n >= min && n <= max ? n : from);
                        }}
                        onBlur={() => setEdit(null)}
                    />
                    {unit}
                </span>
            )}
        </div>
    );
}
