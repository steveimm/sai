/** A folder that stays at the top of a tree while what is in it is on the screen. */
export interface Sticky {
    index: number
    /** How far it is from the top, in rows. It is less than its place when the end of the folder pushes it away. */
    y: number
}

/** The rows of the folders around a row, from the outermost one, and the row itself. `parentOf` returns -1 at the top of the tree. */
export function chainOf(index: number, parentOf: (index: number) => number): number[] {
    const chain: number[] = []
    for (let at = index; at >= 0; at = parentOf(at)) chain.unshift(at)
    return chain
}

/** The folders at the top when `top` rows are above the screen, at most `max`. `parentOf` returns undefined where there is no row. */
export function stickyAt(top: number, max: number, parentOf: (index: number) => number | undefined): Sticky[] {
    const chainAt = (index: number) => (parentOf(index) === undefined ? [] : chainOf(index, (at) => parentOf(at) ?? -1))
    const found: Sticky[] = []
    for (let place = 0; place < max; place++) {
        const covered = Math.floor(top) + place
        const index = chainAt(covered)[place]
        // It is still at its own place, or it has nothing below it.
        if (index === undefined || index >= top + place || (index === covered && parentOf(covered + 1) !== covered)) break
        const goesOn = chainAt(covered + 1)[place] === index
        found.push({ index, y: goesOn ? place : covered - top })
        if (!goesOn) break
    }
    return found
}
