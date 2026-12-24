import { type ReactNode, useEffect, useId, useState } from "react";
import { getNote } from "./api";
import { Dialog } from "./Dialog";
import { t } from "./i18n";
import type { MyTag, NoteEdit, Run, TagChange, Ui } from "./types";

/** The name of a tag to add; the browser completes it from the tags in use. */
export function TagInput({
    value,
    change,
    known,
}: {
    value: string;
    change: (name: string) => void;
    known: string[];
}) {
    const list = useId();
    return (
        <>
            <input
                aria-label={t("my_tags.add")}
                placeholder={t("my_tags.add")}
                list={list}
                value={value}
                onChange={(e) => change(e.target.value)}
            />
            <datalist id={list}>
                {known.map((name) => (
                    <option key={name} value={name} />
                ))}
            </datalist>
        </>
    );
}

/** A game's own tags, each with a button that removes it, and the field that adds one. */
export function TagsField({
    tags,
    known,
    save,
    chip = (name) => name,
}: {
    tags: string[];
    known: MyTag[];
    /** null when it was not saved. */
    save: (change: TagChange) => Promise<number | null>;
    /** How a tag is shown. */
    chip?: (name: string) => ReactNode;
}) {
    const [name, setName] = useState("");
    return (
        <>
            {tags.length > 0 && (
                <div className="inline">
                    {tags.map((tag) => (
                        <span key={tag}>
                            {chip(tag)}
                            <button
                                type="button"
                                className="small"
                                aria-label={t("my_tags.remove", { tag })}
                                title={t("my_tags.remove", { tag })}
                                onClick={() => save({ remove_tags: [tag] })}
                            >
                                ✕
                            </button>
                        </span>
                    ))}
                </div>
            )}
            <form
                className="inline"
                onSubmit={async (e) => {
                    e.preventDefault();
                    if (!name.trim()) return;
                    // Kept when the name is refused, along with what was typed while waiting.
                    if ((await save({ add_tags: [name] })) !== null)
                        setName((now) => (now === name ? "" : now));
                }}
            >
                <TagInput
                    value={name}
                    change={setName}
                    known={known.map((tag) => tag.name).filter((n) => !tags.includes(n))}
                />
                <button type="submit" disabled={!name.trim()}>
                    {t("my_tags.add_button")}
                </button>
            </form>
        </>
    );
}

/** The own tags of the game in the note dialog, read again after each change. */
export function NoteTags({ edit, known, run }: { edit: NoteEdit; known: MyTag[]; run: Run }) {
    const { account, id } = edit;
    const [tags, setTags] = useState(edit.tags);
    return (
        <fieldset>
            <legend>{t("column.my_tags")}</legend>
            <TagsField
                tags={tags}
                known={known}
                save={async (change) => {
                    const version = await run({ type: "save_note", account, id, change });
                    if (version === null) return null;
                    // A failure to read leaves the old list; the tag is saved.
                    const now = await getNote(id).catch(() => null);
                    if (now?.account === account) setTags(now.tags);
                    return version;
                }}
            />
        </fieldset>
    );
}

/** Renames and deletes the user's own tags on all games of the account. */
export function MyTagsDialog({
    account,
    tags,
    run,
    close,
}: {
    account: number;
    tags: Ui["my_tags"];
    run: Run;
    close: () => void;
}) {
    // A tag that only the filter names is on no game.
    const used = tags.filter((tag) => tag.games > 0);
    return (
        <Dialog title={t("column.my_tags")} close={close}>
            {used.length === 0 && <p>{t("my_tags.none")}</p>}
            {used.map((tag) => (
                <OneTag key={tag.name} account={account} tag={tag} run={run} />
            ))}
        </Dialog>
    );
}

function OneTag({ account, tag, run }: { account: number; tag: MyTag; run: Run }) {
    const [name, setName] = useState(tag.name);
    const [asking, setAsking] = useState(false);
    const [busy, setBusy] = useState(false);
    // The number of games in the question must be the one that is deleted.
    // biome-ignore lint/correctness/useExhaustiveDependencies: asked again when the number changes
    useEffect(() => setAsking(false), [tag.games]);
    const send = async (action: Parameters<Run>[0]) => {
        setBusy(true);
        await run(action);
        setBusy(false);
    };
    return (
        <form
            onSubmit={(e) => {
                e.preventDefault();
                send({ type: "rename_my_tag", account, from: tag.name, to: name });
            }}
        >
            <div className="inline">
                <input
                    aria-label={t("my_tags.new_name", { tag: tag.name })}
                    value={name}
                    onChange={(e) => setName(e.target.value)}
                />
                {t("my_tags.games", { count: tag.games })}
                <button type="submit" disabled={busy || !name.trim() || name.trim() === tag.name}>
                    {t("my_tags.rename")}
                </button>
                {!asking && (
                    <button
                        type="button"
                        aria-label={t("my_tags.delete_this", { tag: tag.name })}
                        onClick={() => setAsking(true)}
                    >
                        {t("my_tags.delete")}
                    </button>
                )}
            </div>
            {asking && (
                <div className="inline" role="alert">
                    <span>{t("my_tags.delete_ask", { tag: tag.name, count: tag.games })}</span>
                    <button
                        type="button"
                        disabled={busy}
                        onClick={() => send({ type: "delete_my_tag", account, name: tag.name })}
                    >
                        {t("my_tags.delete")}
                    </button>
                    <button type="button" onClick={() => setAsking(false)}>
                        {t("button.cancel")}
                    </button>
                </div>
            )}
        </form>
    );
}
