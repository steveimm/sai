import { closeIn, type Grid, type Group, groupIn, HALF, indexIn, partWith, withGroup, withTab } from "./grid.ts"
import { arrange, focusTab, goTo, grid, newId, type Tab } from "./tabs.ts"

/** How much of a group counts as its edge. */
const EDGE = 0.25

export type Side = "left" | "right" | "top" | "bottom"

/** Where a tab goes: into a group, or into a new one on a side of it. */
export interface Destination {
    group: number
    side?: Side
}

/** What the user drags: a file from a list, or the tab of a group. */
export interface Dragged {
    tab: Tab
    from?: number
}

/** Undefined when there would be more than two parts, or more than two groups in one. */
function split(grid: Grid, { group: id, side }: Required<Destination>, group: Group): Grid | undefined {
    const isHorizontal = side === "left" || side === "right"
    const isFirst = side === "left" || side === "top"
    const inOrder = <Item>(old: Item, added: Item) => (isFirst ? [added, old] : [old, added])
    const index = grid.parts.findIndex(({ groups }) => groups.some((other) => other.id === id))
    const part = grid.parts[index]
    if (grid.parts.length === 1) {
        return { ...grid, isSideBySide: isHorizontal, parts: inOrder(part, partWith(group)), share: HALF }
    }
    if (isHorizontal === grid.isSideBySide || part.groups.length > 1) return undefined
    return { ...grid, parts: grid.parts.with(index, partWith(...inOrder(part.groups[0], group))) }
}

/** The groups after a drop, with the one that has the tab in focus. Undefined when the tab cannot go there or is there already. */
export function dropIn(grid: Grid, { tab, from }: Dragged, to: Destination, newId: number): Grid | undefined {
    const { group: id, side } = to
    const [source, target] = [groupIn(grid, from), groupIn(grid, id)]
    // It can have been closed since the user has pressed on it.
    const isGone = from !== undefined && !(source && indexIn(source, tab) >= 0)
    if (isGone || !target || (source === target && (!side || target.tabs.length === 1)) || (side && target.tabs.length === 0))
        return undefined

    const rest = source ? closeIn(grid, source.id, tab) : grid
    if (!side) return { ...withGroup(rest, withTab(target, tab)), focused: id }
    const next = split(rest, { group: id, side }, { id: newId, tabs: [tab], selected: 0 })
    return next && { ...next, focused: newId }
}

/** The sides whose edge has this point, the nearest one first. Both numbers go from 0 to 1, from the left and from the top. */
export function sidesAt(x: number, y: number): Side[] {
    const distances: [Side, number][] = [
        ["left", x],
        ["right", 1 - x],
        ["top", y],
        ["bottom", 1 - y],
    ]
    return distances
        .filter(([, distance]) => distance < EDGE)
        .sort(([, one], [, other]) => one - other)
        .map(([side]) => side)
}

export const canDrop = (dragged: Dragged, to: Destination) => dropIn(grid(), dragged, to, 0) !== undefined

/** Opens a file at the place where the user has dropped it, or moves a tab there, and goes to it. */
export function dropTab(dragged: Dragged, to: Destination) {
    const next = dropIn(grid(), dragged, to, newId())
    if (!next) return
    if (dragged.from === undefined) return goTo(dragged.tab, undefined, () => arrange(next))
    arrange(next)
    focusTab(dragged.tab)
}
