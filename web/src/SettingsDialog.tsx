import { useState } from "react";
import { checkUpdate } from "./api";
import { Dialog } from "./Dialog";
import { LANGS, t } from "./i18n";
import type { Lang, LangChoice, Region, Run, Ui } from "./types";

/** Each in its own language, so that everyone finds theirs whatever the app is set to. */
const NAMES: Record<Lang, string> = {
    en: "English",
    "zh-TW": "繁體中文", // cjk-ok: language name in its own language
    ja: "日本語", // cjk-ok: language name in its own language
    de: "Deutsch",
    ko: "한국어", // cjk-ok: language name in its own language
};

/** Changes apply at once and are saved by the backend. Language and store region are
 * independent: changing one never changes the other. What a check for updates finds is shown in
 * the update bar. */
export function SettingsDialog({
    settings,
    run,
    close,
}: {
    settings: Ui["settings"];
    run: Run;
    close: () => void;
}) {
    const [checking, setChecking] = useState(false);
    const check = () => {
        setChecking(true);
        // It fails only while there is no App, when this window cannot be open.
        checkUpdate()
            .catch(() => {})
            .finally(() => setChecking(false));
    };
    return (
        <Dialog title={t("settings.title")} close={close}>
            <label className="block">
                {t("settings.language")}
                <select
                    value={settings.language}
                    onChange={(e) =>
                        run({ type: "language", choice: e.target.value as LangChoice })
                    }
                >
                    <option value="system">{t("settings.language_system")}</option>
                    {LANGS.map((lang) => (
                        <option key={lang} value={lang} lang={lang}>
                            {NAMES[lang]}
                        </option>
                    ))}
                </select>
            </label>
            <label className="block">
                {t("settings.region")}
                <select
                    value={settings.region}
                    onChange={(e) => run({ type: "region", region: e.target.value as Region })}
                >
                    {settings.regions.map((r) => (
                        <option key={r.code} value={r.code}>
                            {r.name}
                        </option>
                    ))}
                </select>
            </label>
            <label>
                <input
                    type="checkbox"
                    checked={settings.auto_check}
                    onChange={(e) => run({ type: "auto_check", on: e.target.checked })}
                />
                {t("settings.auto_check")}
            </label>
            <p>
                <button type="button" disabled={checking} onClick={check}>
                    {t("settings.check_now")}
                </button>
            </p>
            <label>
                <input
                    type="checkbox"
                    checked={settings.automatic_backup}
                    onChange={(e) => run({ type: "automatic_backup", on: e.target.checked })}
                />
                {t("settings.automatic_backup")}
            </label>
        </Dialog>
    );
}
