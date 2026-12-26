import {
    acceptCompletion,
    autocompletion,
    type Completion,
    CompletionContext,
    type CompletionResult,
    type CompletionSource,
    closeCompletion,
    completionStatus,
    currentCompletions,
    insertCompletionText,
    selectedCompletion,
    snippet,
    startCompletion,
} from "@codemirror/autocomplete"
import { history, indentMore, insertNewlineAndIndent } from "@codemirror/commands"
import { syntaxTree } from "@codemirror/language"
import { LSPPlugin } from "@codemirror/lsp-client"
import { Annotation, type EditorState, type Extension, Prec, type Text, type TransactionSpec } from "@codemirror/state"
import { type Command, EditorView, keymap } from "@codemirror/view"
import type * as lsp from "vscode-languageserver-protocol"
import { changesTo } from "./compare.ts"
import { changesOf } from "./edits.ts"
import { kindOf } from "./names.ts"
import { showNote } from "./note.ts"

/** How long after a key the list is asked for, in milliseconds, as in VS Code. Who types fast never stops for longer. */
const OPEN_AFTER = 10
/** How long the user has to stop typing before a list that is not complete is asked for again, in milliseconds. */
const RENEW_AFTER = 100
/** How long enter and tab wait for a list that is just being replaced. */
const MAX_WAIT = 300

const [INVOKED, BY_CHARACTER] = [1, 2] as const
const SNIPPET = 2
/** The names of the kinds of the protocol, which start with 1. */
const KINDS =
    " text method function class property variable class interface namespace property keyword constant constant keyword text constant text " +
    "text text constant constant class function keyword type"

/** What the server has said about an option, and for which text. */
interface Item {
    text: Text
    item: lsp.CompletionItem
    /** Where the name comes from, when taking it adds an import. */
    source?: string
}
type Option = Completion & {
    of: Item
    /** What it inserts, when that is all it does. */
    plain?: string
}

/** After these words, the user gives something a new name. */
const NEW_NAME = new RegExp(
    "\\b(?:def|class|let|mut|const|constexpr|static|var|fn|func|function|struct|enum|union|trait|type|typedef|interface|namespace|mod|" +
        "module|for|lambda|auto|int|double|float|bool|char)\\s+[*&]?$",
)

