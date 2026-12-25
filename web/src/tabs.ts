import { createSignal } from "solid-js"
import { remembered } from "./remembered.ts"

/** Paths are relative to the folder of the project. */
export type Tab = { kind: "file"; path: string } | { kind: "diff"; path: string; staged: boolean }

interface Open {
    tabs: Tab[]
    selected: number
    /** The one of these that the next click on a file takes. */
    preview?: Tab
}

const isTab = (stored: Partial<Tab> | null) => typeof stored?.path === "string" && (stored.kind === "file" || stored.kind === "diff")
const isOpen = (stored: Partial<Open> | null) =>
    Number.isInteger(stored?.selected) &&
    Array.isArray(stored?.tabs) &&
    stored.tabs.every(isTab) &&
    (stored.preview === undefined || isTab(stored.preview))

const none: Open = { tabs: [], selected: 0 }
let [open, setOpen] = createSignal(none) as ReturnType<typeof remembered<Open>>
const [target, setTarget] = createSignal<{ tab: Tab; line?: number }>()
const [step, setStep] = createSignal<{ by: 1 | -1 }>()

/** Comes before all others here. Each project has its own tabs, because several can have the same address one after the other. */
export function restoreTabs(folder: string) {
    ;[open, setOpen] = remembered(`tabs ${folder}`, none, isOpen)
}

export const tabs = () => open().tabs
export const selectedTab = (): Tab | undefined => tabs()[open().selected]
export const isPreview = (tab: Tab) => isSame(tab, open().preview)

/**
 * The tab whose view gets the focus, at a line when one was asked for, and how the selected diff has to move between its changes.
 * Both are new each time.
 */
export { step, target }

export const goToChange = (by: 1 | -1) => setStep({ by })

export function isSame(one: Tab | undefined, other: Tab | undefined): boolean {
    const staged = (tab: Tab | undefined) => tab?.kind === "diff" && tab.staged
    return one?.kind === other?.kind && one?.path === other?.path && staged(one) === staged(other)
}

const indexOf = (tab: Tab) => tabs().findIndex((other) => isSame(tab, other))

const change = (next: Partial<Open>) => setOpen({ ...open(), ...next })

/** Opens a tab next to the selected one, or selects it when it is there already. */
export function openTab(tab: Tab, line?: number) {
    if (indexOf(tab) < 0) {
        const at = Math.min(open().selected + 1, tabs().length)
        change({ tabs: tabs().toSpliced(at, 0, tab), selected: at })
    } else {
        selectTab(tab)
        keepTab(tab)
    }
    if (line !== undefined) setTarget({ tab, line })
}

/** Shows a file until the next one is shown like this, for a click in a list. All of them take the same tab. */
export function previewTab(tab: Tab) {
    if (indexOf(tab) >= 0) return selectTab(tab)
    const { preview } = open()
    const at = preview ? indexOf(preview) : -1
    if (at < 0) openTab(tab)
    else change({ tabs: tabs().with(at, tab), selected: at })
    change({ preview: tab })
}

/** Makes a normal tab of the preview. */
export function keepTab(tab: Tab) {
    if (isPreview(tab)) change({ preview: undefined })
}

export function selectTab(tab: Tab) {
    const index = indexOf(tab)
    if (index >= 0) change({ selected: index })
}

export function focusTab(tab: Tab) {
    selectTab(tab)
    setTarget({ tab })
}

/** Does nothing when the new path has a tab already. */
export function renameTab(tab: Tab, path: string) {
    const [index, renamed] = [indexOf(tab), { ...tab, path }]
    if (index < 0 || indexOf(renamed) >= 0) return
    change({ tabs: tabs().with(index, renamed), preview: isPreview(tab) ? renamed : open().preview })
}

/** After the selected tab, the next one is selected, or the one before it at the end. */
export function closeTab(tab: Tab) {
    const index = indexOf(tab)
    if (index < 0) return
    keepTab(tab)
    const rest = tabs().toSpliced(index, 1)
    const selected = index < open().selected ? open().selected - 1 : open().selected
    change({ tabs: rest, selected: Math.max(0, Math.min(selected, rest.length - 1)) })
}
