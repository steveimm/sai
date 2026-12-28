import { createMemo, createResource, createRoot } from "solid-js"
import { around, showsView } from "../page/panes.ts"
import { git, isOffline, request } from "../server.ts"
import type { Changes } from "../types/Changes.ts"
import type { Git } from "../types/Git.ts"
import { marksOf } from "./marks.ts"

interface Loaded {
    changes?: Changes
    /** When the changes have arrived. */
    since?: number
    /** The state that the server had reported before. */
    git?: Git | null
    problem?: string
}

async function load(source: { git?: Git | null }, { value }: { value: Loaded | undefined }): Promise<Loaded> {
    if (value?.changes && value.git === source.git) return value
    try {
        const changes = await request<Changes>("GET", "/api/changes")
        return { changes, since: performance.now(), git: source.git }
    } catch (error) {
        // Without a connection, the last state stays.
        return isOffline(error) && value ? value : { problem: (error as Error).message }
    }
}

/** The changes of the project, for the list of them and all trees of files. They are asked for only while one of these is on screen. */
export const { loaded, marks } = createRoot(() => {
    const isShown = createMemo(() => showsView("changes") || showsView("files") || around() !== undefined)
    const [answer] = createResource(() => isShown() && git() !== undefined && { git: git() }, load)
    // Read from here, no view waits for the answer.
    const loaded = createMemo(() => answer.latest)
    const changes = createMemo(() => loaded()?.changes)
    return { loaded, marks: createMemo(() => marksOf(changes())) }
})
