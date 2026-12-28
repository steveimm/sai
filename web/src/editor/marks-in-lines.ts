import { Change, type Chunk, getChunks, getOriginalDoc } from "@codemirror/merge"
import { type EditorState, type Extension, StateField, type Text } from "@codemirror/state"

/** Takes the lines that are new or gone as a whole out of what stands out in a change. Such a line has only one color. */
function leaveWholeLines({ changes, fromA, fromB }: Chunk, side: "a" | "b", doc: Text) {
    const start = side === "a" ? fromA : fromB
    const parts = changes.flatMap((change) => {
        const { fromA, toA, fromB, toB } = change
        const [from, to] = side === "a" ? [fromA, toA] : [fromB, toB]
        // The change of a last line can end behind the text.
        const end = Math.min(start + to, doc.length)
        const [first, last] = [doc.lineAt(Math.min(start + from, end)), doc.lineAt(end)]
        const [startsLine, endsLine] = [start + from === first.from, end === last.to || end === last.from]
        if (from === to || (first.number === last.number && !(startsLine && end === last.to))) return change
        const inLines = [
            [from, startsLine ? from : first.to - start],
            [endsLine ? to : last.from - start, to],
        ]
        // The other side stays in one part, because it is divided at its own lines.
        return inLines.map(([from, to], index) =>
            side === "a" ? new Change(from, to, index ? toB : fromB, toB) : new Change(index ? toA : fromA, toA, from, to),
        )
    })
    // The package has no other way, and uses this list only for the marks.
    const marked = changes as Change[]
    marked.length = 0
    for (const part of parts) marked.push(part)
}

/** Marks only what has changed in a line that was there before. It has to know each change before the package draws it. */
export function marksInLines(side: "a" | "b", docOf: (state: EditorState) => Text = ({ doc }) => doc): Extension {
    const known = new WeakSet<Chunk["changes"]>()
    const follow = (state: EditorState) => {
        for (const chunk of getChunks(state)?.chunks ?? []) {
            if (known.has(chunk.changes)) continue
            known.add(chunk.changes)
            leaveWholeLines(chunk, side, docOf(state))
        }
        return null
    }
    return StateField.define<null>({ create: follow, update: (_, { state }) => follow(state) })
}

/** What a comparison in one column needs. The text before is in the state too. */
export const inOneColumn: Extension = [marksInLines("a", getOriginalDoc), marksInLines("b")]