/** Whether the word that starts here can be a new name, or a part of an import. No name of another file belongs there. */
export function isNewName(state: EditorState, from: number): boolean {
    const { text, from: start } = state.doc.lineAt(from)
    const before = text.slice(0, from - start)
    // In other languages, a type follows `as`.
    const isPart = /^\s*(?:from|import|use|#include)\b/.test(before) || /^\s*(?:with|except|case)\b.*\bas\s+$/.test(before)
    // The tree has no parameters before the definition is complete.
    const isParameter = /\b(?:def|fn|function|constructor)\b[^()]*\((?:[^()[\]<>]*,)?\s*(?:mut\s+|\*{1,2})?$/.test(before)
    if (!before.trim() || NEW_NAME.test(before) || isPart || isParameter) return true
    const node = syntaxTree(state).resolveInner(from, 1)
    return kindOf({ node, name: node.name } as Parameters<typeof kindOf>[0], "") === "parameter" && node.parent?.name !== "ArgList"
}

/**
 * Where a name comes from. Each server writes it differently, and some only in the import itself.
 * The description of `labelDetails` is a module only in `tsc`, and there no such name has a `detail`.
 */
export function sourceOf({ labelDetails, detail, additionalTextEdits }: lsp.CompletionItem): string | undefined {
    const named = /^\s*\((?:import|use) (.+)\)$/.exec(labelDetails?.detail ?? "")?.[1]
    return named ?? (detail === undefined ? labelDetails?.description : undefined) ?? additionalTextEdits?.[0]?.newText.trim()
}

/** The syntax for snippets of CodeMirror, which has no `$1`, and escapes only braces. */
const snippetOf = (text: string) =>
    text.replace(/\\\$\{/g, "$\\{").replace(/\\([$}\\])|\$(\d+)/g, (_, escaped, field) => escaped || `\${${field}}`)

/** Marks a change that belongs to the one before it, so that both are undone together. */
const belongs = Annotation.define<boolean>()

/** The parts of a list, with a line above each. */
const header = () => document.createElement("hr")
const IMPORTS = { name: "import", rank: 1, header }
const OTHERS = { name: "others", rank: 2, header }

const keyOf = ({ item, source }: Item) => `${item.label} ${source ?? ""}`

/** The last thing that the server has said about each option. A list stays open while the user types, and this is newer. */
let latest = new Map<string, Item>()

function optionOf(plugin: LSPPlugin, text: Text, item: lsp.CompletionItem, defaults: lsp.CompletionList["itemDefaults"]): Option {
    const own: Item = { text, item, source: sourceOf(item) }
    const given = item.textEdit?.newText || item.textEditText || item.insertText || item.label
    const hasFormat = (item.insertTextFormat ?? defaults?.insertTextFormat) === SNIPPET
    // The cursor goes to `$0`, where it is anyway when that is the end.
    const inserted = hasFormat ? given.replace(/\$(?:0|\{0\})$/, "") : given
    const isSnippet = hasFormat && /[$\\]/.test(inserted)
    const insert = isSnippet ? snippet(snippetOf(inserted)) : undefined
    const apply = (view: EditorView, completion: Completion, from: number, to: number) => {
        const { item, text } = latest.get(keyOf(own)) ?? own
        // It has to be asked before the text changes, because the server looks at the place of the name again.
        const later = own.source && !item.additionalTextEdits?.length ? resolve(plugin, item) : undefined
        const before = view.state.doc
        const edits = changesOf(text, item.additionalTextEdits ?? []).map(changesTo(text, before))
        const dispatch = (spec: TransactionSpec) => view.dispatch(view.state.update(spec, { changes: edits }))
        if (insert) insert({ state: view.state, dispatch: (transaction) => dispatch(transaction) }, completion, from, to)
        else dispatch(insertCompletionText(view.state, inserted, from, to))
        later?.then(({ additionalTextEdits = [] }) => {
            const changes = changesOf(before, additionalTextEdits).map(changesTo(before, view.state.doc))
            if (changes.empty) showNote(view, view.state.selection.main.head, `The import of ${item.label} is missing`, "warning")
            else view.dispatch({ changes, annotations: belongs.of(true) })
        })
    }
    const about = item.documentation ?? (own.source === undefined && item.data === undefined ? undefined : null)
    return {
        label: item.filterText || item.label,
        // clangd marks with a dot what needs an import.
        displayLabel: item.label.replace(/^[ •]/, ""),
        detail: own.source ?? item.detail ?? item.labelDetails?.description,
        type: KINDS.split(" ")[item.kind ?? 0],
        sortText: item.sortText,
        commitCharacters: item.commitCharacters,
        section: own.source ? IMPORTS : undefined,
        apply,
        plain: isSnippet || own.source ? undefined : inserted,
        info: about === undefined ? undefined : () => describe(plugin, latest.get(keyOf(own))?.item ?? item),
        of: own,
    }
}

/** Asks for what the server has left out of the list. */
async function resolve(plugin: LSPPlugin, item: lsp.CompletionItem): Promise<lsp.CompletionItem> {
    if (item.data === undefined) return item
    const resolved = await plugin.client.request<lsp.CompletionItem, lsp.CompletionItem | null>("completionItem/resolve", item)
    return resolved ?? item
}

async function describe(plugin: LSPPlugin, item: lsp.CompletionItem): Promise<Node | null> {
    const { documentation, detail } = item.documentation ? item : await resolve(plugin, item).catch(() => item)
    if (!documentation && !detail) return null
    const dom = document.createElement("div")
    dom.className = "cm-lsp-documentation"
    const code = documentation ? "" : (detail ?? "")
    dom.innerHTML = plugin.docToHTML(documentation ?? code)
    return dom
}

interface Answer {
    from: number
    to: number
    options: Option[]
    isIncomplete: boolean
    commitCharacters?: string[]
}

async function ask(context: CompletionContext, plugin: LSPPlugin): Promise<Answer | null> {
    const { state, pos, explicit } = context
    const { client } = plugin
    const last = state.sliceDoc(pos - 1, pos)
    const isTrigger = client.serverCapabilities?.completionProvider?.triggerCharacters?.includes(last)
    if (!explicit && !isTrigger && !/[\p{L}_$]/u.test(last)) return null
    client.sync()
    const params: lsp.CompletionParams = {
        textDocument: { uri: plugin.uri },
        position: plugin.toPosition(pos),
        context: !explicit && isTrigger ? { triggerKind: BY_CHARACTER, triggerCharacter: last } : { triggerKind: INVOKED },
    }
    context.addEventListener("abort", () => client.cancelRequest(params))
    const request = client.request<typeof params, lsp.CompletionList | lsp.CompletionItem[] | null>("textDocument/completion", params)
    // The user goes on typing, and the next answer is as good.
    const answer = await request.catch(() => null)
    if (!answer) return null

    const { items, itemDefaults, isIncomplete }: lsp.CompletionList = Array.isArray(answer)
        ? { items: answer, isIncomplete: false }
        : answer
    const [first] = items
    if (!first) return null
    const { editRange } = itemDefaults ?? {}
    const edit = editRange ? { range: "insert" in editRange ? editRange.insert : editRange } : first.textEdit
    const range = edit && ("range" in edit ? edit.range : edit.insert)
    const line = state.doc.lineAt(pos)
    const { from, to } = range
        ? { from: line.from + range.start.character, to: Math.max(pos, line.from + range.end.character) }
        : (state.wordAt(pos) ?? { from: pos, to: pos })
    const options = items.map((item) => optionOf(plugin, state.doc, item, itemDefaults))
    latest = new Map(options.map((option) => [keyOf(option.of), option.of]))
    return { from, to, options, isIncomplete, commitCharacters: itemDefaults?.commitCharacters }
}

/** Whether a name has all letters that were typed, in their order. CodeMirror shows no other one. */
function hasLetters(name: string, typed: string): boolean {
    const [letters, wanted] = [name.toLowerCase(), typed.toLowerCase()]
    let at = -1
    for (const letter of wanted) {
        at = letters.indexOf(letter, at + 1)
        if (at < 0) return false
    }
    return true
}

/** Whether a name, one of its parts or its initials start with what was typed, such as `ar` or `ao` for `area_of`. */
export function isMatch(name: string, typed: string): boolean {
    const [start, parts] = [typed.toLowerCase(), name.match(/\p{Lu}+(?!\p{Ll})|\p{Lu}?[\p{Ll}\p{N}]+/gu) ?? []]
    const isPart = parts.some((_, index) => parts.slice(index).join("").toLowerCase().startsWith(start.replaceAll("_", "")))
    const initials = parts.map((part) => part[0]).join("")
    return name.toLowerCase().startsWith(start) || isPart || initials.toLowerCase().startsWith(start)
}

/**
 * What can be shown for a word: names that fit, then those that need an import, and then those that only have its letters somewhere.
 * A name from elsewhere has to start with the word, because some name somewhere always contains its letters.
 */
export function fitting<One extends Completion & { of: { source?: string } }>(
    options: readonly One[],
    word: string,
    canImport: boolean,
): One[] {
    const start = word.toLowerCase()
    const isImport = ({ of }: One) => of.source !== undefined
    const found = options.filter(
        (option) => !isImport(option) || (canImport && word !== "" && option.label.toLowerCase().startsWith(start)),
    )
    if (!found.some(isImport)) return found
    return found.map((option) => {
        // The user has typed this very name, so no longer one is what he wants. A local one with it still comes first.
        if (isImport(option)) return option.label === word ? { ...option, section: undefined, boost: -1 } : option
        return isMatch(option.label, word) ? option : { ...option, section: OTHERS }
    })
}

/** A newer list, for exactly this place in this text. */
let renewed: { text: Text; at: number; result: CompletionResult } | undefined

/**
 * Many servers say that their list is not complete, and CodeMirror would turn it off after each key until the next one arrives.
 * So it stays, shows what fits, and is only replaced when the server knows something new.
 */
const complete: CompletionSource = async (context) => {
    const { view, state, pos, explicit } = context
    const plugin = view && LSPPlugin.get(view)
    if (!plugin) return null
    if (renewed?.text === state.doc && renewed.at === pos) return renewed.result
    stopRenewing()
    const answer = await ask(context, plugin)
    return answer && keep(answer, state, view, explicit)
}

function keep(answer: Answer, state: EditorState, view: EditorView, isWanted: boolean): CompletionResult {
    const canImport = isWanted || !isNewName(state, answer.from)
    const result = (from: number, to: number, word: string): CompletionResult => {
        return { from, to, options: fitting(answer.options, word, canImport), commitCharacters: answer.commitCharacters, update }
    }
    const update: CompletionResult["update"] = (_, from, to, { state }) => {
        const word = state.sliceDoc(from, to)
        if (!/^[\p{L}\p{N}_$]*$/u.test(word)) return null
        const next = result(from, to, word)
        if (!answer.isIncomplete) return next
        // Without anything to show, CodeMirror would close the list and not hear of what the server still knows.
        if (!next.options.some(({ label }) => hasLetters(label, word))) return null
        renew(view, canImport)
        return next
    }
    return result(answer.from, answer.to, state.sliceDoc(answer.from, answer.to))
}

let timer: ReturnType<typeof setTimeout> | undefined
/** Counts what makes an older renewal wrong. */
let turn = 0

function stopRenewing() {
    clearTimeout(timer)
    turn++
}

function renew(view: EditorView, canImport: boolean) {
    stopRenewing()
    const own = turn
    timer = setTimeout(async () => {
        const [{ state }, plugin] = [view, LSPPlugin.get(view)]
        const at = state.selection.main.head
        const answer = plugin && (await ask(new CompletionContext(state, at, true, view), plugin))
        const isNow = own === turn && view.state.doc === state.doc && view.state.selection.main.head === at
        if (!answer || !isNow || completionStatus(view.state) !== "active") return
        const shown = new Set(currentCompletions(view.state).map((option) => keyOf((option as Option).of)))
        const word = state.sliceDoc(answer.from, answer.to)
        const start = word.toLowerCase()
        // Those that only have the letters somewhere are not worth a new list.
        const isNews = ({ of, label }: Option) => label.toLowerCase().startsWith(start) && !shown.has(keyOf(of))
        if (!fitting(answer.options, word, canImport).some(isNews)) return
        renewed = { text: state.doc, at, result: keep(answer, state, view, canImport) }
        startCompletion(view)
    }, RENEW_AFTER)
}

/** A key that was pressed while the list was being replaced, and what it does when there is none any more. */
let pressed: { view: EditorView; timer: ReturnType<typeof setTimeout>; otherwise: Command } | undefined

function finish() {
    if (!pressed) return
    const { view, timer, otherwise } = pressed
    pressed = undefined
    clearTimeout(timer)
    if (isTyped(view.state) || !acceptCompletion(view)) otherwise(view)
}

/** Whether the selected name is there already. Taking it would change nothing, and enter has to end the line then. */
function isTyped(state: EditorState): boolean {
    const plain = (selectedCompletion(state) as Option | null)?.plain
    const { head } = state.selection.main
    return plain !== undefined && state.sliceDoc(Math.max(0, head - plain.length), head) === plain
}

/** For a moment, CodeMirror takes nothing from a list that is still on screen. The key counts as soon as it does. */
const acceptOr =
    (otherwise: Command): Command =>
    (view) => {
        if (isTyped(view.state)) return closeCompletion(view) && otherwise(view)
        if (acceptCompletion(view)) return true
        if (completionStatus(view.state) !== "pending" || !view.dom.querySelector(".cm-tooltip-autocomplete")) return false
        pressed ??= { view, timer: setTimeout(finish, MAX_WAIT), otherwise }
        return true
    }

const acceptLater = EditorView.updateListener.of(({ view }) => {
    // An update cannot be made during another one.
    if (pressed?.view === view && completionStatus(view.state) !== "pending") queueMicrotask(finish)
})

export const completion: Extension = [
    // They stand before the keys of CodeMirror, which would take enter first.
    Prec.highest(
        keymap.of([
            { key: "Tab", run: acceptOr(indentMore) },
            { key: "Enter", run: acceptOr(insertNewlineAndIndent) },
        ]),
    ),
    autocompletion({
        override: [complete],
        activateOnTypingDelay: OPEN_AFTER,
        icons: false,
        optionClass: ({ type }) => `cm-kind-${type}`,
    }),
    acceptLater,
    history({ joinToEvent: (transaction, isAdjacent) => isAdjacent || transaction.annotation(belongs) === true }),
]
