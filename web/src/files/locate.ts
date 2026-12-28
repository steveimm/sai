import { project, request } from "../server.ts"
import type { Links } from "../types/Links.ts"

/** Whether a path starts at a place on the disk, and not in the project. */
export const isOnDisk = (path: string) => /^(\/|~\/|\.\.\/)/.test(path)

/**
 * The path of the page for a place on the disk that is about to be opened, by which it has only one document.
 * It can lead to a file of the project, and through a link. A path of the project must not come here, because a folder there can be named `~`.
 */
export async function locate(place: string): Promise<string> {
    const input = { texts: [place], folder: project()?.folder ?? "" } satisfies Links
    const [path] = await request<string[]>("POST", "/api/paths", input, { isAnywhere: true })
    return path
}
