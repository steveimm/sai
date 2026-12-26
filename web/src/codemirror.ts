import { defaultKeymap, history, historyKeymap, indentWithTab } from "@codemirror/commands"
import {
    bracketMatching,
    foldGutter,
    foldKeymap,
    HighlightStyle,
    indentOnInput,
    indentUnit,
    LanguageDescription,
    syntaxHighlighting,
} from "@codemirror/language"
import { languages } from "@codemirror/language-data"
import { highlightSelectionMatches, searchKeymap } from "@codemirror/search"
import { EditorState, type Extension, Prec, type Text } from "@codemirror/state"
import { drawSelection, EditorView, highlightActiveLineGutter, highlightSpecialChars, keymap, lineNumbers } from "@codemirror/view"
import { tags } from "@lezer/highlight"
import type { Document } from "./documents.ts"
import { languageIn, serverOf } from "./languages.ts"
import { nameIn } from "./paths.ts"
import type { Place } from "./tabs.ts"

/** The colors come from style.css, so they follow the system without a change here. */
const theme = EditorView.theme({
    "&": { height: "100%", color: "var(--text)", backgroundColor: "var(--background)", fontSize: "var(--size)" },
    "&.cm-focused": { outline: "none" },
    ".cm-scroller": { fontFamily: "var(--code-font)", lineHeight: "1.5" },
    ".cm-content": { caretColor: "var(--text)" },
    ".cm-cursor": { borderLeftColor: "var(--text)" },
    ".cm-gutters": { color: "var(--dim)", backgroundColor: "var(--background)", border: "none" },
    ".cm-activeLineGutter": { color: "var(--text)", backgroundColor: "transparent" },
    ".cm-foldPlaceholder": { color: "var(--dim)", backgroundColor: "var(--hover)", border: "none" },
    "&.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground, .cm-selectionBackground": {
        backgroundColor: "var(--selected)",
    },
    ".cm-selectionMatch, &.cm-focused .cm-matchingBracket": { backgroundColor: "var(--hover)", outline: "1px solid var(--line)" },
    ".cm-searchMatch": { backgroundColor: "transparent", outline: "1px solid var(--accent)" },
    ".cm-searchMatch-selected": { backgroundColor: "var(--selected)" },
    ".cm-panels": { color: "var(--text)", backgroundColor: "var(--background)", fontFamily: "var(--font)" },
    ".cm-panels.cm-panels-top": { borderBottom: "1px solid var(--line)" },
    ".cm-textfield": { border: "1px solid var(--line)", backgroundColor: "var(--background)", fontSize: "var(--size)" },
    ".cm-textfield:focus": { borderColor: "var(--accent)", outline: "none" },
    ".cm-button": { padding: "2px 8px", border: "1px solid var(--line)", borderRadius: 0, background: "none", fontSize: "var(--size)" },
    ".cm-button:hover": { background: "var(--hover)" },
    "&.cm-merge-a .cm-changedLine, .cm-deletedChunk": { backgroundColor: "var(--removed)" },
    "&.cm-merge-b .cm-changedLine": { backgroundColor: "var(--added)" },
    "&.cm-merge-a .cm-changedText, .cm-deletedChunk .cm-deletedText": { background: "var(--removed-text)" },
    "&.cm-merge-b .cm-changedText": { background: "var(--added-text)" },
    "&.cm-merge-a .cm-changedLineGutter, .cm-deletedLineGutter": { background: "var(--red)" },
    "&.cm-merge-b .cm-changedLineGutter": { background: "var(--green)" },
    ".cm-deletedChunk button.action": {
        padding: "0 8px",
        border: "1px solid var(--line)",
        borderRadius: 0,
        color: "var(--text)",
        background: "var(--background)",
        font: "var(--size) var(--font)",
    },
    // The package counts on this height until it can measure it.
    ".cm-collapsedLines": {
        height: "27px",
        padding: "0 12px",
        color: "var(--dim)",
        background: "var(--hover)",
        fontFamily: "var(--font)",
        lineHeight: "27px",
    },
    ".cm-collapsedLines:before, .cm-collapsedLines:after": { content: "none" },
})

/** Always the same one, so that a view can tell that nothing has changed. */
export const none: Extension = []

/** The words of the page for the line that the editor asks for. */
const phrases = { close: "Close", go: "Go" }

