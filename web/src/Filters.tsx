// The filter row of the toolbar. The filter itself lives in the back end, which saves it and applies
// it to the list; ui.filter, the choices, the counts and the button texts all come from there.
//
// - Each control keeps only a draft of its own value (useDraft), so it answers at once although the
//   list follows later.
// - It sends only what it changes, one field or one item of a list, never the whole filter: the
//   filter it knows may be older than a change that is still on its way.
// - The one state the back end does not know is the text of a number or a date being typed
//   (OptionalNumber, DateField): half a number is not a condition yet.

import { type ReactNode, useEffect, useId, useRef, useState } from "react";
import { DateField } from "./DateField";
import { around, SLOT, t } from "./i18n";
import { Popover } from "./Popover";
import type { Filter, FilterItem, FriendMenu, Option, Run, Ui } from "./types";
import { useDraft, useSavedCheck } from "./useDraft";
import { type TagPick, useMyTagPick, useTagPick } from "./useTagPick";

type KeysOf<T> = { [K in keyof Filter]: T extends Filter[K] ? K : never }[keyof Filter];

type Props = { ui: Ui; run: Run };

export function Filters({ ui, run, manageTags }: Props & { manageTags: () => void }) {
    const [name, setName] = useDraft(ui.filter.name_query, ui.version, (name_query) =>
        run({ type: "filter", filter: { name_query } }),
    );
    return (
        <>
            <input
                type="search"
                aria-label={t("filter.name")}
                placeholder={t("filter.name")}
                title={t("filter.name_hint")}
                value={name}
                onChange={(e) => setName(e.target.value)}
            />
            <Flag ui={ui} run={run} name="unplayed_only" label={t("filter.unplayed")} />
            <Flag ui={ui} run={run} name="show_non_games" label={t("filter.non_games")} />
            <Popover label={ui.tag_text} className="wide">
                {() => <TagFilters ui={ui} run={run} />}
            </Popover>
            <Popover label={ui.my_tag_text} className="wide">
                {(close) => (
                    <MyTagFilters
                        ui={ui}
                        run={run}
                        manage={() => {
                            // First, so that focus comes back to its button after the dialog.
                            close();
                            manageTags();
                        }}
                    />
                )}
            </Popover>
            <Popover label={ui.friends.text} className="wide">
                {() => <FriendFilters ui={ui} run={run} />}
            </Popover>
            <Popover
                label={
                    ui.extra_count
                        ? t("filter.more_active", { number: ui.extra_count })
                        : t("filter.more")
                }
            >
                {() => <MoreFilters ui={ui} run={run} />}
            </Popover>
        </>
    );
}

function TagFilters({ ui, run }: Props) {
    return (
        <>
            <TagMode
                ui={ui}
                run={run}
                name="tags_all"
                none={{ tag_ids: [], tags_all: false, tag_excluded: [] }}
            />
            {ui.tag_options.map((tag) => (
                <SteamTag key={tag.id} tag={tag} ui={ui} run={run} />
            ))}
        </>
    );
}

/** The filter by the user's own tags, and the way to rename and delete them. */
function MyTagFilters({ ui, run, manage }: Props & { manage: () => void }) {
    if (ui.my_tags.length === 0) return <p>{t("my_tags.none")}</p>;
    return (
        <>
            <TagMode
                ui={ui}
                run={run}
                name="my_tags_all"
                none={{ my_tags: [], my_tags_all: false, my_tags_excluded: [] }}
            />
            {ui.my_tags.map((tag) => (
                <MyTag key={tag.name} name={tag.name} ui={ui} run={run} />
            ))}
            {ui.my_tags.some((tag) => tag.games > 0) && (
                <button type="button" onClick={manage}>
                    {t("my_tags.manage")}
                </button>
            )}
        </>
    );
}

