import { Dialog } from "./Dialog";
import { OptionalNumber } from "./Filters";
import { SLOT, t } from "./i18n";
import type { Run, TargetEdit } from "./types";

/** The highest target, as in src/app/targets.rs. */
const MAX = 10_000_000;

/**
 * The target price of a game. The key changes with the account, game and region, so an amount is
 * saved for what it was typed for.
 */
export function TargetField({
    id,
    edit,
    version,
    run,
}: {
    id: number;
    edit: TargetEdit;
    version: number;
    run: Run;
}) {
    const { account, region } = edit;
    return (
        <OptionalNumber
            text={t("target.label", { value: edit.before + SLOT + edit.after })}
            value={edit.amount}
            version={version}
            initial={edit.start}
            min={0}
            max={MAX}
            // A half-typed amount could count as reached.
            whenLeft
            send={(amount) => run({ type: "set_target", account, id, region, amount })}
        />
    );
}

/** The same from the menu of a row. */
export function TargetDialog({
    id,
    name,
    edit,
    run,
    close,
}: {
    id: number;
    name: string;
    edit: TargetEdit;
    run: Run;
    close: () => void;
}) {
    return (
        <Dialog title={t("target.edit_title", { game: name })} close={close}>
            {/* Fetched when the dialog opened and never updated, so the typed amount always shows. */}
            <TargetField id={id} edit={edit} version={0} run={run} />
        </Dialog>
    );
}
