import assert from "node:assert/strict"
import { test } from "node:test"
import "./browser.ts"
import type { TransactionSpec } from "@codemirror/state"

const { history, undo, undoDepth } = await import("@codemirror/commands")
const { EditorState, Transaction } = await import("@codemirror/state")
const { inStep, stepOf } = await import("../src/editor/steps.ts")
type Update = Parameters<typeof stepOf>[0]

/** Two views of one file. What happens in the first one reaches the second one as it does on the page. */
function createPair() {
    const states = ["", ""].map((doc) => EditorState.create({ doc, extensions: history() }))
    const act = (spec: TransactionSpec, time: number) => {
        const made = states[0].update(spec, { annotations: Transaction.time.of(time) })
        states[0] = made.state
        const step = stepOf({ transactions: [made] } as unknown as Update)
        const annotations = [Transaction.time.of(time), inStep(step)].flat()
        states[1] = states[1].update({ changes: made.changes, annotations }).state
    }
    const type = (text: string, time: number) => {
        for (const letter of text) act({ changes: { from: states[0].doc.length, insert: letter }, userEvent: "input.type" }, time)
    }
    return { states, act, type, depths: () => states.map(undoDepth) }
}

test("another view of a file has the same steps for undo", () => {
    const { states, act, type, depths } = createPair()
    type("one", 1000)
    assert.deepEqual(depths(), [1, 1])
    type(" two", 5000)
    assert.deepEqual(depths(), [2, 2])
    // Within the same moment, only typing joins.
    act({ changes: { from: 7, insert: " pasted" }, userEvent: "input.paste" }, 5000)
    type("!", 5000)
    act({ changes: { from: 14, to: 15 }, userEvent: "delete.backward" }, 5000)
    act({ changes: { from: 0, insert: "moved " }, userEvent: "move.line" }, 5000)
    assert.deepEqual(depths(), [4, 4])
    act({ changes: { from: 0, to: 6 }, userEvent: "undo" }, 5000)
    assert.deepEqual(depths(), [5, 5])

    const texts = states.map((first) => {
        const found: string[] = []
        for (let state = first; undo({ state, dispatch: (change) => (state = change.state) }); ) found.push(state.doc.toString())
        return found
    })
    assert.deepEqual(texts[1], ["moved one two pasted", "one two pasted", "one two", "one", ""])
    assert.deepEqual(texts[0], texts[1])
})
