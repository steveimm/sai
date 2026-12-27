import assert from "node:assert/strict"
import { test } from "node:test"
import { EditorState, Text } from "@codemirror/state"
import type { DecorationSet } from "@codemirror/view"
import { parser as cpp } from "@lezer/cpp"
import { parser as javascript } from "@lezer/javascript"
import { parser as python } from "@lezer/python"
import { parser as rust } from "@lezer/rust"

const { kindOf } = await import("../src/editor/name-colors.ts")
const { read, setTokens, tokens } = await import("../src/language/tokens.ts")

/** All names with a kind, such as `self:keyword`. */
function kindsIn(parser: typeof python, text: string): string {
    const found: string[] = []
    parser.parse(text).iterate({
        enter: (node) => {
            const name = text.slice(node.from, node.to)
            const kind = kindOf(node, name)
            if (kind) found.push(`${name}:${kind}`)
        },
    })
    return found.join(" ")
}

test("the grammar tells types, parameters and constants apart", () => {
    const method = "def f(self, a: dict[str, x.Any] | None = value, *rest) -> int: pass"
    assert.equal(kindsIn(python, method), "self:keyword a:parameter dict:type str:type Any:type rest:parameter int:type")
    const calls = "@cached(size=1)\nclass A(Base): B = g(key=v.MAX_SIZE, other=Other(b))"
    assert.equal(kindsIn(python, calls), "cached:macro size:parameter Base:type key:parameter MAX_SIZE:constant other:parameter Other:type")
    assert.equal(kindsIn(python, "from a.b import c, Other as e\nimport f"), "a:type b:type Other:type f:type")

    assert.equal(kindsIn(rust, "fn f(a: &str, mut b: X) { g(|c| MAX) }"), "a:parameter b:parameter c:parameter MAX:constant")
    assert.equal(kindsIn(cpp, "void f(const X& a, int b = 1) {}"), "f:function a:parameter b:parameter")
    const typed = javascript.configure({ dialect: "ts" })
    assert.equal(
        kindsIn(typed, "class A { constructor(a: X) {} run() { return MAX_SIZE } }"),
        "constructor:keyword a:parameter run:function MAX_SIZE:constant",
    )
})

const legend = { tokenTypes: ["variable", "parameter", "function", "string", "class"], tokenModifiers: [] }
const marksIn = (found: DecorationSet, text: Text) => {
    const marks: string[] = []
    found.between(0, text.length, (from, to, { spec }) => void marks.push(`${text.sliceString(from, to)}:${spec.class.split("-").at(-1)}`))
    return marks.join(" ")
}

test("the words of a server are read from their distances", () => {
    const text = Text.of(["auto a = b.get(MAX_SIZE)", "", "  c('d')"])
    // ty calls a method that it does not know a variable, and clangd calls `auto` a class.
    const data = [0, 0, 4, 4, 0, 0, 5, 1, 0, 0, 0, 4, 1, 1, 0, 0, 2, 3, 0, 0, 0, 4, 8, 0, 0, 2, 2, 1, 2, 0, 0, 2, 3, 3, 0]
    const found = read(data, legend, text)
    assert.equal(marksIn(found, text), "a:variable b:parameter MAX_SIZE:constant c:function")
    // The text is shorter than what the server has seen.
    assert.equal(marksIn(read(data, legend, Text.of(["auto a = b"])), Text.of(["auto a = b"])), "a:variable b:parameter")
})

test("the colors move along while the user types", () => {
    let state = EditorState.create({ doc: "one two", extensions: tokens })
    state = state.update({ effects: setTokens.of(read([0, 0, 3, 1, 0, 0, 4, 3, 2, 0], legend, state.doc)) }).state
    const type = (from: number, insert: string, to = from) => {
        state = state.update({ changes: { from, to, insert } }).state
        return marksIn(state.field(tokens), state.doc)
    }
    assert.equal(type(0, "x = "), "one:parameter two:function")
    // A word that grows keeps its color, and what comes behind it has none.
    assert.equal(type(7, "s"), "one:parameter s:parameter two:function")
    assert.equal(type(8, "."), "one:parameter s:parameter two:function")
    assert.equal(type(9, "y"), "one:parameter s:parameter two:function")
    assert.equal(type(4, "", 9), "two:function")
})
