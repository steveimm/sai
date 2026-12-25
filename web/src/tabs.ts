import { createSignal } from "solid-js"
import { remembered } from "./remembered.ts"

/** Paths are relative to the folder of the project. */
export type Tab = { kind: "file"; path: string } | { kind: "diff"; path: string; staged: boolean }

interface Open {
    tabs: Tab[]
    selected: number
}

const isTab = (stored: Partial<Tab> | null) => typeof stored?.path === "string" && (stored.kind === "file" || stored.kind === "diff")
const isOpen = (stored: Partial<Open> | null) =>
    Number.isInteger(stored?.selected) && Array.isArray(stored?.tabs) && stored.tabs.every(isTab)

const none: Open = { tabs: [], selected: 0 }
let [open, setOpen] = createSignal(none) as ReturnType<typeof remembered<Open>>
const [target, setTarget] = createSignal<{ tab: Tab; line: number }>()
const [step, setStep] = createSignal<{ by: 1 | -1 }>()

/** Comes before all others here. Each project has its own tabs, because several can have the same address one after the other. */
export function restoreTabs(folder: string) {
    ;[open, setOpen] = remembered(`tabs ${folder}`, none, isOpen)
}

export const tabs = () => open().tabs
export const selectedTab = (): Tab | undefined => tabs()[open().selected]

/** The line that was asked for last. It is new each time, also when the line is the same. */
/** The selected diff goes to its next change, or to the one before. It is new each time too. */
export { step, target }

export const goToChange = (by: 1 | -1) => setStep({ by })

export function isSame(one: Tab | undefined, other: Tab | undefined): boolean {
    const staged = (tab: Tab | undefined) => tab?.kind === "diff" && tab.staged
    return one?.kind === other?.kind && one?.path === other?.path && staged(one) === staged(other)
}

const indexOf = (tab: Tab) => tabs().findIndex((other) => isSame(tab, other))

/** Opens a tab next to the selected one, or selects it when it is there already. */
export function openTab(tab: Tab, line?: number) {
    if (indexOf(tab) < 0) {
        const at = Math.min(open().selected + 1, tabs().length)
        setOpen({ tabs: tabs().toSpliced(at, 0, tab), selected: at })
    } else {
        selectTab(tab)
    }
    if (line !== undefined) setTarget({ tab, line })
}

export function selectTab(tab: Tab) {
    const index = indexOf(tab)
    if (index >= 0) setOpen({ tabs: tabs(), selected: index })
}

/** After the selected tab, the next one is selected, or the one before it at the end. */
export function closeTab(tab: Tab) {
    const index = indexOf(tab)
    if (index < 0) return
    const rest = tabs().toSpliced(index, 1)
    const selected = index < open().selected ? open().selected - 1 : open().selected
    setOpen({ tabs: rest, selected: Math.max(0, Math.min(selected, rest.length - 1)) })
}
