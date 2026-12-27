import assert from "node:assert/strict"
import { test } from "node:test"
import { getIndentUnit, indentUnit } from "@codemirror/language"
import { EditorState, Text } from "@codemirror/state"
import { indentationOf } from "../src/editor/codemirror.ts"

test("tab adds what the file itself uses", () => {
    const unitOf = (text: string) => {
        const state = EditorState.create({ extensions: indentationOf(Text.of(text.split("\n"))) })
        return [state.facet(indentUnit), getIndentUnit(state)]
    }
    const spaces = (count: number) => [" ".repeat(count), count]
    assert.deepEqual(unitOf("a\n  b\n    c\n\n    d\n  e\nf"), spaces(2))
    assert.deepEqual(unitOf("a\n\tb\n\t\tc"), ["\t", 4])
    assert.deepEqual(unitOf("one\ntwo"), spaces(4))
    // Lines that continue others and the stars of a comment do not count as much as the blocks.
    assert.deepEqual(unitOf("/*\n * a\n */\ncall(a,\n     b)\nif\n    c\n        d\nif\n    e"), spaces(4))
})
