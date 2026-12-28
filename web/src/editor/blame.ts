import { EditorSelection, type EditorState, type Extension } from "@codemirror/state"
import { EditorView, layer, RectangleMarker } from "@codemirror/view"
import { committed } from "./committed.ts"

/** What a line has behind its text, in pixels. */
const PADDING = 2

const UNITS = [
    ["year", 365 * 24 * 60 * 60],
    ["month", 30 * 24 * 60 * 60],
    ["week", 7 * 24 * 60 * 60],
    ["day", 24 * 60 * 60],
    ["hour", 60 * 60],
    ["minute", 60],
] as const
const ages = new Intl.RelativeTimeFormat("en")

/** Such as "3 weeks ago". Both times are in seconds since 1970. */
export function ageOf(time: number, now = Date.now() / 1000): string {
    const [unit, length] = UNITS.find(([, length]) => now - time >= length) ?? []
    return unit ? ages.format(-Math.floor((now - time) / length), unit) : "now"
}

/** Who has changed the line at its start last. */
export function blameAt(state: EditorState, start: number): string | undefined {
    const { blame, text, chunks, isCurrent } = state.field(committed, false) ?? {}
    if (!blame || !text || !chunks || !isCurrent) return
    const above = chunks.findLast(({ fromB }) => fromB <= start)
    if (above && start < above.toB) return "Not committed yet"
    const { number } = text.lineAt(above ? start - above.toB + above.toA : start)
    const commit = blame.commits[blame.lines[number - 1]]
    return commit && `${commit.subject}, ${commit.author} (${ageOf(commit.time)})`
}

class Note extends RectangleMarker {
    readonly text: string

    constructor(text: string, { left, top, height }: RectangleMarker, width: number | null) {
        super("cm-blame", left, top, width, height)
        this.text = text
    }
    override eq(other: Note) {
        return super.eq(other) && other.text === this.text
    }
    override draw() {
        const note = super.draw()
        note.textContent = this.text
        return note
    }
    override update(note: HTMLElement, before: Note) {
        note.textContent = this.text
        // The package keeps the width of a wrapped text otherwise.
        note.style.width = ""
        return super.update(note, before)
    }
}

/** Behind the line with the cursor. It is no part of the text, so nothing moves because of it, but the user can scroll to its end. */
const notes = layer({
    above: true,
    update: ({ docChanged, selectionSet, startState, state }) =>
        docChanged || selectionSet || startState.field(committed, false) !== state.field(committed, false),
    markers(view) {
        const { from, to } = view.state.doc.lineAt(view.state.selection.main.head)
        const text = blameAt(view.state, from)
        if (!text) return []
        const { offsetLeft, offsetWidth } = view.contentDOM
        // A wrapped text does not scroll to the side, so the note ends with it.
        const widthAt = (left: number) => (view.lineWrapping ? Math.max(0, offsetLeft + offsetWidth - PADDING - left) : null)
        return RectangleMarker.forRange(view, "", EditorSelection.cursor(to)).map((end) => new Note(text, end, widthAt(end.left)))
    },
})

const theme = EditorView.baseTheme({
    ".cm-blame": {
        alignContent: "center",
        lineHeight: 1,
        overflow: "hidden",
        paddingRight: "2ch",
        color: "var(--dim)",
        textIndent: "4ch",
        textOverflow: "ellipsis",
        whiteSpace: "pre",
        pointerEvents: "none",
    },
})

export const blame: Extension = [notes, theme]