/** The filter by friends who own the game too. Showing it is what asks Steam for the friend list. */
function FriendFilters({ ui, run }: Props) {
    const { options, full, ask, note } = ui.friends;
    // When the menu opens, and later only when the back end says that it could not be asked then:
    // run is another function each time.
    const latest = useRef(run);
    latest.current = run;
    const opened = useRef(false);
    useEffect(() => {
        if (ask || !opened.current) latest.current({ type: "friend_list" });
        opened.current = true;
    }, [ask]);
    return (
        <>
            {options.length > 0 && (
                <>
                    <p>{t("filter.friends_hint")}</p>
                    <button
                        type="button"
                        onClick={() => run({ type: "filter", filter: { friends: [] } })}
                    >
                        {t("filter.clear_tags")}
                    </button>
                </>
            )}
            <div role="status">
                {note && <p>{note}</p>}
                {full && <p>{full}</p>}
            </div>
            {options.map((friend) => (
                <Friend key={friend.id} friend={friend} ui={ui} run={run} />
            ))}
        </>
    );
}

function Friend({ friend, ui, run }: Props & { friend: FriendMenu["options"][number] }) {
    const state = useId();
    const [picked, pick] = useDraft(friend.picked, ui.version, (on) =>
        run({ type: "filter_item", item: { friends: friend.id }, on }),
    );
    return (
        <div className="tag-filter">
            <label>
                <input
                    type="checkbox"
                    checked={picked}
                    disabled={!picked && ui.friends.full !== null}
                    aria-describedby={friend.state ? state : undefined}
                    onChange={(e) => pick(e.target.checked)}
                />
                {friend.name}
            </label>
            {friend.state && (
                <span id={state} className="hint">
                    {friend.state}
                </span>
            )}
        </div>
    );
}

/** Above a list of tags: clears it (none), and whether any or all of the checked ones must match. */
function TagMode({
    ui,
    run,
    name,
    none,
}: Props & { name: "tags_all" | "my_tags_all"; none: Partial<Filter> }) {
    const [all, setAll] = useDraft(ui.filter[name], ui.version, (on) =>
        run({ type: "filter", filter: { [name]: on } }),
    );
    const mode = (value: boolean, label: string) => (
        <label>
            <input
                type="radio"
                name={name}
                checked={all === value}
                onChange={() => setAll(value)}
            />
            {label}
        </label>
    );
    return (
        <>
            <button type="button" onClick={() => run({ type: "filter", filter: none })}>
                {t("filter.clear_tags")}
            </button>
            <fieldset>
                <legend>{t("filter.checked_tags")}</legend>
                {mode(false, t("filter.any"))}
                {mode(true, t("filter.all"))}
            </fieldset>
        </>
    );
}

function SteamTag({ tag, ui, run }: Props & { tag: Option }) {
    return <TagFilter name={tag.name} state={useTagPick(tag.id, ui, run)} />;
}

function MyTag({ name, ui, run }: Props & { name: string }) {
    return <TagFilter name={name} state={useMyTagPick(name, ui, run)} />;
}

/** One tag: checked includes it; "exclude" hides the games that have it. */
function TagFilter({
    name,
    state: [pick, setPick],
}: {
    name: string;
    state: [TagPick, (to: TagPick) => void];
}) {
    const excluded = pick === "excluded";
    return (
        <div className="tag-filter">
            <label className={excluded ? "excluded" : undefined}>
                <input
                    type="checkbox"
                    checked={pick === "included"}
                    onChange={(e) => setPick(e.target.checked ? "included" : null)}
                />
                {name}
            </label>
            <button
                type="button"
                className="tag"
                aria-label={t("filter.exclude_tag", { tag: name })}
                aria-pressed={excluded}
                onClick={() => setPick(excluded ? null : "excluded")}
            >
                {t("filter.exclude")}
            </button>
        </div>
    );
}

