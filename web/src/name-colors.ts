import { syntaxTree } from "@codemirror/language"
import { type EditorState, RangeSetBuilder } from "@codemirror/state"
import { Decoration, type DecorationSet, EditorView, ViewPlugin, type ViewUpdate } from "@codemirror/view"
import type { SyntaxNode, SyntaxNodeRef } from "@lezer/common"

/**
 * How a name in the code is colored. Each kind has the color with this name in style.css.
 * More of them would make the code restless, so a property is a variable, a module a type, and `self` a keyword.
 */
export const KINDS = ["type", "parameter", "variable", "constant", "function", "keyword", "macro"] as const
export type Kind = (typeof KINDS)[number]

/** The names in the trees of the languages whose grammar does not say what they stand for. */
const NAMES = new Set(
    "VariableName PropertyName VariableDefinition PropertyDefinition Identifier BoundIdentifier FieldIdentifier".split(" "),
)
/** Where a parameter is defined. */
const PARAMETERS = new Set(["ParamList", "Parameter", "ParameterDeclaration", "OptionalParameterDeclaration"])
/** What a type in Python can consist of, such as `dict[str, int] | None`. */
const PARTS = new Set("MemberExpression Subscript BinaryExpression ArrayExpression TupleExpression ParenthesizedExpression".split(" "))

/** A constant is written in capitals in all of these languages. */
export const isConstant = (name: string) => /^_*[A-Z][A-Z\d_]+$/.test(name)

function isInType(node: SyntaxNode): boolean {
    let above = node.parent
    while (above && PARTS.has(above.name)) above = above.parent
    return above?.name === "TypeDef" && node.nextSibling?.name !== "."
}

/** What a name stands for, as far as the code around it tells. */
export function kindOf({ node, name }: SyntaxNodeRef, text: string): Kind | undefined {
    if (!NAMES.has(name)) return undefined
    const above = node.parent
    const isVariable = name === "VariableName"
    if (isVariable && (text === "self" || text === "cls")) return "keyword"
    if (isVariable && above && isInType(node)) return "type"

    const isPattern = above?.name === "ReferenceDeclarator" || above?.name === "PointerDeclarator"
    const place = (isPattern ? above.parent : above)?.name ?? ""
    const isValue = node.prevSibling?.name === "AssignOp"
    if (PARAMETERS.has(place) && !isValue) return "parameter"
    if (place === "ArgList" && isVariable && node.nextSibling?.name === "AssignOp") return "parameter"
    if (place === "Decorator") return "macro"
    if (place === "MethodDeclaration" || place === "FunctionDeclarator") return text === "constructor" ? "keyword" : "function"
    if (isConstant(text)) return "constant"
    // Classes start with a capital in all of these languages.
    if (/^_?[A-Z]\w*[a-z]/.test(text)) return "type"
    if (place === "ImportStatement" && isVariable) {
        for (let before = node.prevSibling; before; before = before.prevSibling) {
            // What is imported from a module can be anything.
            if (before.name === "import" && before.prevSibling) return undefined
        }
        return "type"
    }
    return undefined
}

/** A mark for each kind. It has these classes too. */
export const marksWith = (classes: string) =>
    Object.fromEntries(KINDS.map((kind) => [kind, Decoration.mark({ class: `${classes} cm-name-${kind}` })])) as Record<Kind, Decoration>

const marks = marksWith("cm-name")

function namesIn(state: EditorState, ranges: readonly { from: number; to: number }[]): DecorationSet {
    const builder = new RangeSetBuilder<Decoration>()
    for (const { from, to } of ranges) {
        syntaxTree(state).iterate({
            from,
            to,
            enter: (node) => {
                const kind = NAMES.has(node.name) && kindOf(node, state.sliceDoc(node.from, node.to))
                if (kind) builder.add(node.from, node.to, marks[kind])
            },
        })
    }
    return builder.finish()
}

/** Colors more than the grammar does, for what is on screen. */
export const names = ViewPlugin.fromClass(
    class {
        found: DecorationSet

        constructor(view: EditorView) {
            this.found = namesIn(view.state, view.visibleRanges)
        }

        update({ view, state, startState, docChanged, viewportChanged }: ViewUpdate) {
            // The tree grows while a long text is read.
            if (docChanged || viewportChanged || syntaxTree(state) !== syntaxTree(startState)) {
                this.found = namesIn(state, view.visibleRanges)
            }
        }
    },
    { decorations: (plugin) => plugin.found },
)

const colorOf = (kind: Kind) => ({ color: `var(--code-${kind})` })

/** Marks can lie in each other in any order, so a class says which of them counts: `known` comes from a language server. */
export const nameColors = EditorView.theme({
    ...Object.fromEntries(KINDS.map((kind) => [`.cm-name-${kind}, .cm-name-${kind} *`, colorOf(kind)])),
    ...Object.fromEntries(KINDS.map((kind) => [`.cm-known.cm-name-${kind}, .cm-known.cm-name-${kind} *`, colorOf(kind)])),
})
