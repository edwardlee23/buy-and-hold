// The texts of the front end, from the locale files that src/i18n.rs uses too, by the same rules.
// tests/locales.rs reads the calls: the key is a plain string, and each parameter is named.

import { createContext, useContext } from "react";
import de from "../../locales/de.json";
import en from "../../locales/en.json";
import ja from "../../locales/ja.json";
import ko from "../../locales/ko.json";
import zhTw from "../../locales/zh-TW.json";
import type { Lang } from "./types";

declare global {
    interface Window {
        /** Set by the program before the page loads (start_script in src/shell/mod.rs). */
        startLang?: string;
    }
}

/** A text, or forms chosen by the parameter count; one only in languages with a singular. */
type Text = string | { one?: string; other: string };
type Texts = Record<string, Text>;
type Params = Record<string, string | number>;

const TEXTS: Record<Lang, Texts> = { en, "zh-TW": zhTw, ja, de, ko };

/** In the order of the language menu. */
export const LANGS = Object.keys(TEXTS) as Lang[];

const own = <T>(object: Record<string, T>, name: string) =>
    Object.hasOwn(object, name) ? object[name] : undefined;

/** The text of a language, or else the English one, or else the key. */
export function lookup(
    texts: Record<Lang, Texts>,
    lang: Lang,
    key: string,
    params: Params = {},
): string {
    const found = own(texts[lang], key) ?? own(texts.en, key) ?? key;
    const single = String(own(params, "count")) === "1";
    const text =
        typeof found === "string" ? found : ((single ? found.one : undefined) ?? found.other);
    // One pass, so braces in a value stay as they are.
    return text.replace(/\{([a-z_]+)\}/g, (all, name) => String(own(params, name) ?? all));
}

/** The language of the page until the first state arrives, which names it too. */
export const startLang = (): Lang => LANGS.find((lang) => lang === window.startLang) ?? "en";

let current = startLang();

/** Components show it when they render next, so call this before setting the state they use. */
export function setLang(lang: Lang) {
    current = lang;
    document.documentElement.lang = lang;
}

setLang(current);

/** The text of a key in the current language. */
export function t(key: keyof typeof en, params?: Params): string {
    return lookup(TEXTS, current, key, params);
}

/** The language of the state on screen. */
export const LangContext = createContext<Lang | null>(null);

/**
 * The current language, for a component that does not render with its parent (memo), or that
 * keeps texts from the backend and has to get them again.
 */
export const useLang = (): Lang => useContext(LangContext) ?? current;

/** Give this as a value to find its place in the text; see around. */
export const SLOT = "\0";

/** The text before and after SLOT, for a value that the page shows in its own way. */
export function around(text: string): [string, string] {
    const [before = "", after = ""] = text.split(SLOT);
    return [before, after];
}