function MoreFilters({ ui, run }: Props) {
    const f = ui.filter;
    /** text is the whole condition, with SLOT in the place of the number. */
    const number = (
        key: KeysOf<number>,
        text: string,
        initial: number,
        min: number,
        max: number,
        whenLeft = false,
    ) => (
        <OptionalNumber
            text={text}
            value={f[key]}
            version={ui.version}
            initial={initial}
            min={min}
            max={max}
            whenLeft={whenLeft}
            send={(v) => run({ type: "filter", filter: { [key]: v } })}
        />
    );
    const date = (key: Exclude<KeysOf<string>, "name_query">, text: string, initial: string) => (
        <OptionalDate
            text={text}
            value={f[key]}
            version={ui.version}
            initial={initial}
            max={ui.today}
            send={(v) => run({ type: "filter", filter: { [key]: v } })}
        />
    );
    /** The number decides between the singular and the plural, so the text is made with it. */
    const slotAt = (count: number, text: string) => text.replace(String(count), SLOT);
    const within = f.updated_within ?? 6;
    const notFor = f.not_updated_for ?? 12;
    return (
        <>
            <h3>{t("filter.status")}</h3>
            <Flag ui={ui} run={run} name="installed_only" label={t("filter.installed")} />
            <p>{t("filter.hidden_statuses")}</p>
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
            <h3>{t("filter.features")}</h3>
            <Items
                ui={ui}
                run={run}
                options={ui.features}
                selected={f.features}
                item={(id) => ({ features: id })}
            />
            <h3>{t("filter.numbers")}</h3>
            {number("min_rating", t("filter.min_rating", { value: SLOT }), 80, 0, 100)}
            {number("min_reviews", t("filter.min_reviews", { value: SLOT }), 100, 0, 10_000_000)}
            {number("min_players", t("filter.min_players", { value: SLOT }), 100, 0, 10_000_000)}
            {number(
                "updated_within",
                slotAt(within, t("filter.updated_within", { count: within })),
                within,
                1,
                600,
            )}
            {number(
                "not_updated_for",
                slotAt(notFor, t("filter.not_updated_for", { count: notFor })),
                notFor,
                1,
                600,
            )}
            {number(
                "year_from",
                t("filter.year_from", { value: SLOT }),
                ui.this_year - 5,
                1970,
                2100,
            )}
            {number("year_to", t("filter.year_to", { value: SLOT }), ui.this_year, 1970, 2100)}
            {number("hours_min", t("filter.hours_min", { value: SLOT }), 1, 0, 100_000)}
            {number("hours_max", t("filter.hours_max", { value: SLOT }), 10, 0, 100_000)}
            {number("achievements_min", t("filter.achievements_min", { value: SLOT }), 50, 0, 100)}
            {number("achievements_max", t("filter.achievements_max", { value: SLOT }), 99, 0, 100)}
            {date(
                "finished_from",
                t("filter.finished_from", { value: SLOT }),
                `${ui.this_year}-01-01`,
            )}
            {date("finished_to", t("filter.finished_to", { value: SLOT }), ui.today)}
            <Flag
                ui={ui}
                run={run}
                name="on_sale_only"
                label={t("filter.on_sale")}
                title={t("filter.on_sale_hint")}
            />
            <Flag
                ui={ui}
                run={run}
                name="at_low_only"
                label={t("filter.at_low")}
                title={t("filter.at_low_hint")}
            />
            <Flag
                ui={ui}
                run={run}
                name="at_target_only"
                label={t("filter.at_target")}
                title={t("filter.at_target_hint")}
            />
            <Flag ui={ui} run={run} name="queued_only" label={t("filter.queued")} />
            {number(
                "price_max",
                t("filter.price_max", { value: ui.currency.before + SLOT + ui.currency.after }),
                ui.price_start,
                0,
                // In whole units of any region's currency: a won price can be over ₩100,000.
                10_000_000,
                // A limit is in the currency of the region at the time it is sent: a half-typed
                // number, or the old one again, must not turn NT$ 400 into $400.
                true,
            )}
            <h3>{t("filter.languages")}</h3>
            <Items
                ui={ui}
                run={run}
                options={ui.languages}
                selected={f.languages}
                item={(id) => ({ languages: id })}
            />
            <button type="button" onClick={() => run({ type: "clear_extra" })}>
                {t("filter.clear_more")}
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

/** An on or off condition. */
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

/** A multi-select list; only the item checked or unchecked is sent. */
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

/**
 * The number field appears only when checked; unchecked means not set. Invalid input reverts to the
 * value before editing began, shown once the field loses focus. With whenLeft nothing is sent while
 * typing: only a new valid number, on Enter, when the field is left or before the app ends.
 */
export function OptionalNumber({
    text,
    value,
    version,
    initial,
    min,
    max,
    whenLeft,
    send,
}: {
    text: string;
    value: number | null;
    version: number;
    initial: number;
    min: number;
    max: number;
    whenLeft: boolean;
    send: (v: number | null) => Promise<number | null>;
}) {
    // A click outside closes the panel before the field loses focus. Before useDraft, which sends
    // what is waiting when it is removed.
    const leave = useRef(() => {});
    useEffect(() => () => leave.current(), []);
    const [shown, change] = useDraft(value, version, send);
    /** next is the typed number, null when invalid. */
    const [edit, setEdit] = useState<{ text: string; from: number; next: number | null } | null>(
        null,
    );
    /** A new valid number that is sent only when the field is left. */
    const held = whenLeft && edit && edit.next !== shown ? edit.next : null;
    leave.current = () => {
        if (held !== null) change(held);
        setEdit(null);
    };
    // The window can close with the focus still in the field.
    useSavedCheck(
        () => held === null,
        () => leave.current(),
    );
    return (
        <Optional text={text} on={shown !== null} toggle={(on) => change(on ? initial : null)}>
            {(label) =>
                shown !== null && (
                    <input
                        type="number"
                        aria-label={label}
                        min={min}
                        max={max}
                        value={edit?.text ?? shown}
                        onChange={(e) => {
                            const from = edit?.from ?? shown;
                            const n = e.target.valueAsNumber;
                            const next = Number.isInteger(n) && n >= min && n <= max ? n : null;
                            setEdit({ text: e.target.value, from, next });
                            if (!whenLeft) change(next ?? from);
                        }}
                        onKeyDown={(e) => whenLeft && e.key === "Enter" && leave.current()}
                        onBlur={() => leave.current()}
                    />
                )
            }
        </Optional>
    );
}

/** The same for a day (DateField); an emptied field unchecks it. */
function OptionalDate({
    text,
    value,
    version,
    initial,
    max,
    send,
}: {
    text: string;
    value: string | null;
    version: number;
    initial: string;
    max: string;
    send: (v: string | null) => Promise<number | null>;
}) {
    const [shown, change] = useDraft(value, version, send);
    return (
        <Optional text={text} on={shown !== null} toggle={(on) => change(on ? initial : null)}>
            {(label) => <DateField label={label} value={shown} max={max} change={change} />}
        </Optional>
    );
}

/** A condition with a value of its own: the checkbox, and while it is checked the value's field. */
function Optional({
    text,
    on,
    toggle,
    children,
}: {
    /** The whole condition, with SLOT in the place of the field. */
    text: string;
    on: boolean;
    toggle: (on: boolean) => void;
    /** Takes what the field is called. */
    children: (label: string) => ReactNode;
}) {
    const [label, unit] = around(text).map((part) => part.trim()) as [string, string];
    return (
        <div className="inline">
            <label>
                <input type="checkbox" checked={on} onChange={(e) => toggle(e.target.checked)} />
                {label}
            </label>
            {on && (
                <span>
                    {children(unit ? t("filter.label_with_unit", { label, unit }) : label)}
                    {unit}
                </span>
            )}
        </div>
    );
}
