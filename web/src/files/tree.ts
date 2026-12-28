import { folderOf, isWithin, join, nameIn, parentsOf } from "../paths.ts"
import type { Entry } from "../types/Entry.ts"

/** A name that the user types in its place: a new one in this folder, or another one for `path`. */
export interface Naming {
    folder: string
    isFolder: boolean
    path?: string
}

/** A file or a folder. Several folders share a row when each one has only the next one. Its path is that of the last one. */
export interface TreeItem {
    /** The one in whose list it is. */
    folder: string
    path: string
    /** All names of a shared row, such as `src/main`. */
    name: string
    depth: number
    isFolder: boolean
    isOpen: boolean
}

export interface Row extends TreeItem {
    /** The index of the row with its folder, or -1 at the top. */
    parent: number
    isIgnored: boolean
    isNamed: boolean
}

/** The paths of the folders that share a row, from the outermost one. */
export const partsOf = ({ folder, path }: TreeItem) => [...parentsOf(path), path].filter((part) => !isWithin(folder, part))

/** Whether a file or a folder is in this row. */
export const isIn = (row: TreeItem, path: string) => isWithin(row.path, path) && !isWithin(row.folder, path)

/** The row with the field for a name stays the same one when it joins or leaves others, so the field keeps what was typed. */
export const keyOf = (row: Row) => (row.isNamed ? "" : row.path)

/** The rows of the tree below a folder, from the lists of the folders that were read. */
export function rowsOf(entries: ReadonlyMap<string, Entry[]>, open: string[], naming?: Naming, top = ""): Row[] {
    const [isOpen, found] = [new Set(open), [] as Row[]]
    const addNew = (folder: string, depth: number, parent: number) => {
        if (!naming || naming.path || naming.folder !== folder) return
        const { isFolder } = naming
        found.push({ folder, path: "", name: "", depth, parent, isFolder, isIgnored: false, isOpen: false, isNamed: true })
    }
    const add = (folder: string, depth: number, parent: number, isIgnored: boolean) => {
        addNew(folder, depth, parent)
        for (const entry of entries.get(folder) ?? []) {
            const path = join(folder, entry.name)
            const row = {
                ...entry,
                folder,
                path,
                depth,
                parent,
                isIgnored: isIgnored || entry.isIgnored,
                isOpen: entry.isFolder && isOpen.has(path),
                isNamed: false,
            }
            row.isNamed = !!naming?.path && isIn(row, naming.path)
            const index = found.push(row) - 1
            // They get a row of their own as soon as there is something else in them.
            for (const part of partsOf(row).slice(0, -1)) addNew(part, depth + 1, index)
            if (row.isOpen) add(path, depth + 1, index, row.isIgnored)
        }
    }
    add(top, 0, -1, false)
    return found
}

/**
 * The rows of a tree with only these files. All folders are open but those in `closed` and those that share a row with one of them.
 * A file and a folder can have the same path, such as after one has taken the place of the other.
 */
export function rowsOfPaths(paths: string[], closed: string[]): TreeItem[] {
    /** What is in each folder. */
    const [folders, files] = [new Map<string, Set<string>>(), new Map<string, Set<string>>()]
    const put = (place: typeof files, path: string) => {
        const folder = folderOf(path)
        place.set(folder, (place.get(folder) ?? new Set()).add(nameIn(path)))
    }
    for (const path of paths) {
        put(files, path)
        for (const folder of parentsOf(path)) put(folders, folder)
    }

    const isClosed = new Set(closed)
    const add = (folder: string, depth: number): TreeItem[] => {
        const inner = sorted(folders.get(folder)).flatMap((first) => {
            let path = join(folder, first)
            while (!files.has(path) && folders.get(path)?.size === 1) path = join(path, sorted(folders.get(path))[0])
            const name = path.slice(folder ? folder.length + 1 : 0)
            const item = { folder, path, name, depth, isFolder: true, isOpen: true }
            item.isOpen = !partsOf(item).some((part) => isClosed.has(part))
            return item.isOpen ? [item, ...add(path, depth + 1)] : [item]
        })
        const own = sorted(files.get(folder)).map((name) => {
            return { folder, path: join(folder, name), name, depth, isFolder: false, isOpen: false }
        })
        return [...inner, ...own]
    }
    return add("", 0)
}

/** In the order in which the server lists a folder. */
function sorted(names: Iterable<string> = []): string[] {
    const compare = (one: string, other: string) => Number(one > other) - Number(one < other)
    return [...names].sort((one, other) => compare(one.toLowerCase(), other.toLowerCase()) || compare(one, other))
}
