import { partsOf, type TreeItem } from "../files/tree.ts"
import { parentsOf } from "../paths.ts"
import type { Change } from "../types/Change.ts"

/** From the one that counts least in a folder. */
const COLORS = ["green", "yellow", "red"] as const
type Color = (typeof COLORS)[number]

/** The letters of VS Code. */
export const LETTERS: Record<string, { name: string; color: Color }> = {
    M: { name: "Modified", color: "yellow" },
    T: { name: "Another type of file", color: "yellow" },
    R: { name: "Renamed", color: "green" },
    C: { name: "Copied", color: "green" },
    A: { name: "Added", color: "green" },
    U: { name: "Untracked", color: "green" },
    D: { name: "Deleted", color: "red" },
    "!": { name: "Conflict", color: "red" },
}

export interface Marks {
    /** The letter at each path. */
    letters: ReadonlyMap<string, string>
    /** The color of each folder with a changed file in it. */
    folders: ReadonlyMap<string, Color>
}

/** What the tree of files shows of the changes. A later change of a staged file counts more than the staged one. */
export function marksOf({ staged, changed }: { staged: Change[]; changed: Change[] } = { staged: [], changed: [] }): Marks {
    const letters = new Map([...staged, ...changed].map(({ path, letter }) => [path, letter]))
    const folders = new Map<string, Color>()
    for (const [path, letter] of letters) {
        const color = LETTERS[letter]?.color
        // As in VS Code, a color leads to a file in the tree, and a deleted one is not there.
        if (!color || letter === "D") continue
        for (const folder of parentsOf(path)) {
            const known = folders.get(folder)
            if (!known || COLORS.indexOf(color) > COLORS.indexOf(known)) folders.set(folder, color)
        }
    }
    return { letters, folders }
}

/** The mark of a row. A folder has a letter when it is a repository of its own or a link, and not when it has replaced a deleted file. */
export function markOf(item: TreeItem, { letters, folders }: Marks): { letter?: string; color?: Color } {
    const own = item.isFolder ? partsOf(item).map((path) => letters.get(path)) : [letters.get(item.path)]
    const letter = own.find((letter) => letter && !(item.isFolder && letter === "D"))
    return { letter, color: letter ? LETTERS[letter]?.color : item.isFolder ? folders.get(item.path) : undefined }
}
