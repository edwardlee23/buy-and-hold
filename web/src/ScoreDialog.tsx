import { Dialog } from "./Dialog";
import type { Run, Ui } from "./types";
import { useDraft } from "./useDraft";

export function ScoreDialog({
    score,
    version,
    run,
    close,
}: {
    score: Ui["score"];
    version: number;
    run: Run;
    close: () => void;
}) {
    return (
        <Dialog title="分數設定" close={close}>
            <p>
                分數 =
                各因子（0–100）依權重的加權平均；缺資料的因子不計入。滑鼠移到表格的分數上可看各因子。
            </p>
            <div className="inline">
                預設組：
                {score.presets.map(({ id, label }, index) => (
                    <button
                        type="button"
                        key={id}
                        aria-pressed={id === score.preset}
                        onClick={() => run({ type: "preset", index })}
                    >
                        {label}
                    </button>
                ))}
                <span>
                    目前：{score.presets.find((p) => p.id === score.preset)?.label ?? "自訂"}
                </span>
            </div>
            <h3>權重</h3>
            {score.weights.map((w, index) => (
                <Slider
                    // biome-ignore lint/suspicious/noArrayIndexKey: the factors and their order are fixed
                    key={index}
                    label={w.label}
                    value={w.value}
                    version={version}
                    min={0}
                    max={score.weight_max}
                    send={(value) => run({ type: "weight", index, value })}
                />
            ))}
            <h3>
                標籤偏好（−{score.pref_max} 到 +{score.pref_max}）
            </h3>
            {score.tags.map((t) => (
                <div className="inline" key={t.id}>
                    <Slider
                        label={t.name}
                        value={t.pref}
                        version={version}
                        min={-score.pref_max}
                        max={score.pref_max}
                        send={(pref) => run({ type: "tag_pref", id: t.id, pref })}
                    />
                    <button
                        type="button"
                        aria-label={`移除${t.name}`}
                        onClick={() => run({ type: "tag_pref", id: t.id, pref: null })}
                    >
                        移除
                    </button>
                </div>
            ))}
            <select
                aria-label="加入標籤"
                value=""
                onChange={(e) => run({ type: "tag_pref", id: Number(e.target.value), pref: 1 })}
            >
                <option value="">加入標籤…</option>
                {score.addable.map((t) => (
                    <option key={t.id} value={t.id}>
                        {t.name}
                    </option>
                ))}
            </select>
        </Dialog>
    );
}

function Slider({
    label,
    value,
    version,
    min,
    max,
    send,
}: {
    label: string;
    value: number;
    version: number;
    min: number;
    max: number;
    send: (v: number) => Promise<number | null>;
}) {
    const [shown, change] = useDraft(value, version, send);
    return (
        <label className="slider">
            <span>{label}</span>
            <input
                type="range"
                min={min}
                max={max}
                value={shown}
                onChange={(e) => change(e.target.valueAsNumber)}
            />
            <output>{shown}</output>
        </label>
    );
}
