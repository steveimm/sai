/** A file or a folder of an upload, with its path in the folder that gets it. A folder has no file. */
export interface Item {
    path: string
    file?: File
}

/** The files that a dialog has given. Those of a folder have their path in it, which starts with its name. */
export const itemsIn = (files: FileList | null): Item[] =>
    [...(files ?? [])].map((file) => ({ path: file.webkitRelativePath || file.name, file }))

/** What is new in the folder itself. */
export const namesOf = (items: Item[]) => [...new Set(items.map(({ path }) => path.split("/")[0]))]

/** What the user drops. The browser forgets it after the event, so this has to be called before anything waits. */
export const entriesIn = (data: DataTransfer | null): FileSystemEntry[] =>
    // A text or a link that is dropped with a file has no entry.
    [...(data?.items ?? [])].flatMap((item) => item.webkitGetAsEntry() ?? [])

/** The browser gives only some of what is in a folder at once, and nothing at the end. */
async function childrenOf(folder: FileSystemDirectoryEntry): Promise<FileSystemEntry[]> {
    const [reader, found] = [folder.createReader(), [] as FileSystemEntry[]]
    while (true) {
        const next = await new Promise<FileSystemEntry[]>((done, refuse) => reader.readEntries(done, refuse))
        if (next.length === 0) return found
        found.push(...next)
    }
}

/** All files and folders in what was dropped, each folder before what is in it. */
export async function itemsOf(entries: FileSystemEntry[], folder = ""): Promise<Item[]> {
    const items: Item[] = []
    for (const entry of entries) {
        const path = folder + entry.name
        try {
            if (entry.isDirectory) {
                const children = await childrenOf(entry as FileSystemDirectoryEntry)
                items.push({ path })
                for (const item of await itemsOf(children, `${path}/`)) items.push(item)
            } else items.push({ path, file: await new Promise<File>((done, refuse) => (entry as FileSystemFileEntry).file(done, refuse)) })
        } catch (error) {
            // The innermost one names its path.
            throw error instanceof DOMException ? new Error(`The browser cannot read ${path}.`) : error
        }
    }
    return items
}

/** The first names of some, in quotes. */
export function quoted(names: string[]): string {
    const listed = names.slice(0, 3).map((name) => `"${name}"`)
    if (names.length > 3) listed.push(`${names.length - 3} more`)
    return new Intl.ListFormat("en-GB").format(listed)
}
