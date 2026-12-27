/** The last part of a path. */
export const nameIn = (path: string) => path.slice(path.lastIndexOf("/") + 1)

/** The folder of a path, which is empty for that of the project. */
export const folderOf = (path: string) => path.slice(0, Math.max(0, path.lastIndexOf("/")))

/** All folders above a path in the project, from the outermost one. */
export function parentsOf(path: string): string[] {
    const folder = folderOf(path)
    return folder ? [...parentsOf(folder), folder] : []
}

export const join = (folder: string, name: string) => (folder ? `${folder}/${name}` : name)

/** Whether a file is outside of the project, such as one of a library. It has its whole path and can only be read. */
export const isOutside = (path: string) => path.startsWith("/")

/** Whether a path is this file or folder, or something in it. */
export const isWithin = (path: string, parent: string) => path === parent || path.startsWith(`${parent}/`)
