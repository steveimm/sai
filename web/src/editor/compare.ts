import { Change, type Chunk, diff, presentableDiff } from "@codemirror/merge"
import { ChangeSet, type ChangeSpec, Text } from "@codemirror/state"

/** For the lines of a text whose parts were moved around, in milliseconds. After this time, the result has less detail. */
const TIMEOUT = 500
/** The same for the characters of changed lines, where a time would give another result on each computer. */
const SCAN_LIMIT = 500
/** The algorithm never cuts between two characters of UTF-16 that are one. So those that begin or end such a pair stand for no line. */
const PAIRS = { from: 0xd800, count: 0x800 }
const MAX_IDS = 0x10000 - PAIRS.count - 2
/** A text that only follows another one needs no detail. With more characters than these, finding it could hold up the page. */
const MAX_DETAILED = 5_000_000

interface Lines {
    /** With their line ends. */
    texts: string[]
    /** Where each one starts, and the end of the last one. */
    starts: number[]
}

function read(text: string): Lines {
    const texts = text.split(/(?<=\n)/)
    const starts = [0]
    for (const line of texts) starts.push(starts[starts.length - 1] + line.length)
    return { texts, starts }
}

/** The lines that both sides have exactly once, as many as are in the same order, as in `git diff --patience`. */
function uniquePairs(a: string[], b: string[]): [number, number][] {
    const [inA, inB] = [a, b].map((lines) => {
        const places = new Map<string, number>()
        for (const [index, line] of lines.entries()) places.set(line, places.has(line) ? -1 : index)
        return places
    })
    /** For each length, the end of the row of pairs that leaves most room behind it. */
    const ends: { pair: [number, number]; before?: (typeof ends)[number] }[] = []
    for (const [line, index] of inA) {
        const other = inB.get(line) ?? -1
        if (index < 0 || other < 0) continue
        let [from, to] = [0, ends.length]
        while (from < to) {
            const middle = (from + to) >> 1
            if (ends[middle].pair[1] < other) from = middle + 1
            else to = middle
        }
        ends[from] = { pair: [index, other], before: ends[from - 1] }
    }
    const found: [number, number][] = []
    for (let end = ends.at(-1); end; end = end.before) found.push(end.pair)
    return found.reverse()
}

/** The numbers of the lines that are the same on both sides, in order. Between unique lines, little is left to compare. */
function pairs(a: string[], b: string[]): [number, number][] {
    const end = performance.now() + TIMEOUT
    const found: [number, number][] = []
    let [nextA, nextB] = [0, 0]
    for (const [lineA, lineB] of [...uniquePairs(a, b), [a.length, b.length]]) {
        if (lineA > nextA && lineB > nextB) {
            const between = commonPairs(a.slice(nextA, lineA), b.slice(nextB, lineB), Math.max(1, end - performance.now()))
            for (const [one, other] of between) found.push([one + nextA, other + nextB])
        }
        if (lineA < a.length) found.push([lineA, lineB])
        ;[nextA, nextB] = [lineA + 1, lineB + 1]
    }
    return found
}

/** The same with the algorithm of CodeMirror, which finds fewer after the time is over. */
function commonPairs(a: string[], b: string[], timeout: number): [number, number][] {
    const known = new Set(a)
    const ids = new Map([...new Set(b)].filter((line) => known.has(line)).map((line, index) => [line, 2 + (index % MAX_IDS)]))
    // Lines without a partner are one character for all that follow each other. So a text that has changed everywhere takes no time.
    const [first, second] = [a, b].map((lines, none) => {
        const indexes: number[] = []
        let text = ""
        let last = -1
        for (const [index, line] of lines.entries()) {
            const id = ids.get(line) ?? none
            if (id !== none || last !== none) {
                indexes.push(index)
                text += String.fromCharCode(id < PAIRS.from ? id : id + PAIRS.count)
            }
            last = id
        }
        return { indexes, text }
    })

    const found: [number, number][] = []
    let [nextA, nextB] = [0, 0]
    const end = new Change(first.text.length, first.text.length, second.text.length, second.text.length)
    for (const { fromA, toA, toB } of [...diff(first.text, second.text, { timeout }), end]) {
        for (; nextA < fromA; nextA++, nextB++) {
            const [lineA, lineB] = [first.indexes[nextA], second.indexes[nextB]]
            // With very many lines, different ones have the same character.
            if (a[lineA] === b[lineB]) found.push([lineA, lineB])
        }
        ;[nextA, nextB] = [toA, toB]
    }
    return found
}

