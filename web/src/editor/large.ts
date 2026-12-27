import { createEffect, createRoot, createSignal } from "solid-js"
import { tabs } from "../page/tabs.ts"
import { isPaths, storedItem, storeItem } from "../remembered.ts"
import { project } from "../server.ts"

const key = `large ${project()?.folder}`

const before = storedItem("sessionStorage", key)

/** The large files that the user has asked for. This counts until they have no tab any more, also after a reload. */
const [allowed, setAllowed] = createSignal<ReadonlySet<string>>(new Set(isPaths(before) ? before : []))

export const isAllowed = (path: string) => allowed().has(path)

function keep(paths: Set<string>) {
    setAllowed(paths)
    storeItem("sessionStorage", key, JSON.stringify([...paths]))
}

export const allow = (path: string) => keep(new Set(allowed()).add(path))

createRoot(() =>
    createEffect(() => {
        const open = new Set(tabs().map((tab) => tab.path))
        const left = allowed().intersection(open)
        if (left.size < allowed().size) keep(left)
    }),
)
