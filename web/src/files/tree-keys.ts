import type { ShowRow } from "../parts/rows.tsx"
import type { Row } from "./tree.ts"

/** The row of a tree in which something has happened. */
export function rowOf(event: Pick<Event, "target">, rows: Row[]): Row | undefined {
    const element = (event.target as Element).closest<HTMLElement>("[data-index]")
    return element ? rows[Number(element.dataset.index)] : undefined
}

interface Tree {
    rows: Row[]
    show: ShowRow
    /** Opens or closes a folder. */
    switchFolder: (row: Row) => void
    /** What other keys do with a row. */
    others?: (row: Row) => Record<string, () => void>
}

/** Does what a key means in a tree. The arrows up and down are those of `Rows`. */
export function pressIn({ rows, show, switchFolder, others }: Tree, event: KeyboardEvent) {
    if (event.ctrlKey || event.altKey || event.metaKey || event.shiftKey) return
    const row = rowOf(event, rows)
    const run = {
        Home: () => show(0, true),
        End: () => show(rows.length - 1, true),
        ...(row && {
            ArrowRight: () => {
                if (row.isOpen) show(Math.min(rows.indexOf(row) + 1, rows.length - 1), true)
                else if (row.isFolder) switchFolder(row)
            },
            ArrowLeft: () => {
                if (row.isOpen) switchFolder(row)
                else if (row.parent >= 0) show(row.parent, true)
            },
            ...others?.(row),
        }),
    }[event.key]
    if (!run) return
    event.preventDefault()
    run()
}
