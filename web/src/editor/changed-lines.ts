import { type EditorState, type Extension, type Range, RangeSet, StateField } from "@codemirror/state"
import { EditorView, GutterMarker, gutter } from "@codemirror/view"
import { committed } from "./committed.ts"
import { type Marked, marked } from "./scroll-marks.ts"

class Mark extends GutterMarker {
    override readonly elementClass: string

    constructor(kind: string) {
        super()
        this.elementClass = `cm-${kind}`
    }
}

const [added, edited, removedAbove, removedBelow] = ["added", "edited", "removed", "removed cm-below"].map((kind) => new Mark(kind))

const chunksIn = (state: EditorState) => state.field(committed, false)?.chunks

function marksIn(state: EditorState): RangeSet<Mark> {
    const text = state.doc
    const marks: Range<Mark>[] = []
    for (const { fromA, toA, fromB, toB } of chunksIn(state) ?? []) {
        // Behind the last line, there is none above which the removed ones were.
        if (fromB === toB)
            marks.push((fromB > text.length ? removedBelow : removedAbove).range(text.lineAt(Math.min(fromB, text.length)).from))
        for (let from = fromB; from < toB && from <= text.length; from = text.lineAt(from).to + 1) {
            marks.push((fromA === toA ? added : edited).range(from))
        }
    }
    return RangeSet.of(marks)
}

/** What differs from the latest commit. While the user types, the marks move along. */
export const marks = StateField.define<RangeSet<Mark>>({
    create: marksIn,
    update: (marks, { state, startState, changes }) => (chunksIn(state) === chunksIn(startState) ? marks.map(changes) : marksIn(state)),
})

/** The changes as a whole, for the scroll bar. */
function rangesIn(state: EditorState): Marked {
    const chunks = chunksIn(state) ?? []
    const now = chunks.filter(({ fromB, toB }) => fromB < toB)
    const rangesOf = (some: typeof chunks) => some.map(({ fromB, endB }) => ({ from: fromB, to: endB }))
    return {
        added: rangesOf(now.filter(({ fromA, toA }) => fromA === toA)),
        edited: rangesOf(now.filter(({ fromA, toA }) => fromA < toA)),
        removed: rangesOf(chunks.filter(({ fromB, toB }) => fromB === toB)),
    }
}

/** They follow when the user has stopped typing, so the scroll bar is not drawn for each key. */
const onScrollBar = StateField.define<Marked>({
    create: rangesIn,
    update: (ranges, { state, startState }) => (chunksIn(state) === chunksIn(startState) ? ranges : rangesIn(state)),
    provide: (field) => marked.from(field),
})

const theme = EditorView.baseTheme({
    // It is there without a change too, or the text would move with the first one.
    ".cm-changed-lines": { width: "4px" },
    ".cm-changed-lines .cm-gutterElement": { position: "relative", borderLeft: "3px solid transparent" },
    ".cm-changed-lines .cm-added": { borderColor: "var(--green)" },
    ".cm-changed-lines .cm-edited": { borderColor: "var(--accent)" },
    ".cm-changed-lines .cm-removed::before": {
        content: "''",
        position: "absolute",
        top: "-4px",
        left: "-3px",
        border: "4px solid transparent",
        borderLeftColor: "var(--red)",
    },
    ".cm-changed-lines .cm-below::before": { top: "auto", bottom: "-4px" },
})

/** The changed lines, next to their numbers and on the scroll bar. */
export const changedLines: Extension = [
    marks,
    gutter({ class: "cm-changed-lines", markers: ({ state }) => state.field(marks) }),
    onScrollBar,
    theme,
]
