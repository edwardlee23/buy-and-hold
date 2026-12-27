import { useEffect, useState } from "react";
import { getGameActions } from "./api";
import { t } from "./i18n";
import { GameActionItems, MenuItem, PopupMenu } from "./PopupMenu";
import type { Menu } from "./Table";
import type { Action, GameActionItem, QueueChange, Row } from "./types";

/**
 * The context menu of a row: notes and the app's own commands, then Steam's actions for the game
 * as the back end offers them (asked for when the menu opens). With several games selected, the
 * Steam actions are left out: they would act on the clicked game only.
 */
export function RowMenu({
    menu,
    picked,
    account,
    run,
    editNote,
    editMany,
    editTarget,
    close,
}: {
    menu: Menu;
    /** The selected games in the order of the list when clicked among them, otherwise that one. */
    picked: Row[];
    account: number | null;
    run: (a: Action) => void;
    editNote: (id: number) => void;
    editMany: () => void;
    /** Only for a game on the wishlist: the others have no price. */
    editTarget: ((id: number) => void) | undefined;
    close: () => void;
}) {
    const { id } = menu;
    const many = picked.length;
    const [groups, setGroups] = useState<GameActionItem[][]>([]);
    useEffect(() => {
        setGroups([]);
        if (many > 1) return;
        let stopped = false;
        getGameActions(id).then(
            (g) => {
                if (!stopped) setGroups(g);
            },
            () => {},
        );
        return () => {
            stopped = true;
        };
    }, [id, many]);

    const item = (label: string, f: () => void) => (
        <MenuItem label={label} onClick={f} close={close} />
    );
    const queueItem = (label: string, change: QueueChange) =>
        account !== null && item(label, () => run({ type: "queue", account, change }));
    const add = picked.filter((r) => !r.q).map((r) => r.id);
    const remove = picked.filter((r) => r.q).map((r) => r.id);
    const place = picked[0]?.q;
    return (
        <PopupMenu x={menu.x} y={menu.y} close={close}>
            {many > 1 && item(t("menu.edit_many", { count: many }), editMany)}
            {item(many > 1 ? t("menu.edit_this_note") : t("menu.edit_note"), () => editNote(id))}
            {many === 1 && editTarget && item(t("menu.target"), () => editTarget(id))}
            {many > 1 ? (
                <>
                    {add.length > 0 &&
                        queueItem(t("queue.add_many", { count: add.length }), { add })}
                    {remove.length > 0 &&
                        queueItem(t("queue.remove_many", { count: remove.length }), { remove })}
                </>
            ) : (
                <>
                    {add.length > 0 && queueItem(t("queue.add"), { add })}
                    {place?.up && queueItem(t("queue.up"), { up: id })}
                    {place?.up && queueItem(t("queue.top"), { top: id })}
                    {place?.down && queueItem(t("queue.down"), { down: id })}
                    {remove.length > 0 && queueItem(t("queue.remove"), { remove })}
                </>
            )}
            {item(t("menu.force"), () => run({ type: "force", id }))}
            {item(many > 1 ? t("menu.open_this_steam") : t("menu.open_steam"), () =>
                run({ type: "open_steam", id }),
            )}
            {item(many > 1 ? t("menu.open_this_store") : t("menu.open_store"), () =>
                run({ type: "open_store", id }),
            )}
            <GameActionItems id={id} groups={groups} after run={run} close={close} />
        </PopupMenu>
    );
}
