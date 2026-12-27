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
    selectedCompletionIndex,
    snippet,
    startCompletion,
} from "@codemirror/autocomplete"
import { history, indentMore, insertNewlineAndIndent } from "@codemirror/commands"
import { syntaxTree } from "@codemirror/language"
import { LSPPlugin } from "@codemirror/lsp-client"
import { Annotation, type EditorState, type Extension, Prec, type Text, type TransactionSpec } from "@codemirror/state"
import { type Command, EditorView, keymap } from "@codemirror/view"
import type * as lsp from "vscode-languageserver-protocol"
import { changesTo } from "../editor/compare.ts"
import { documentOf } from "../editor/documents.ts"
import { kindOf } from "../editor/name-colors.ts"
import { changesOf } from "./edits.ts"
import { pathOf } from "./language.ts"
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
    /** What stands in the text when nothing is left to insert but an import. */
    typed?: string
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
    const isPart =
        /^\s*(?:(?:from|import|use|#include)\b|(?:global|nonlocal|del)\s)/.test(before) ||
        /^\s*(?:with|except|case)\b.*\bas\s+$/.test(before)
    // Without a type or a value yet, all of it is a pattern, such as `let Some(`.
    const isPattern = /\blet\b[^:=]*$/.test(before)
    // The tree has no parameters before the definition is complete.
    const isParameter = /\b(?:def|fn|function|constructor)\b[^()]*\((?:[^()[\]<>]*,)?\s*(?:mut\s+|\*{1,2})?$/.test(before)
    if (!before.trim() || NEW_NAME.test(before) || isPart || isPattern || isParameter) return true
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

/** Some options also replace what stands in front of the name, such as the dot for `?.name`. */
function optionOf(
    plugin: LSPPlugin,
    text: Text,
    item: lsp.CompletionItem,
    defaults: lsp.CompletionList["itemDefaults"],
    front: string,
): Option {
    const own: Item = { text, item, source: sourceOf(item) }
    const given = item.textEdit?.newText || item.textEditText || item.insertText || item.label
    const hasFormat = (item.insertTextFormat ?? defaults?.insertTextFormat) === SNIPPET
    // The cursor goes to `$0`, where it is anyway when that is the end.
    const inserted = hasFormat ? given.replace(/\$(?:0|\{0\})$/, "") : given
    const isSnippet = hasFormat && /[$\\]/.test(inserted)
    const insert = isSnippet ? snippet(snippetOf(inserted)) : undefined
    const wanted = item.filterText || item.label
    const label = wanted.startsWith(front) ? wanted.slice(front.length) : wanted
    const apply = (view: EditorView, completion: Completion, start: number, to: number) => {
        const from = start - front.length
        const { item, text } = latest.get(keyOf(own)) ?? own
        // It has to be asked before the text changes, because the server looks at the place of the name again.
        const later = own.source && !item.additionalTextEdits?.length ? resolve(plugin, item) : undefined
        const before = view.state.doc
        const edits = changesOf(text, item.additionalTextEdits ?? []).map(changesTo(text, before))
        const dispatch = (spec: TransactionSpec) => view.dispatch(view.state.update(spec, { changes: edits }))
        if (insert) insert({ state: view.state, dispatch: (transaction) => dispatch(transaction) }, completion, from, to)
        else dispatch(insertCompletionText(view.state, inserted, from, to))
        const finish = ({ additionalTextEdits = [] }: lsp.CompletionItem) => {
            // The view can show another file by now.
            const isShown = LSPPlugin.get(view)?.uri === plugin.uri
            const document = documentOf(pathOf(plugin.uri) ?? "")
            const now = isShown ? view.state.doc : document?.text()
            if (!now) return
            const changes = changesOf(before, additionalTextEdits).map(changesTo(before, now))
            if (changes.empty) throw new Error("There is no import.")
            if (isShown) view.dispatch({ changes, annotations: belongs.of(true) })
            else document?.edit(changes.apply(now))
        }
        later?.then(finish).catch(() => {
            showNote(view, view.state.selection.main.head, `The import of ${item.label} is missing.`, "warning")
        })
    }
    const about = item.documentation ?? (own.source === undefined && item.data === undefined ? undefined : null)
    return {
        label,
        // clangd marks with a dot what needs an import.
        displayLabel: item.label.replace(/^[ •]/, ""),
        detail: own.source ?? item.detail ?? item.labelDetails?.description,
        type: KINDS.split(" ")[item.kind ?? 0],
        sortText: item.sortText,
        commitCharacters: item.commitCharacters,
        section: own.source ? IMPORTS : undefined,
        apply,
        typed: own.source || front ? label : isSnippet ? undefined : inserted,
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

const rangeOf = ({ textEdit }: lsp.CompletionItem) => textEdit && ("range" in textEdit ? textEdit.range : textEdit.insert)

/** Without `isWanted`, only after a letter or a character for which the server wants to be asked. */
async function ask(context: CompletionContext, plugin: LSPPlugin, isWanted: boolean): Promise<Answer | null> {
    const { state, pos } = context
    const { client } = plugin
    const last = state.sliceDoc(pos - 1, pos)
    const isTrigger = client.serverCapabilities?.completionProvider?.triggerCharacters?.includes(last)
    if (!isWanted && !isTrigger && !/[\p{L}_$]/u.test(last)) return null
    client.sync()
    const params: lsp.CompletionParams = {
        textDocument: { uri: plugin.uri },
        position: plugin.toPosition(pos),
        context: !isWanted && isTrigger ? { triggerKind: BY_CHARACTER, triggerCharacter: last } : { triggerKind: INVOKED },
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
    const [line, word] = [state.doc.lineAt(pos), state.wordAt(pos) ?? { from: pos, to: pos }]
    const usual = editRange && ("insert" in editRange ? editRange.insert : editRange)
    const starts = items.map((item) => {
        const range = rangeOf(item) ?? usual
        return range ? line.from + range.start.character : word.from
    })
    // The list is about the name itself, also when some options start in front of it.
    const from = Math.max(...starts)
    const end = (usual ?? rangeOf(first))?.end
    const to = end ? Math.max(pos, line.from + end.character) : word.to
    const options = items.map((item, index) => {
        return optionOf(plugin, state.doc, item, itemDefaults, state.sliceDoc(starts[index], from))
    })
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
 * Where the user gives a new name, both of the latter would only be in the way.
 */
export function fitting<One extends Completion & { of: { source?: string } }>(
    options: readonly One[],
    word: string,
    canImport: boolean,
): One[] {
    const start = word.toLowerCase()
    const isImport = ({ of }: One) => of.source !== undefined
    const found = options.filter((option) => {
        if (!isImport(option)) return canImport || isMatch(option.label, word)
        return canImport && word !== "" && option.label.toLowerCase().startsWith(start)
    })
    if (!found.some(isImport)) return found
    return found.map((option) => (isImport(option) || isMatch(option.label, word) ? option : { ...option, section: OTHERS }))
}

/** The text in which the user has asked for the list. CodeMirror counts it as asked for until it is closed, also after other keys. */
let asked: Text | undefined

const openList: Command = (view) => {
    asked = view.state.doc
    return startCompletion(view)
}

/** A newer list, for exactly this place in this text. */
let renewed: { text: Text; at: number; result: CompletionResult } | undefined

/**
 * Many servers say that their list is not complete, and CodeMirror would turn it off after each key until the next one arrives.
 * So it stays, shows what fits, and is only replaced when the server knows something new.
 */
const complete: CompletionSource = async (context) => {
    const { view, state, pos } = context
    const plugin = view && LSPPlugin.get(view)
    if (!plugin) return null
    if (renewed?.text === state.doc && renewed.at === pos) return renewed.result
    stopRenewing()
    const isWanted = asked === state.doc
    const answer = await ask(context, plugin, isWanted)
    return answer && keep(answer, state, view, isWanted)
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
        const answer = plugin && (await ask(new CompletionContext(state, at, true, view), plugin, true))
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

interface Key {
    isTab: boolean
    /** What it does without a list. */
    otherwise: Command
}

/** A key that was pressed while the list was being replaced. */
let pressed: (Key & { view: EditorView; timer: ReturnType<typeof setTimeout> }) | undefined

function finish() {
    if (!pressed) return
    const { view, timer, isTab, otherwise } = pressed
    pressed = undefined
    clearTimeout(timer)
    if (hasNothing(view.state, isTab) || !acceptCompletion(view)) otherwise(view)
}

/** Whether enter can mean an entry of a list that has opened by itself: after a dot, and when a part of the entry is there. */
export function isBegun(before: string, label: string): boolean {
    const last = /\S*$/.exec(before)?.[0] ?? ""
    return /[\p{L}\p{N}_$.]$/u.test(last) || (last !== "" && label.startsWith(last))
}

/** Whether there is nothing to take: enter has to end the line then, and tab to indent it. Tab still takes the import of a whole name. */
function hasNothing(state: EditorState, isTab: boolean): boolean {
    const selected = selectedCompletion(state) as Option | null
    if (!selected) return false
    const { head } = state.selection.main
    const isThere = ({ typed }: Option) => typed !== undefined && state.sliceDoc(Math.max(0, head - typed.length), head) === typed
    if (isTab) return isThere(selected) && selected.of.source === undefined
    if (isThere(selected)) return true
    // Nobody has chosen the first one, which can be a longer name or belong to nothing that was typed.
    if (selectedCompletionIndex(state) !== 0) return false
    const before = state.sliceDoc(state.doc.lineAt(head).from, head)
    return (currentCompletions(state) as Option[]).some(isThere) || (asked !== state.doc && !isBegun(before, selected.label))
}

/** For a moment, CodeMirror takes nothing from a list that is still on screen. The key counts as soon as it does. */
const acceptOr =
    ({ isTab, otherwise }: Key): Command =>
    (view) => {
        if (hasNothing(view.state, isTab)) return closeCompletion(view) && otherwise(view)
        if (acceptCompletion(view)) return true
        if (completionStatus(view.state) !== "pending" || !view.dom.querySelector(".cm-tooltip-autocomplete")) return false
        pressed ??= { view, timer: setTimeout(finish, MAX_WAIT), isTab, otherwise }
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
            { key: "Tab", run: acceptOr({ isTab: true, otherwise: indentMore }) },
            { key: "Enter", run: acceptOr({ isTab: false, otherwise: insertNewlineAndIndent }) },
            { key: "Ctrl-Space", run: openList },
            { mac: "Alt-`", run: openList },
            { mac: "Alt-i", run: openList },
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
