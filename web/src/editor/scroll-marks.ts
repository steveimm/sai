import { type Chunk, getChunks } from "@codemirror/merge"
import { getSearchQuery, SearchQuery, searchPanelOpen } from "@codemirror/search"
import type { EditorState } from "@codemirror/state"
import { type BlockInfo, BlockType, type EditorView, ViewPlugin, type ViewUpdate } from "@codemirror/view"

/** From the left to the right, so that a changed line with a match shows both. */
const KINDS = ["removed", "found", "added"] as const
const LANE = 4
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

/** The search of the panel, and the selected text. With several cursors, it counts when all have the same. */
function queriesOf(state: EditorState): SearchQuery[] {
    const query = getSearchQuery(state)
    const queries = searchPanelOpen(state) && query.valid ? [query] : []
    const { ranges, main } = state.selection
    if (main.empty || main.to - main.from > MAX_SELECTED) return queries
    const text = state.sliceDoc(main.from, main.to)
    const isSame = ({ from, to }: Range) => to - from === main.to - main.from && state.sliceDoc(from, to) === text
    return ranges.every(isSame) ? [...queries, new SearchQuery({ search: text, caseSensitive: true, literal: true })] : queries
}

/** Finds the matches that start in the next part of the text. Returns where the one after it starts. */
export function findIn(state: EditorState, query: SearchQuery, start: number, found: Range[]): number {
    const end = start + STEP_LENGTH
    const cursor = query.getCursor(state, start, Math.min(end + MARGIN, state.doc.length))
    let last = start
    for (let next = cursor.next(); !next.done && next.value.from < end; next = cursor.next()) {
        const { from, to } = next.value
        if (from < to) found.push({ from, to })
        last = to
    }
    return Math.max(end, last)
}

/** The first range from `start` on that ends at this position or behind it. */
function indexAt(ranges: Range[], position: number, start: number): number {
    let end = ranges.length
    while (start < end) {
        const middle = (start + end) >> 1
        if (ranges[middle].to < position) start = middle + 1
        else end = middle
    }
    return start
}

/** What stands above a line, such as deleted lines, belongs to its block too. */
const textOf = (block: BlockInfo) =>
    (Array.isArray(block.type) ? block.type.find(({ type }) => type === BlockType.Text) : undefined) ?? block

/** Shows on the scroll bar where the changes and the matches are. They are at the places to which the bar scrolls. */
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
    private queries: SearchQuery[] = []
    private matches: Range[][] = []
    private timer?: ReturnType<typeof setTimeout>

    constructor(view: EditorView) {
        this.view = view
        this.chunks = getChunks(view.state)?.chunks
        this.dom.classList.add("scroll-marks")
        this.dom.setAttribute("aria-hidden", "true")
        this.dom.append(...this.paths)
        this.search(view.state)
        this.redraw()
    }

    update({ state, docChanged, geometryChanged }: ViewUpdate) {
        this.search(state, docChanged)
        const chunks = getChunks(state)?.chunks
        if (chunks === this.chunks && !(geometryChanged && (chunks?.length || this.matches.length))) return
        this.chunks = chunks
        this.redraw()
    }

    destroy() {
        clearTimeout(this.timer)
        this.observer.disconnect()
        this.dom.remove()
    }

    /** Looks for the matches in small steps, because a text can have 10 MB. Until it is done, the last ones stay. */
    private search(state: EditorState, isChanged = false) {
        const queries = queriesOf(state)
        const isSame = queries.length === this.queries.length && queries.every((query, index) => query.eq(this.queries[index]))
        if (isSame && (!isChanged || queries.length === 0)) return
        this.queries = queries
        clearTimeout(this.timer)
        const found = queries.map((): Range[] => [])
        let [index, position] = [0, 0]
        const go = () => {
            const end = performance.now() + STEP_TIME
            while (index < queries.length && performance.now() < end) {
                position = findIn(state, queries[index], position, found[index])
                if (position >= state.doc.length) [index, position] = [index + 1, 0]
            }
            if (index < queries.length) {
                this.timer = setTimeout(go)
                return
            }
            this.matches = found
            this.redraw()
        }
        if (queries.length > 0) this.timer = setTimeout(go, DELAY)
        else go()
    }

    /** Only once for each frame, however often it is called. */
    private redraw() {
        this.view.requestMeasure({ key: this, read: () => this.read(), write: (paths) => this.write(paths) })
    }

    /** The shape of each kind. */
    private read(): string[] {
        this.scroller ??= this.view.dom.closest<HTMLElement>(".cm-mergeView") ?? this.view.scrollDOM
        const { chunks, side } = getChunks(this.view.state) ?? { chunks: [], side: null }
        const old = chunks.filter(({ fromA, toA }) => fromA < toA)
        const now = chunks.filter(({ fromB, toB }) => fromB < toB)
        // In one column, deleted lines are above the line that follows them.
        const isAbove = side === "b" && this.scroller === this.view.scrollDOM
        const removed = old.map(({ fromA, endA, fromB }) => (isAbove ? { from: fromB, to: fromB } : { from: fromA, to: endA }))
        const added = now.map(({ fromB, endB }) => ({ from: fromB, to: endB }))
        return [
            side === "a" || isAbove ? this.draw(removed, isAbove) : "",
            this.matches.map((matches) => this.draw(matches)).join(""),
            side === "b" ? this.draw(added) : "",
        ]
    }

    /** Goes from mark to mark and not from range to range, so 100,000 matches take no longer than there are pixels. */
    private draw(ranges: Range[], isAbove = false): string {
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
            path += `M0 ${top}h${LANE}V${bottom}h-${LANE}z`
            index = indexAt(ranges, this.positionAt(bottom / scale - start), index + 1)
        }
        return path
    }

    private above({ from }: Range): [number, number] {
        const block = this.view.lineBlockAt(Math.min(from, this.view.state.doc.length))
        return [block.top, textOf(block).top]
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
        if (!scroller) return
        if (!this.dom.parentNode) {
            scroller.after(this.dom)
            this.observer.observe(scroller)
        }
        this.dom.style.top = `${scroller.offsetTop}px`
        this.dom.style.height = `${scroller.clientHeight}px`
        for (const [index, path] of paths.entries()) this.paths[index].setAttribute("d", path)
    }
}

export const scrollMarks = ViewPlugin.fromClass(ScrollMarks)
