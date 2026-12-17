import { Dialog } from "./Dialog";
import { t } from "./i18n";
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
    const preset = score.presets.find((p) => p.id === score.preset)?.label ?? t("score.custom");
    return (
        <Dialog title={t("score.title")} close={close}>
            <p>{t("score.explanation")}</p>
            <div className="inline">
                {t("score.presets")}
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
                <span>{t("score.current", { preset })}</span>
            </div>
            <h3>{t("score.weights")}</h3>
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
            <h3>{t("score.tag_prefs", { max: score.pref_max })}</h3>
            {score.tags.map((tag) => (
                <div className="inline" key={tag.id}>
                    <Slider
                        label={tag.name}
                        value={tag.pref}
                        version={version}
                        min={-score.pref_max}
                        max={score.pref_max}
                        send={(pref) => run({ type: "tag_pref", id: tag.id, pref })}
                    />
                    <button
                        type="button"
                        aria-label={t("score.remove_tag", { tag: tag.name })}
                        onClick={() => run({ type: "tag_pref", id: tag.id, pref: null })}
                    >
                        {t("score.remove")}
                    </button>
                </div>
            ))}
            <select
                aria-label={t("score.add_tag")}
                value=""
                onChange={(e) => run({ type: "tag_pref", id: Number(e.target.value), pref: 1 })}
            >
                <option value="">{t("score.choose_tag")}</option>
                {score.addable.map((tag) => (
                    <option key={tag.id} value={tag.id}>
                        {tag.name}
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
