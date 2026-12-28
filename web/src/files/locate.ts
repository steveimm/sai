import { project, request } from "../server.ts"
import type { Links } from "../types/Links.ts"

/** Whether a path starts at a place on the disk, and not in the project. */
export const isOnDisk = (path: string) => /^(\/|~\/|\.\.\/)/.test(path)

/**
 * The path of the page for each file that is about to be opened, by which it has only one document.
 * A path from outside can lead to a file of the project, and through a link.
 */
export async function locate(paths: string[]): Promise<string[]> {
    if (!paths.some(isOnDisk)) return paths
    const input = { texts: paths, folder: project()?.folder ?? "" } satisfies Links
    return request<string[]>("POST", "/api/paths", input, { isAnywhere: true })
}
