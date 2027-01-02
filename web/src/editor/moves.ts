import { batch } from "solid-js"
import { closeTabs, renameTab, tabs } from "../page/tabs.ts"
import { isWithin, join, nameIn } from "../paths.ts"
import { request } from "../server.ts"
import type { Move } from "../types/Move.ts"
import type { Moved } from "../types/Moved.ts"
import type { Rename } from "../types/Rename.ts"
import { documentAt, documentOf, documents } from "./documents.ts"
import { movePlace } from "./places.ts"
import { isEditable, unsaved } from "./unsaved.ts"

/** Follows a file or a folder to its new name. What has a tab there already stays behind, because both can have unsaved text. */
export function moveDocuments(from: string, to: string) {
    const isTaken = (path: string) => unsaved().has(path) || tabs().some((tab) => tab.path === path && isEditable(tab))
    batch(() => {
        const moved = tabs().filter((tab) => isEditable(tab) && isWithin(tab.path, from))
        for (const path of new Set(moved.map((tab) => tab.path))) {
            const target = to + path.slice(from.length)
            if (isTaken(target)) continue
            // A draft that nobody has looked at since the page was loaded is opened for this.
            if (unsaved().has(path)) documentAt(path)
            documentOf(path)?.rename(target)
            // The file and its diff can both have a tab, and each group its own ones.
            for (const tab of moved.filter((tab) => tab.path === path)) movePlace(tab, renameTab(tab, target))
        }
    })
}

/**
 * Does something with files while nothing reads or saves them. Otherwise a save that arrives late would create a file at its old path again,
 * and the text would be there and not in the file that was moved.
 */
async function whileStill<Result>(paths: string[], work: () => Promise<Result>): Promise<Result> {
    const { promise: isDone, resolve: end } = Promise.withResolvers<void>()
    const held = documents().filter((document) => paths.some((path) => isWithin(document.path(), path)))
    await Promise.all(
        held.map((document) => {
            const { promise: isHeld, resolve: start } = Promise.withResolvers<void>()
            document.inOrder(() => {
                start()
                return isDone
            })
            return isHeld
        }),
    )
    return work().finally(end)
}

/** Gives a file or a folder another name on disk, and then its tabs and texts. */
export const renameFile = (from: string, to: string) =>
    whileStill([from, to], async () => {
        await request("POST", "/api/files/rename", { from, to } satisfies Rename)
        moveDocuments(from, to)
    })

/** Moves files and folders on disk, and then their tabs and texts. When something would be replaced, it only says so. */
export const moveFiles = (move: Move) =>
    whileStill([...move.from, ...move.from.map((path) => join(move.to, nameIn(path)))], async () => {
        const moved = await request<Moved>("POST", "/api/files/move", { ...move })
        for (const { from, to } of moved.moved) {
            // The tab of a file that was replaced would keep that of the new one from its path.
            const isMoved = tabs().some((tab) => isEditable(tab) && isWithin(tab.path, from))
            if (isMoved) closeTabs((tab) => isEditable(tab) && tab.path === to && !unsaved().has(to))
            moveDocuments(from, to)
        }
        return moved
    })
