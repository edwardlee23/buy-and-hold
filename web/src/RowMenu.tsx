import { useEffect, useState } from "react";
import { getGameActions } from "./api";
import { t } from "./i18n";
import { GameActionItems, MenuItem, PopupMenu } from "./PopupMenu";
import type { Menu } from "./Table";
import type { Action, GameActionItem } from "./types";

/**
 * The context menu of a row: notes and the app's own commands, then Steam's actions for the game
 * as the back end offers them (asked for when the menu opens). With several games selected, the
 * Steam actions are left out: they would act on the clicked game only.
 */
export function RowMenu({
    menu,
    many,
    run,
    editNote,
    editMany,
    editTarget,
    close,
}: {
    menu: Menu;
    /** The selected game count when clicked inside a multi-selection, otherwise 1. */
    many: number;
    run: (a: Action) => void;
    editNote: (id: number) => void;
    editMany: () => void;
    /** Only for a game on the wishlist: the others have no price. */
    editTarget: ((id: number) => void) | undefined;
    close: () => void;
}) {
    const { id } = menu;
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
    return (
        <PopupMenu x={menu.x} y={menu.y} close={close}>
            {many > 1 && item(t("menu.edit_many", { count: many }), editMany)}
            {item(many > 1 ? t("menu.edit_this_note") : t("menu.edit_note"), () => editNote(id))}
            {many === 1 && editTarget && item(t("menu.target"), () => editTarget(id))}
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
