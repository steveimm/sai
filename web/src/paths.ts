/** The last part of a path. */
export const nameIn = (path: string) => path.slice(path.lastIndexOf("/") + 1)

/** The folder of a path, which is empty for that of the project. The top of the disk is `/`, which is in no folder. */
export function folderOf(path: string): string {
    const end = path.lastIndexOf("/")
    return end === 0 && path !== "/" ? "/" : path.slice(0, Math.max(0, end))
}

/** All folders above a path, from the outermost one. */
export function parentsOf(path: string): string[] {
    const folder = folderOf(path)
    return folder ? [...parentsOf(folder), folder] : []
}

export const join = (folder: string, name: string) => (folder && folder !== "/" ? `${folder}/${name}` : folder + name)

/** Whether a file is outside of the project, such as one of a library. It has its whole path. */
export const isOutside = (path: string) => path.startsWith("/")

/** Whether a path is this file or folder, or something in it. */
export const isWithin = (path: string, parent: string) => path === parent || path.startsWith(`${parent}/`)
