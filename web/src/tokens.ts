import { RangeSetBuilder, StateEffect, StateField, type Text } from "@codemirror/state"
import { Decoration, type DecorationSet, EditorView } from "@codemirror/view"
import type * as lsp from "vscode-languageserver-protocol"
import { isConstant, KINDS, type Kind } from "./name-colors.ts"

/** The kinds of the protocol, and those that single servers add. The grammar knows all others better, such as strings. */
const KNOWN: Record<string, Kind> = {
    namespace: "type",
    class: "type",
    interface: "type",
    enum: "type",
    struct: "type",
    union: "type",
    concept: "type",
    type: "type",
    typeAlias: "type",
    typeParameter: "type",
    builtinType: "type",
    selfTypeKeyword: "type",
    parameter: "parameter",
    selfParameter: "keyword",
    clsParameter: "keyword",
    selfKeyword: "keyword",
    variable: "variable",
    property: "variable",
    enumMember: "constant",
    const: "constant",
    constParameter: "constant",
    static: "constant",
    function: "function",
    method: "function",
    event: "function",
    macro: "macro",
    decorator: "macro",
    attribute: "macro",
    builtinAttribute: "macro",
    derive: "macro",
}
/** Some servers call them types. */
const KEYWORDS = new Set(["auto", "const"])

const marks = Object.fromEntries(KINDS.map((kind) => [kind, Decoration.mark({ class: `cm-name cm-known cm-name-${kind}` })])) as Record<
    Kind,
    Decoration
>

/** Reads the answer of a server: five numbers for each word, which count from the word before it. */
export function read(data: number[], { tokenTypes }: lsp.SemanticTokensLegend, text: Text): DecorationSet {
    const builder = new RangeSetBuilder<Decoration>()
    let [number, column, end] = [0, 0, 0]
    let line = text.line(1)
    for (let at = 0; at + 4 < data.length; at += 5) {
        const [lines, columns, length, type] = data.slice(at, at + 4)
        column = lines > 0 ? columns : column + columns
        number += lines
        if (number >= text.lines) break
        if (lines > 0) line = text.line(number + 1)
        const from = line.from + column
        const word = line.text.slice(column, column + length)
        let kind = KNOWN[tokenTypes[type]]
        if (!kind || !word || from < end || KEYWORDS.has(word)) continue
        if (kind === "variable" && isConstant(word)) kind = "constant"
        // ty says this of a method when it does not know its object.
        if (kind === "variable" && line.text[column - 1] === "." && line.text[column + length] === "(") continue
        // ty calls a decorator what it is itself.
        if (kind === "function" && line.text[column - 1] === "@") kind = "macro"
        end = from + word.length
        builder.add(from, end, marks[kind])
    }
    return builder.finish()
}

export const setTokens = StateEffect.define<DecorationSet>()

/** The colors from the language server. While the user types, they move along until there are new ones. */
export const tokens = StateField.define<DecorationSet>({
    create: () => Decoration.none,
    update(found, { docChanged, changes, effects }) {
        for (const effect of effects) if (effect.is(setTokens)) return effect.value
        if (!docChanged) return found
        let moved = found.map(changes)
        changes.iterChanges((_from, _to, from, to, text) => {
            // A word that grows keeps its color.
            if (from === to || text.lines > 1 || !/^\w+$/.test(text.sliceString(0))) return
            let mark: Decoration | undefined
            moved.between(from, from, (_, end, found) => {
                if (end === from) mark = found
            })
            if (mark) moved = moved.update({ add: [mark.range(from, to)] })
        })
        return moved
    },
    provide: (field) => EditorView.decorations.from(field),
})
