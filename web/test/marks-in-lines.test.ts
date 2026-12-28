import assert from "node:assert/strict"
import { test } from "node:test"
import { getChunks, unifiedMergeView } from "@codemirror/merge"
import { EditorState } from "@codemirror/state"
import { compare } from "../src/editor/compare.ts"
import { inOneColumn } from "../src/editor/marks-in-lines.ts"

test("only what has changed in a line is marked, and not a line that is new or gone as a whole", () => {
    const start = (before: string, after: string) =>
        EditorState.create({
            doc: after,
            extensions: [unifiedMergeView({ original: before, diffConfig: { override: compare } }), inOneColumn],
        })
    const marked = (state: EditorState, before: string) => {
        const after = state.doc.toString()
        const found = (getChunks(state)?.chunks ?? []).flatMap(({ changes, fromA, fromB }) =>
            changes.map((change) => [
                before.slice(fromA + change.fromA, fromA + change.toA),
                after.slice(fromB + change.fromB, fromB + change.toB),
            ]),
        )
        return [0, 1].map((side) => found.map((change) => change[side]).filter((text) => text))
    }
    const marks = (before: string, after: string) => marked(start(before, after), before)

    assert.deepEqual(marks("a\nb\n", "a\nnew\n\nlines\nb\n"), [[], []])
    assert.deepEqual(marks("a\nold\nb", "a\nb"), [[], []])
    assert.deepEqual(marks("", "a\nb"), [[], []])
    assert.deepEqual(marks("a\nx\nb", "a\ny\nb"), [[], []])
    assert.deepEqual(marks("let x = 1\n", "let x = 2\n"), [["1"], ["2"]])
    // A change can start and end in a line and have whole lines in between.
    assert.deepEqual(marks("one (two)\n", "one (1,\n    2,\n    3)\n"), [["two"], ["1,", "    3"]])

    // While the user types, only the lines around the cursor are compared again.
    const before = "let x = 1\nb\n"
    let state = start(before, "let x = 2\nb\n")
    state = state.update({ changes: { from: 0, insert: "new\n" } }).state
    assert.deepEqual(marked(state, before), [["1"], ["2"]])
    state = state.update({ changes: { from: state.doc.length, insert: "last" } }).state
    assert.deepEqual(marked(state, before), [["1"], ["2"]])
})
