import { isWithin, join, parentsOf } from "./paths.ts"
import type { Entry } from "./types/Entry.ts"

/** A name that the user types in its place: a new one in this folder, or another one for `path`. */
export interface Naming {
    folder: string
    isFolder: boolean
    path?: string
}

/** A file or a folder. Several folders share a row when each one has only the next one. Its path is that of the last one. */
export interface Row extends Entry {
    /** The one in whose list it is. */
    folder: string
    path: string
    depth: number
    isOpen: boolean
    isNamed: boolean
}

/** The paths of the folders that share a row, from the outermost one. */
export const partsOf = ({ folder, path }: Row) => [...parentsOf(path), path].filter((part) => !isWithin(folder, part))

/** Whether a file or a folder is in this row. */
export const isIn = (row: Row, path: string) => isWithin(row.path, path) && !isWithin(row.folder, path)

/** The row with the field for a name stays the same one when it joins or leaves others, so the field keeps what was typed. */
export const keyOf = (row: Row) => (row.isNamed ? "" : row.path)

/** The rows of the tree, from the lists of the folders that were read. */
export function rowsOf(entries: ReadonlyMap<string, Entry[]>, open: string[], naming?: Naming): Row[] {
    const [isOpen, found] = [new Set(open), [] as Row[]]
    const addNew = (folder: string, depth: number) => {
        if (!naming || naming.path || naming.folder !== folder) return
        const { isFolder } = naming
        found.push({ folder, path: "", name: "", depth, isFolder, isIgnored: false, isOpen: false, isNamed: true })
    }
    const add = (folder: string, depth: number, isIgnored: boolean) => {
        addNew(folder, depth)
        for (const entry of entries.get(folder) ?? []) {
            const path = join(folder, entry.name)
            const row = {
                ...entry,
                folder,
                path,
                depth,
                isIgnored: isIgnored || entry.isIgnored,
                isOpen: entry.isFolder && isOpen.has(path),
                isNamed: false,
            }
            row.isNamed = !!naming?.path && isIn(row, naming.path)
            found.push(row)
            // They get a row of their own as soon as there is something else in them.
            for (const part of partsOf(row).slice(0, -1)) addNew(part, depth + 1)
            if (row.isOpen) add(path, depth + 1, row.isIgnored)
        }
    }
    add("", 0, false)
    return found
}
