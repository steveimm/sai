import { createEffect, createRoot, createSignal } from "solid-js"
import { storeItem } from "./remembered.ts"
import { project } from "./server.ts"
import { tabs } from "./tabs.ts"

const key = `large ${project()?.folder}`

function stored(): string[] {
    try {
        const paths = JSON.parse(sessionStorage.getItem(key) ?? "[]")
        return Array.isArray(paths) ? paths : []
    } catch {
        return []
    }
}

/** The large files that the user has asked for. This counts until they have no tab any more, also after a reload. */
const [allowed, setAllowed] = createSignal<ReadonlySet<string>>(new Set(stored()))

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
