import { type Chunk, getChunks } from "@codemirror/merge"
import { getSearchQuery, SearchQuery, searchPanelOpen } from "@codemirror/search"
import { type EditorState, Facet } from "@codemirror/state"
import { type EditorView, ViewPlugin, type ViewUpdate } from "@codemirror/view"
import { textOf } from "./aligned-lines.ts"

/** The last one is above the others. */
const KINDS = ["added", "edited", "removed", "found", "warning", "error"] as const
const MIN_HEIGHT = 3

/** The search waits so long for the next key, in milliseconds, and never holds up the page for much longer than a step. */
const DELAY = 100
const STEP_TIME = 10
const STEP_LENGTH = 50_000
/** How far a match can go on behind the part of the text that is searched. */
const MARGIN = 1000
/** As in the package, which marks the same text elsewhere only up to this length. */
const MAX_SELECTED = 200

export interface Range {
    from: number
    to: number
}

/** The ranges of each kind, in the order of the text. Removed lines are above the line at their position. */
export type Marked = Partial<Record<(typeof KINDS)[number], readonly Range[]>>

/** What other parts mark, such as errors, which the editor does not know itself. */
export const marked = Facet.define<Marked>()

/** A comparison replaces the changes since the last commit. The errors and warnings belong to the new text. */
export function comparisonMarks(chunks: readonly Chunk[], side: "old" | "new" | "both", others: readonly Marked[]): Marked[] {
    const old = chunks.filter(({ fromA, toA }) => fromA < toA)
    if (side === "old") return [{ removed: old.map(({ fromA, endA }) => ({ from: fromA, to: endA })) }]

    const added = chunks.filter(({ fromB, toB }) => fromB < toB).map(({ fromB, endB }) => ({ from: fromB, to: endB }))
    const removed = side === "both" ? old.map(({ fromB }) => ({ from: fromB, to: fromB })) : []
    return [{ added, removed }, ...others.map(({ error, warning }) => ({ error, warning }))]
}

/** When selecting other occurrences, the first selection can be a pattern. */
export const pattern = Facet.define<SearchQuery | null>()

/** The active search, or the selected text when all selections have the same. */
function queryOf(state: EditorState): SearchQuery | undefined {
    const active = state.facet(pattern)[0] ?? (searchPanelOpen(state) ? getSearchQuery(state) : undefined)
    if (active) return active.valid ? active : undefined
    const { ranges, main } = state.selection
    if (main.empty || main.to - main.from > MAX_SELECTED) return
    const text = state.sliceDoc(main.from, main.to)
    const isSame = ({ from, to }: Range) => to - from === main.to - main.from && state.sliceDoc(from, to) === text
    if (ranges.every(isSame)) return new SearchQuery({ search: text, caseSensitive: true, literal: true })
}

/** Literal searches pause at intervals in the text. A pattern has no maximum width, so its cursor pauses between matches. */
export function* findIn(state: EditorState, query: SearchQuery, found: Range[]) {
    const { length } = state.doc
    const margin = Math.max(MARGIN, query.search.length)
    for (let start = 0; ; ) {
        const end = query.regexp ? Infinity : start + STEP_LENGTH
        const cursor = query.getCursor(state, start, Math.min(end + margin, length))
        for (let next = cursor.next(); !next.done && next.value.from < end; next = cursor.next()) {
            const { from, to } = next.value
            found.push({ from, to })
            if (found.length % 5000 === 0) yield
        }
        if (end >= length) return
        start = Math.max(end, found.at(-1)?.to ?? 0)
        yield
    }
}

/** The first range from `start` on that ends at this position or behind it. */
function indexAt(ranges: readonly Range[], position: number, start: number): number {
    let end = ranges.length
    while (start < end) {
        const middle = (start + end) >> 1
        if (ranges[middle].to < position) start = middle + 1
        else end = middle
    }
    return start
}

/** The selected match or the next one after the cursor, wrapping at the end. */
export function matchAt(matches: readonly Range[], selection: Range) {
    const index = indexAt(matches, selection.from, 0)
    const match = matches[index]
    if (!match) return 0
    return match.from < selection.from ? (index + 1) % matches.length : index
}

/** Shows on the scroll bar where the changes, the matches and the errors are. They are at the places to which the bar scrolls. */
class ScrollMarks {
    private readonly dom = document.createElementNS("http://www.w3.org/2000/svg", "svg")
    private readonly paths = KINDS.map((kind) => {
        const path = document.createElementNS("http://www.w3.org/2000/svg", "path")
        path.classList.add(kind)
        return path
    })
    private readonly observer = new ResizeObserver(() => this.redraw())
    private readonly view: EditorView
    /** What scrolls: the text itself, or both columns of a diff together. It is known when the view is in the page. */
    private scroller?: HTMLElement
    private chunks?: readonly Chunk[]
    private marked: readonly Marked[]
    private query?: SearchQuery
    private matches: Range[] = []
    private timer?: ReturnType<typeof setTimeout>
    /** The search panel uses the same matches for its count. */
    onMatches?: (matches: readonly Range[]) => void

