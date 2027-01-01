/** Paths are relative to the folder of the project, and whole ones for files outside of it. */
export type Tab =
    | { kind: "file"; path: string }
    | { kind: "diff"; path: string; staged: boolean }
    /** A file before and after a commit. */
    | { kind: "commit"; path: string; id: string }

/** Tabs that share one place in the middle. No tab object is in two groups, so what belongs to a tab can be found with it. */
export interface Group {
    id: number
    tabs: Tab[]
    selected: number
    /** The one of these that the next click on a file takes. */
    preview?: Tab
}

/** One or two groups. */
interface Part {
    groups: Group[]
    /** How much of it the first group takes, in percent. */
    share: number
}

/**
 * The middle has one or two parts, next to each other or one above the other. Each part is split at most once more, the other way.
 * A single part has a single group, which is the only one that can be empty.
 */
export interface Grid {
    isSideBySide: boolean
    parts: Part[]
    /** How much the first part takes, in percent. */
    share: number
    /** The group that the user has clicked or typed in last. */
    focused: number
}

/** How much the first one of two takes at first, in percent. */
export const HALF = 50

export const empty: Grid = { isSideBySide: true, parts: [partWith({ id: 1, tabs: [], selected: 0 })], share: HALF, focused: 1 }

export function partWith(...groups: Group[]): Part {
    return { groups, share: HALF }
}

export function isSame(one: Tab | undefined, other: Tab | undefined): boolean {
    const version = (tab: Tab | undefined) => (tab?.kind === "commit" ? tab.id : tab?.kind === "diff" && tab.staged)
    return one?.kind === other?.kind && one?.path === other?.path && version(one) === version(other)
}

export const indexIn = ({ tabs }: Group, tab: Tab) => tabs.findIndex((other) => isSame(tab, other))

export const groupsOf = ({ parts }: Grid): Group[] => parts.flatMap(({ groups }) => groups)
export const groupIn = (grid: Grid, id: number | undefined) => groupsOf(grid).find((group) => group.id === id)

/** Puts a tab next to the selected one and selects it, or the same one that is there already. It is no preview then. */
export function withTab(group: Group, tab: Tab): Group {
    const index = indexIn(group, tab)
    if (index >= 0) return { ...group, selected: index, preview: isSame(tab, group.preview) ? undefined : group.preview }
    const at = Math.min(group.selected + 1, group.tabs.length)
    return { ...group, tabs: group.tabs.toSpliced(at, 0, tab), selected: at }
}

/** After the selected tab, the next one is selected, or the one before it at the end. */
function withoutTab(group: Group, index: number): Group {
    const tabs = group.tabs.toSpliced(index, 1)
    const selected = index < group.selected ? group.selected - 1 : group.selected
    return {
        ...group,
        tabs,
        selected: Math.max(0, Math.min(selected, tabs.length - 1)),
        preview: isSame(group.tabs[index], group.preview) ? undefined : group.preview,
    }
}

export function withGroup(grid: Grid, group: Group): Grid {
    const replace = (other: Group) => (other.id === group.id ? group : other)
    return { ...grid, parts: grid.parts.map((part) => ({ ...part, groups: part.groups.map(replace) })) }
}

/** The others take the space of the group, and the one next to it gets the focus that it had. */
function withoutGroup(grid: Grid, id: number): Grid {
    const index = grid.parts.findIndex(({ groups }) => groups.some((group) => group.id === id))
    const rest = grid.parts[index].groups.filter((group) => group.id !== id)
    const parts = rest.length > 0 ? grid.parts.with(index, partWith(...rest)) : grid.parts.toSpliced(index, 1)
    const focused = grid.focused === id ? (rest[0] ?? parts[0].groups[0]).id : grid.focused
    const [{ groups, share }] = parts
    if (parts.length > 1 || groups.length === 1) return { ...grid, parts, focused }
    return { isSideBySide: !grid.isSideBySide, parts: groups.map((group) => partWith(group)), share, focused }
}

/** Removes a tab, and its group with the last one. */
export function closeIn(grid: Grid, id: number, tab: Tab): Grid {
    const group = groupIn(grid, id)
    const index = group ? indexIn(group, tab) : -1
    if (!group || index < 0) return grid
    const isLast = group.tabs.length === 1 && groupsOf(grid).length > 1
    return isLast ? withoutGroup(grid, id) : withGroup(grid, withoutTab(group, index))
}

type Stored<Value> = Partial<Value> | null | undefined

const isTab = (stored: Stored<Tab>) =>
    typeof stored?.path === "string" &&
    (stored.kind === "file" || stored.kind === "diff" || (stored.kind === "commit" && typeof stored.id === "string"))
const isGroup = (stored: Stored<Group>) =>
    Number.isInteger(stored?.id) &&
    Number.isInteger(stored?.selected) &&
    Array.isArray(stored?.tabs) &&
    stored.tabs.every(isTab) &&
    (stored.preview === undefined || isTab(stored.preview))
const isShare = (stored: unknown) => typeof stored === "number" && stored >= 0 && stored <= 100
const isPart = (stored: Stored<Part>) =>
    isShare(stored?.share) && Array.isArray(stored?.groups) && [1, 2].includes(stored.groups.length) && stored.groups.every(isGroup)

/** Whether what was stored is a grid as it is described above. */
export function isGrid(stored: Stored<Grid>): boolean {
    const { isSideBySide, parts, share, focused } = stored ?? {}
    if (typeof isSideBySide !== "boolean" || !isShare(share) || !Array.isArray(parts) || !parts.every(isPart)) return false
    const groups = parts.flatMap(({ groups }) => groups)
    const ids = new Set(groups.map(({ id }) => id))
    const fits = parts.length === 2 || (parts.length === 1 && groups.length === 1)
    const isFilled = groups.length === 1 || groups.every(({ tabs }) => tabs.length > 0)
    return fits && isFilled && ids.size === groups.length && ids.has(focused as number)
}
