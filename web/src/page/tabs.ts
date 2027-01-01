import { createMemo, createRoot, createSignal } from "solid-js"
import { recall, store } from "../remembered.ts"
import { closeIn, empty, type Grid, type Group, groupIn, groupsOf, isGrid, isSame, type Tab, withGroup, withTab } from "./grid.ts"
import { showMiddle } from "./panes.ts"

export { type Group, isSame, type Tab }

/** Where the editor goes in a file. The line and the column count from 1. */
export interface Place {
    line: number
    column?: number
    /** What it selects there. */
    length?: number
}

const [grid, setGrid] = createSignal(empty)
const [target, setTarget] = createSignal<{ tab: Tab; group: number; place?: Place; takesFocus: boolean }>()
const [step, setStep] = createSignal<{ by: 1 | -1; group: number }>()
let key = ""
/** A new group gets another number than all before it, because what was meant for one of them must not reach it. */
let lastId = empty.focused
export const newId = () => ++lastId

/** Comes before all others here. Each project has its own tabs, because several can have the same address one after the other. */
export function restoreTabs(folder: string) {
    key = `tabs ${folder}`
    setGrid(recall(key, empty, isGrid))
    lastId = Math.max(...groups().map(({ id }) => id))
}

/** Opens, closes and moves tabs and their groups. */
export function arrange(next: Grid) {
    setGrid(next)
    store(key, next)
}

export const groups = () => groupsOf(grid())

const isSameList = (one: Tab[], other: Tab[]) => one.length === other.length && one.every((tab, index) => tab === other[index])

/** Those of all groups. The same file can have several. */
export const tabs = createRoot(() => createMemo(() => groups().flatMap((group) => group.tabs), [], { equals: isSameList }))
/** Opens and closes files that are named without a group, and gets the keys of the page. */
export const focusedGroup = () => grid().focused
export const groupAt = (id: number): Group | undefined => groupIn(grid(), id)
export const selectedIn = (group: Group | undefined): Tab | undefined => group?.tabs[group.selected]
/** That of the focused group. It is a memo, because moving a border is no news for those who follow it. */
export const selectedTab = createRoot(() => createMemo(() => selectedIn(groupAt(focusedGroup()))))
export const isPreview = (tab: Tab, group = focusedGroup()) => isSame(tab, groupAt(group)?.preview)
export const hasTab = (tab: Tab, group = focusedGroup()) => groupAt(group)?.tabs.some((other) => isSame(tab, other)) ?? false

/**
 * `target` is the tab whose view goes to a place or gets the focus, and `step` how the selected diff has to move between its changes.
 * Both are new each time and only for the views of their group.
 */
export { grid, step, target }

let leave = () => {}

/** Sets what happens before the user leaves a place by anything but a click on a tab. */
export function beforeJump(run: () => void) {
    leave = run
}

export const goToChange = (by: 1 | -1) => setStep({ by, group: focusedGroup() })

export function focusGroup(id: number) {
    if (id !== focusedGroup() && groupAt(id)) arrange({ ...grid(), focused: id })
}

function changeGroup(id: number, next: (group: Group) => Partial<Group>) {
    const group = groupAt(id)
    if (group) arrange(withGroup(grid(), { ...group, ...next(group) }))
}

const indexOf = (tab: Tab, { tabs }: Group) => tabs.findIndex((other) => isSame(tab, other))

/** Opens a tab next to the selected one, or selects it when it is there already. */
export function openTab(tab: Tab) {
    changeGroup(focusedGroup(), (group) => withTab(group, { ...tab }))
}

/** Shows a file until the next one is shown like this, for a click in a list. All of them in a group take the same tab. */
export function previewTab(tab: Tab, place?: Place) {
    leave()
    const group = focusedGroup()
    if (place) setTarget({ tab, group, place, takesFocus: false })
    if (hasTab(tab)) return selectTab(tab)
    changeGroup(group, (now) => {
        const at = now.preview ? indexOf(now.preview, now) : -1
        const preview = { ...tab }
        const next = at < 0 ? withTab(now, preview) : { tabs: now.tabs.with(at, preview), selected: at }
        return { ...next, preview }
    })
}

/** Makes a normal tab of the preview. */
export function keepTab(tab: Tab, group = focusedGroup()) {
    if (isPreview(tab, group)) changeGroup(group, () => ({ preview: undefined }))
}

export function selectTab(tab: Tab, group = focusedGroup()) {
    if (hasTab(tab, group)) changeGroup(group, (now) => ({ selected: indexOf(tab, now) }))
}

/** Goes to the view of an open tab, which can be hidden. */
export function focusTab(tab: Tab, place?: Place, group = focusedGroup()) {
    showMiddle()
    focusGroup(group)
    selectTab(tab, group)
    setTarget({ tab, group, place, takesFocus: true })
}

/** Opens a tab, as the preview or to stay, and goes to its view. */
export function goTo(tab: Tab, place?: Place, open = openTab) {
    leave()
    open(tab)
    focusTab(tab, place)
}

/** Gives a tab another path and returns its new object. */
export function renameTab(tab: Tab, path: string): Tab {
    const renamed = { ...tab, path }
    const group = groups().find(({ tabs }) => tabs.includes(tab))
    if (group) {
        const isPreviewed = isSame(tab, group.preview)
        changeGroup(group.id, ({ tabs, preview }) => ({
            tabs: tabs.with(tabs.indexOf(tab), renamed),
            preview: isPreviewed ? renamed : preview,
        }))
    }
    return renamed
}

export function closeTab(tab: Tab, group = focusedGroup()) {
    const next = closeIn(grid(), group, tab)
    if (next !== grid()) arrange(next)
}

/** Closes tabs in all groups. */
export function closeTabs(isClosed: (tab: Tab) => boolean) {
    for (const { id, tabs } of groups()) for (const tab of tabs.filter(isClosed)) closeTab(tab, id)
}

/** Sets how much the first one of two parts takes, or the first group in one of them, in percent. */
export function setShare(share: number, part?: number) {
    const now = grid()
    if (part === undefined) arrange({ ...now, share })
    else arrange({ ...now, parts: now.parts.with(part, { ...now.parts[part], share }) })
}
