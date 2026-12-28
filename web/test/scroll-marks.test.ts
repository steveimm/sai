import assert from "node:assert/strict"
import { test } from "node:test"
import { SearchQuery } from "@codemirror/search"
import { EditorState } from "@codemirror/state"
import { findIn, type Range } from "../src/editor/scroll-marks.ts"

test("a search in steps finds the same matches as one in the whole text", () => {
    // With lines of 7 characters, a step ends in a word, and the last line is longer than several steps.
    const state = EditorState.create({ doc: "one two\n".repeat(20_000) + "one two ".repeat(20_000) })
    for (const query of [
        { search: "two\none" },
        { search: "ONE", wholeWord: true },
        { search: "^one|two$", regexp: true },
        { search: "o\\w*", regexp: true },
        { search: "x*", regexp: true },
    ].map((query) => new SearchQuery({ literal: true, ...query }))) {
        const inSteps: Range[] = []
        for (let position = 0; position < state.doc.length; ) position = findIn(state, query, position, inSteps)
        const atOnce: Range[] = []
        for (const { from, to } of { [Symbol.iterator]: () => query.getCursor(state) }) if (from < to) atOnce.push({ from, to })
        assert.deepEqual(inSteps, atOnce, query.search)
        assert.equal(atOnce.length > 0, query.search !== "x*")
    }
})