/** How many characters are the same from the start of both texts to the start of a line, and from there on at the end. */
function sameEnds(a: string, b: string): [number, number] {
    const max = Math.min(a.length, b.length)
    let start = 0
    while (start < max && a.charCodeAt(start) === b.charCodeAt(start)) start++
    if (start === a.length && start === b.length) return [start, 0]
    start = a.slice(0, start).lastIndexOf("\n") + 1

    let end = 0
    while (end < max - start && a.charCodeAt(a.length - 1 - end) === b.charCodeAt(b.length - 1 - end)) end++
    const line = a.indexOf("\n", a.length - end)
    return [start, line < 0 || end === 0 ? 0 : a.length - line - 1]
}

/**
 * Finds the changed lines, and in them the changed characters.
 * The algorithm of CodeMirror compares only characters, so a few changes in a long text would be one that covers everything.
 */
export function compare(before: string, after: string, max = Number.POSITIVE_INFINITY): Change[] {
    // Most of the time, a few lines of a file have changed, such as with each key that the user presses.
    const [start, end] = sameEnds(before, after)
    const [endA, endB] = [before.length - end, after.length - end]
    if (endA + endB - 2 * start > max) return [new Change(start, endA, start, endB)]
    const changes = compareLines(before.slice(start, endA), after.slice(start, endB))
    const inTexts = changes.map(({ fromA, toA, fromB, toB }) => new Change(fromA + start, toA + start, fromB + start, toB + start))
    return leaveEmptyLines(inTexts, before, after)
}

/** For the package, which uses its own algorithm otherwise. */
export const diffConfig = { override: compare }

/**
 * Moves each insertion and deletion down until it does not start at an empty line that follows it too.
 * It is still the same one. But an empty line starts and ends at the same place, so the package would not see that it is new or gone.
 */
function leaveEmptyLines(changes: Change[], before: string, after: string): Change[] {
    const isEmptyLine = (text: string, at: number) => text[at] === "\n" && (at === 0 || text[at - 1] === "\n")
    const moved: Change[] = []
    for (let change of changes.toReversed()) {
        let isDone = false
        while (!isDone) {
            const { fromA, toA, fromB, toB } = change
            const next = moved.at(-1)
            if (next && next.fromA === toA && next.fromB === toB) {
                moved.pop()
                change = new Change(fromA, next.toA, fromB, next.toB)
            } else if (
                (fromA === toA || fromB === toB) &&
                isEmptyLine(before, fromA) &&
                isEmptyLine(after, fromB) &&
                before[toA] === "\n" &&
                after[toB] === "\n"
            ) {
                change = new Change(fromA + 1, toA + 1, fromB + 1, toB + 1)
            } else {
                isDone = true
            }
        }
        moved.push(change)
    }
    return moved.reverse()
}

/** Takes back a change. Its lines keep their bytes, and only a string would be split at each carriage return. */
export function takeBack({ fromA, toA, fromB, toB }: Chunk, original: Text, now: Text): ChangeSpec {
    const lines = original.slice(fromA, Math.max(fromA, toA - 1))
    // A chunk ends behind the line break of its last line, also when that is the last one of the text and has none.
    const insert = fromA !== toA && toB <= now.length ? lines.append(Text.of(["", ""])) : lines
    return { from: fromB, to: Math.min(now.length, toB), insert }
}

function compareLines(before: string, after: string): Change[] {
    const [a, b] = [read(before), read(after)]
    const changes: Change[] = []
    let [nextA, nextB] = [0, 0]
    for (const [lineA, lineB] of [...pairs(a.texts, b.texts), [a.texts.length, b.texts.length]]) {
        if (lineA > nextA || lineB > nextB) {
            const [startA, startB] = [a.starts[nextA], b.starts[nextB]]
            const [textA, textB] = [before.slice(startA, a.starts[lineA]), after.slice(startB, b.starts[lineB])]
            for (const { fromA, toA, fromB, toB } of presentableDiff(textA, textB, { scanLimit: SCAN_LIMIT })) {
                changes.push(new Change(fromA + startA, toA + startA, fromB + startB, toB + startB))
            }
        }
        ;[nextA, nextB] = [lineA + 1, lineB + 1]
    }
    return changes
}

/** Replaces only what differs, so cursors and what is on screen stay at their place. */
export function changesTo(before: Text, after: Text): ChangeSet {
    const changes = compare(before.toString(), after.toString(), MAX_DETAILED)
    const replace = changes.map(({ fromA, toA, fromB, toB }) => ({ from: fromA, to: toA, insert: after.slice(fromB, toB) }))
    return ChangeSet.of(replace, before.length)
}
