import { useId, useState } from "react";
import { Filters } from "./Filters";
import { t } from "./i18n";
import { Popover } from "./Popover";
import type { Action, Choice, Run, Ui } from "./types";

export type DialogName = "key" | "score" | "backup" | "stats" | "settings" | "my_tags";

const choiceKey = (c: Choice) => JSON.stringify(c);

export function Toolbar({ ui, run, open }: { ui: Ui; run: Run; open: (d: DialogName) => void }) {
    const layouts = [
        ["Table", t("toolbar.layout.table")],
        ["Cards", t("toolbar.layout.cards")],
    ] as const;
    const filters = useId();
    return (
        <div className="toolbar">
            {/* biome-ignore lint/a11y/useSemanticElements: a row of controls, not a form field */}
            <div className="bar" role="group" aria-label={t("toolbar.shown")}>
                <label>
                    {t("toolbar.account")}
                    <select
                        value={ui.account ?? ""}
                        onChange={(e) => run({ type: "account", id: Number(e.target.value) })}
                    >
                        {ui.account === null && <option value="">{t("toolbar.no_account")}</option>}
                        {ui.accounts.map((a) => (
                            <option key={a.id} value={a.id}>
                                {a.name}
                            </option>
                        ))}
                    </select>
                </label>
                <Popover label={ui.view.title} className="wide">
                    {(close) => <ViewMenu ui={ui} run={run} close={close} />}
                </Popover>
                <span>{t("toolbar.collection")}</span>
                <Popover
                    label={ui.shown.label}
                    name={t("toolbar.collection_shown", { collection: ui.shown.label })}
                >
                    {(close) =>
                        ui.collections.map((c) => (
                            <button
                                type="button"
                                className="item"
                                key={choiceKey(c.choice)}
                                aria-current={choiceKey(c.choice) === choiceKey(ui.shown.choice)}
                                disabled={c.reason !== null}
                                title={c.reason ?? undefined}
                                onClick={() => {
                                    run({ type: "collection", choice: c.choice });
                                    close();
                                }}
                            >
                                {c.label}
                            </button>
                        ))
                    }
                </Popover>
                {/* biome-ignore lint/a11y/useSemanticElements: two toggle buttons, not a form field */}
                <div className="segmented" role="group" aria-label={t("toolbar.layout")}>
                    {layouts.map(([layout, label]) => (
                        <button
                            type="button"
                            key={layout}
                            aria-pressed={ui.layout === layout}
                            onClick={() => run({ type: "layout", layout })}
                        >
                            {label}
                        </button>
                    ))}
                </div>
            </div>
            {/* biome-ignore lint/a11y/useSemanticElements: a group of buttons, not a form field */}
            <div className="commands" role="group" aria-label={t("toolbar.commands")}>
                <button
                    type="button"
                    title={t("toolbar.refresh_hint")}
                    onClick={() => run({ type: "refresh" })}
                >
                    {t("toolbar.refresh")}
                </button>
                <button
                    type="button"
                    disabled={ui.undo === null}
                    title={
                        ui.undo === null
                            ? t("toolbar.undo_none")
                            : t("toolbar.undo_hint", { change: ui.undo })
                    }
                    onClick={() => run({ type: "undo" })}
                >
                    {t("toolbar.undo")}
                </button>
                <button type="button" title={t("toolbar.score_hint")} onClick={() => open("score")}>
                    {t("toolbar.score")}
                </button>
                <button
                    type="button"
                    title={t("toolbar.backup_hint")}
                    onClick={() => open("backup")}
                >
                    {t("toolbar.backup")}
                </button>
                <button type="button" title={t("toolbar.stats_hint")} onClick={() => open("stats")}>
                    {t("toolbar.stats")}
                </button>
                <button type="button" onClick={() => open("key")}>
                    {t("toolbar.key")}
                </button>
                <button type="button" onClick={() => open("settings")}>
                    {t("toolbar.settings")}
                </button>
            </div>
            {/* biome-ignore lint/a11y/useSemanticElements: a row of controls, not a form field */}
            <div className="bar filters" role="group" aria-labelledby={filters}>
                <span id={filters}>{t("toolbar.filters")}</span>
                <Filters ui={ui} run={run} manageTags={() => open("my_tags")} />
                {ui.progress && <span role="status">{ui.progress}</span>}
            </div>
        </div>
    );
}

function ViewMenu({ ui, run, close }: { ui: Ui; run: Run; close: () => void }) {
    const [name, setName] = useState("");
    const { active, modified, names } = ui.view;
    const hasActive = active !== null;
    const view = (action: Extract<Action, { type: "view" }>["action"]) =>
        run({ type: "view", action });
    /** Kept when the name is refused, along with what was typed while waiting. */
    const named = async (action: Parameters<typeof view>[0]) => {
        if ((await view(action)) !== null) setName((now) => (now === name ? "" : now));
    };
    return (
        <>
            {names.map((n) => (
                <button
                    type="button"
                    className="item"
                    key={n}
                    aria-current={n === active}
                    onClick={() => {
                        if (n !== active || modified) view({ Switch: n });
                        close();
                    }}
                >
                    {n}
                </button>
            ))}
            <div className="inline">
                <button
                    type="button"
                    disabled={!hasActive || !modified}
                    title={t("view.save_hint")}
                    onClick={() => view("Save")}
                >
                    {t("view.save")}
                </button>
                <button
                    type="button"
                    disabled={!hasActive || !modified}
                    title={t("view.revert_hint")}
                    onClick={() => view("Revert")}
                >
                    {t("view.revert")}
                </button>
                <button
                    type="button"
                    disabled={!hasActive}
                    title={t("view.delete_hint")}
                    onClick={() => view("Delete")}
                >
                    {t("view.delete")}
                </button>
            </div>
            <input
                aria-label={t("view.name")}
                placeholder={t("view.name")}
                value={name}
                onChange={(e) => setName(e.target.value)}
            />
            <div className="inline">
                <button type="button" onClick={() => named({ SaveAs: name })}>
                    {t("view.save_as")}
                </button>
                <button type="button" disabled={!hasActive} onClick={() => named({ Rename: name })}>
                    {t("view.rename")}
                </button>
            </div>
        </>
    );
}
