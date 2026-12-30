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
        Array.from(findIn(state, query, inSteps))
        const atOnce: Range[] = []
        for (const { from, to } of { [Symbol.iterator]: () => query.getCursor(state) }) atOnce.push({ from, to })
        assert.deepEqual(inSteps, atOnce, query.search)
        assert.ok(atOnce.length > 0)
    }
})

test("the count includes zero-width matches and long matches across steps", () => {
    const matches = (doc: string, search: string, regexp = true) => {
        const found: Range[] = []
        Array.from(findIn(EditorState.create({ doc }), new SearchQuery({ search, regexp }), found))
        return found
    }
    assert.deepEqual(matches("X".repeat(100_000), "X+"), [{ from: 0, to: 100_000 }])
    assert.deepEqual(matches("a".repeat(49_999) + "b".repeat(2000), "b".repeat(2000), false), [{ from: 49_999, to: 51_999 }])
    const text = "a\nb\nc"
    assert.equal(matches(text, "^").length, 3)
    assert.equal(matches(text, "$").length, 3)
    assert.deepEqual(matches(text, "(?=b)"), [{ from: 2, to: 2 }])
})