    constructor(view: EditorView) {
        this.view = view
        this.chunks = getChunks(view.state)?.chunks
        this.marked = view.state.facet(marked)
        this.dom.classList.add("scroll-marks")
        this.dom.append(...this.paths)
        this.search(view.state)
        this.redraw()
    }

    update({ state, startState, docChanged, geometryChanged }: ViewUpdate) {
        this.search(state, docChanged || searchPanelOpen(state) !== searchPanelOpen(startState))
        const [chunks, others] = [getChunks(state)?.chunks, state.facet(marked)]
        if (chunks === this.chunks && others === this.marked && !geometryChanged) return
        this.chunks = chunks
        this.marked = others
        this.redraw()
    }

    destroy() {
        clearTimeout(this.timer)
        this.observer.disconnect()
        this.dom.remove()
    }

    /** Looks for the matches in small steps, because a text can have 10 MB. Until it is done, the last ones stay. */
    private search(state: EditorState, isChanged = false) {
        const query = queryOf(state)
        if (query ? !isChanged && this.query && query.eq(this.query) : !this.query) return
        this.query = query
        clearTimeout(this.timer)
        if (!query) {
            this.matches = []
            this.redraw()
            return
        }

        const found: Range[] = []
        const steps = findIn(state, query, found)
        const go = () => {
            const end = performance.now() + STEP_TIME
            while (performance.now() < end) {
                if (!steps.next().done) continue
                this.matches = found
                this.onMatches?.(found)
                this.redraw()
                return
            }
            this.timer = setTimeout(go)
        }
        this.timer = setTimeout(go, DELAY)
    }

    /** Only once for each frame, however often it is called. */
    private redraw() {
        this.view.requestMeasure({ key: this, read: () => this.read(), write: (paths) => this.write(paths) })
    }

    /** The shape of each kind. */
    private read(): string[] {
        this.scroller ??= this.view.dom.closest<HTMLElement>(".cm-mergeView") ?? this.view.scrollDOM
        const comparison = getChunks(this.view.state)
        const side = comparison?.side === "a" ? "old" : this.scroller === this.view.scrollDOM ? "both" : "new"
        const changes = comparison ? comparisonMarks(comparison.chunks, side, this.marked) : this.marked
        const all: Marked[] = [...changes, { found: this.matches }]
        return KINDS.map((kind) => all.map((ranges) => this.draw(ranges[kind] ?? [], kind === "removed" && side !== "old")).join(""))
    }

    /** Goes from mark to mark and not from range to range, so 100,000 matches take no longer than there are pixels. */
    private draw(ranges: readonly Range[], isAbove = false): string {
        const { view, scroller } = this
        if (!scroller || ranges.length === 0) return ""
        const { scrollHeight, clientHeight, scrollTop } = scroller
        const start = view.documentTop - scroller.getBoundingClientRect().top + scrollTop
        const scale = clientHeight / scrollHeight

        let path = ""
        let bottom = 0
        for (let index = 0; index < ranges.length && bottom < clientHeight; ) {
            const [first, last] = isAbove ? this.above(ranges[index]) : this.rowsOf(ranges[index])
            const top = Math.min(Math.max(bottom, Math.round((start + first) * scale)), clientHeight - MIN_HEIGHT)
            bottom = Math.max(top + MIN_HEIGHT, Math.round((start + last) * scale))
            path += `M0 ${top}h1V${bottom}h-1z`
            index = indexAt(ranges, this.positionAt(bottom / scale - start), index + 1)
        }
        return path
    }

    private above({ from }: Range): [number, number] {
        const { length } = this.view.state.doc
        const block = this.view.lineBlockAt(Math.min(from, length))
        return from > length ? [block.bottom, block.bottom] : [block.top, textOf(block).top]
    }

    private rowsOf({ from, to }: Range): [number, number] {
        return [this.rowAt(from)[0], this.rowAt(to)[1]]
    }

    /** Where the row with this position starts and ends. In a wrapped line it is an estimate, because the line can be off the screen. */
    private rowAt(position: number): [number, number] {
        const { view } = this
        const text = textOf(view.lineBlockAt(Math.min(position, view.state.doc.length)))
        const rows = Math.max(1, Math.round(text.height / view.defaultLineHeight))
        const row = Math.floor((Math.max(0, position - text.from) / Math.max(1, text.length)) * rows)
        const height = text.height / rows
        const top = text.top + Math.min(row, rows - 1) * height
        return [top, top + height]
    }

    private positionAt(height: number): number {
        const text = textOf(this.view.lineBlockAtHeight(height))
        const share = Math.max(0, Math.min(1, (height - text.top) / text.height))
        return text.from + Math.floor(share * text.length)
    }

    private write(paths: string[]) {
        const { scroller } = this
        if (scroller && !this.dom.parentNode) {
            scroller.nextElementSibling?.prepend(this.dom)
            this.observer.observe(scroller)
        }
        for (const [index, path] of paths.entries()) this.paths[index].setAttribute("d", path)
    }
}

export const scrollMarks = ViewPlugin.fromClass(ScrollMarks)