const highlighting = HighlightStyle.define([
    { tag: [tags.keyword, tags.modifier, tags.heading], color: "var(--code-keyword)" },
    { tag: [tags.string, tags.regexp], color: "var(--code-string)" },
    { tag: [tags.number, tags.bool, tags.atom, tags.escape], color: "var(--code-number)" },
    { tag: [tags.function(tags.variableName), tags.function(tags.propertyName), tags.link], color: "var(--code-function)" },
    { tag: [tags.typeName, tags.className, tags.namespace, tags.attributeName], color: "var(--code-type)" },
    { tag: [tags.operator, tags.tagName], color: "var(--code-operator)" },
    { tag: [tags.comment, tags.meta], color: "var(--code-comment)" },
    { tag: tags.strong, fontWeight: "bold" },
    { tag: tags.emphasis, fontStyle: "italic" },
])

/** What every view with code has in common. */
export const common: Extension = [
    lineNumbers(),
    foldGutter(),
    highlightActiveLineGutter(),
    highlightSpecialChars(),
    highlightSelectionMatches(),
    drawSelection(),
    EditorState.allowMultipleSelections.of(true),
    // As in VS Code, where a click with ctrl goes to the definition.
    EditorView.clickAddsSelectionRange.of((event) => event.altKey),
    history(),
    indentOnInput(),
    bracketMatching(),
    EditorState.phrases.of(phrases),
    keymap.of([...defaultKeymap, ...searchKeymap, ...historyKeymap, ...foldKeymap, indentWithTab]),
    theme,
    syntaxHighlighting(highlighting),
]

/** Goes to a place. Returns the effect that brings it into view. */
export function goToPlace(view: EditorView, { line, column = 1, length = 0 }: Place) {
    const { from, to } = view.state.doc.line(Math.max(1, Math.min(line, view.state.doc.lines)))
    const anchor = Math.min(from + Math.max(0, column - 1), to)
    const effects = EditorView.scrollIntoView(anchor, { y: "center" })
    view.dispatch({ selection: { anchor, head: Math.min(anchor + length, to) }, effects })
    return effects
}

/** Closes brackets while the user types. It comes later, because its package also has the completion, which is large. */
async function loadBrackets(): Promise<Extension> {
    const { closeBrackets, closeBracketsKeymap } = await import("@codemirror/autocomplete")
    return [closeBrackets(), Prec.high(keymap.of(closeBracketsKeymap))]
}

/** What was loaded for each language, and for files without one. */
const loaded = new Map<LanguageDescription | null, Promise<Extension>>()

/** The language of a file by its name. Each one is loaded when it is needed first, and is the same for all its files. */
export function languageOf(path: string): Promise<Extension> {
    const server = serverOf(path)
    const language =
        LanguageDescription.matchFilename(languages, nameIn(path)) ??
        (server ? LanguageDescription.matchLanguageName(languages, languageIn(server, path)) : null)
    let extension = loaded.get(language)
    if (!extension) {
        extension = Promise.all([language?.load() ?? none, loadBrackets()])
        loaded.set(language, extension)
        // The next file tries it again, such as after the connection was lost.
        extension.catch(() => loaded.delete(language))
    }
    return extension
}

/** What a language server does for a file. */
export async function featuresOf(document: Document): Promise<Extension> {
    if (!serverOf(document.path())) return none
    return (await import("./features.ts")).featuresOf(document)
}

/** How many lines tell how a file is indented. */
const INDENTATION_LINES = 1000

/** Tab adds what the file uses itself: the most common step between two lines, or four spaces in a file without any. */
export function indentationOf(text: Text): Extension {
    const counts = new Map<string, number>()
    let before = ""
    for (const line of text.iterLines(1, Math.min(text.lines, INDENTATION_LINES) + 1)) {
        const indentation = /^(\t+| +)(?=\S)/.exec(line)?.[0] ?? ""
        const step = indentation.startsWith("\t") ? "\t" : indentation.slice(before.length)
        if (step === "\t" || step.length > 1) counts.set(step, (counts.get(step) ?? 0) + 1)
        if (line.trim()) before = indentation
    }
    const [unit] = [...counts].reduce((most, next) => (next[1] > most[1] ? next : most), ["    ", 0])
    return indentUnit.of(unit)
}
