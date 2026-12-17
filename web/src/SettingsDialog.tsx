import { Dialog } from "./Dialog";
import { LANGS, t } from "./i18n";
import type { Lang, LangChoice, Run, Ui } from "./types";

/** Each in its own language, so that everyone finds theirs whatever the app is set to. */
const NAMES: Record<Lang, string> = {
    en: "English",
    "zh-TW": "繁體中文",
    ja: "日本語",
    de: "Deutsch",
    ko: "한국어",
};

/** Changes apply at once and are saved by the backend. */
export function SettingsDialog({
    settings,
    run,
    close,
}: {
    settings: Ui["settings"];
    run: Run;
    close: () => void;
}) {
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
        </Dialog>
    );
}
