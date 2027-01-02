import { type Accessor, createMemo, createSignal } from "solid-js"
import { holdsMod } from "../page/keys.ts"
import { folderOf, isWithin, parentsOf } from "../paths.ts"
import type { Row } from "./tree.ts"

/** The paths from one row to another one, in both directions. */
export function between(paths: string[], one: string, other: string): string[] {
    const [start, end] = [paths.indexOf(one), paths.indexOf(other)].sort((a, b) => a - b)
    return start < 0 ? [other] : paths.slice(start, end + 1)
}

/** Without those that are in another one of them. */
export function outermost(paths: string[]): string[] {
    const all = new Set(paths)
    return paths.filter((path) => !parentsOf(path).some((folder) => all.has(folder)))
}

/** Which of these go into a folder. None when one of them would go into itself. */
export const movedInto = (paths: string[], folder: string) =>
    paths.some((path) => isWithin(folder, path)) ? [] : paths.filter((path) => folderOf(path) !== folder)

/**
 * The rows that the user has selected with ctrl or shift. Without them, only the row with the focus counts.
 * As in VS Code, something acts on all of them only when it starts at one of them.
 */
export function createSelection(rows: Accessor<Row[]>, current: Accessor<Row | undefined>) {
    const [picked, select] = createSignal<string[]>([])
    const shown = () => rows().flatMap((row) => (row.isNamed ? [] : row.path))
    /** What is not on screen any more, such as in a closed folder, does not count. */
    const selected = createMemo(() => {
        const now = picked()
        if (now.length === 0) return now
        const paths = new Set(shown())
        return now.filter((path) => paths.has(path))
    })

    /** The selected row before a press, which moves the focus before its click comes. */
    let before: string | undefined
    /** Where a range starts. */
    let anchor: string | undefined
    let isRange = false
    return {
        selected,
        select,
        hold(event: PointerEvent) {
            before = current()?.path
            isRange = event.shiftKey
        },
        /** After a press that became a drag, no click comes. */
        pressKey() {
            isRange = false
        },
        focus(path: string) {
            if (!isRange) anchor = path
        },
        /** Returns whether the click has only changed the selection. */
        click(event: MouseEvent, { path }: Row): boolean {
            const now = selected().length > 0 || !before ? selected() : [before]
            // The keyboard makes a click without a count, which opens the row.
            const isMouse = event.detail > 0
            const [isAdding, isRange] = [isMouse && holdsMod(event), isMouse && event.shiftKey]
            if (isRange) select(between(shown(), anchor ?? before ?? path, path))
            else if (isAdding) select(now.includes(path) ? now.filter((other) => other !== path) : [...now, path])
            else select([])
            return isRange || isAdding
        },
        /** What an action at this row is about. `path` is the one below the pointer, which can share its row. */
        actingOn: (row: Row, path = row.path) => (selected().length > 1 && selected().includes(row.path) ? outermost(selected()) : [path]),
    }
}
