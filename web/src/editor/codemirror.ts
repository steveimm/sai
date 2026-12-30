import {
    addCursorAbove,
    addCursorBelow,
    copyLineDown,
    copyLineUp,
    defaultKeymap,
    history,
    historyKeymap,
    indentWithTab,
} from "@codemirror/commands"
import {
    bracketMatching,
    foldGutter,
    foldKeymap,
    HighlightStyle,
    indentOnInput,
    indentUnit,
    syntaxHighlighting,
} from "@codemirror/language"
import {
    closeSearchPanel,
    findNext,
    findPrevious,
    gotoLine,
    highlightSelectionMatches,
    openSearchPanel,
    selectSelectionMatches,
} from "@codemirror/search"
import { Compartment, EditorState, type Extension, type Text } from "@codemirror/state"
import {
    type Command,
    drawSelection,
    EditorView,
    highlightActiveLineGutter,
    highlightSpecialChars,
    type KeyBinding,
    keymap,
    lineNumbers,
} from "@codemirror/view"
import { tags } from "@lezer/highlight"
import { askPart, serverOf, setServed } from "../language/languages.ts"
import type { Place } from "../page/tabs.ts"
import type { Document } from "./documents.ts"
import { scrollMarks } from "./scroll-marks.ts"
import { isWrapping } from "./wrapping.ts"

/** The colors come from style.css, so they change between light and dark without a change here. */
const theme = EditorView.theme({
    "&": { height: "100%", color: "var(--text)", backgroundColor: "var(--background)", fontSize: "var(--size)" },
    "&.cm-focused": { outline: "none" },
    ".cm-scroller": { fontFamily: "var(--code-font)", lineHeight: "1.5" },
    ".cm-content": { marginRight: "var(--scroll-bar)", caretColor: "var(--text)" },
    ".cm-mergeView & .cm-content": { marginRight: 0 },
    ".cm-cursor": { borderLeftColor: "var(--text)" },
    // Firefox works for each frame of an animation, so the cursor stands still when nothing has happened for a while.
    "&.cm-focused > .cm-scroller > .cm-cursorLayer": { animationIterationCount: "10" },
    ".cm-gutters": { color: "var(--dim)", backgroundColor: "var(--background)", border: "none" },
    ".cm-mergeView & .cm-lineNumbers .cm-gutterElement": { minWidth: "max(20px, calc(var(--digits, 0) * 1ch + 8px))" },
    ".cm-activeLineGutter": { color: "var(--text)", backgroundColor: "transparent" },
    ".cm-foldPlaceholder": { color: "var(--dim)", backgroundColor: "var(--hover)", border: "none" },
    "&.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground, .cm-selectionBackground": {
        backgroundColor: "var(--selection)",
    },
    ".cm-selectionMatch, &.cm-focused .cm-matchingBracket": { backgroundColor: "var(--same)", outline: "1px solid var(--same)" },
    ".cm-searchMatch, .cm-searchMatch-selected": { backgroundColor: "transparent", outline: "1px solid var(--accent)" },
    ".cm-panels .caption": { margin: "0 6px", whiteSpace: "nowrap", fontVariantNumeric: "tabular-nums" },
    ".cm-panels": { color: "var(--text)", backgroundColor: "var(--background)", fontFamily: "var(--font)" },
    ".cm-panels.cm-panels-top": { borderBottom: "1px solid var(--line)" },
    ".cm-panels.cm-panels-bottom": { borderTop: "1px solid var(--line)" },
    ".cm-textfield": { border: "1px solid var(--line)", backgroundColor: "var(--background)", fontSize: "var(--size)" },
    ".cm-textfield:focus": { borderColor: "var(--accent)", outline: "none" },
    ".cm-button": { padding: "2px 8px", border: "1px solid var(--line)", borderRadius: 0, background: "none", fontSize: "var(--size)" },
    ".cm-button:hover": { background: "var(--hover)" },
    ".cm-dialog": { padding: "4px 28px 4px 12px", "& label": { fontSize: "inherit" } },
    ".cm-dialog-close": { top: "4px", right: "12px", color: "var(--dim)", fontSize: "18px", lineHeight: 1 },
    // Below the selection, which is drawn behind the text and would be covered by a line with a color.
    "&.cm-merge-a .cm-changedLine, &.cm-merge-b .cm-changedLine": { position: "relative", backgroundColor: "transparent" },
    ".cm-changedLine::before": { content: "''", position: "absolute", zIndex: -10, inset: 0 },
    "&.cm-merge-a .cm-changedLine::before, .cm-deletedChunk": { backgroundColor: "var(--removed)" },
    "&.cm-merge-b .cm-changedLine::before": { backgroundColor: "var(--added)" },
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
    // In one column, the middle of a very long deletion.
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

/** What stands for the same as in name-colors.ts has the same color. */
const highlighting = HighlightStyle.define([
    { tag: [tags.keyword, tags.modifier, tags.processingInstruction, tags.self, tags.heading], color: "var(--code-keyword)" },
    { tag: [tags.string, tags.regexp], color: "var(--code-string)" },
    { tag: [tags.number, tags.bool, tags.atom, tags.escape], color: "var(--code-constant)" },
    { tag: [tags.variableName, tags.propertyName], color: "var(--code-variable)" },
    {
        tag: [tags.function(tags.variableName), tags.function(tags.propertyName), tags.tagName, tags.link],
        color: "var(--code-function)",
    },
    { tag: [tags.typeName, tags.className, tags.namespace, tags.attributeName], color: "var(--code-type)" },
    { tag: [tags.macroName, tags.meta, tags.labelName, tags.special(tags.variableName)], color: "var(--code-macro)" },
    { tag: tags.operator, color: "var(--code-operator)" },
    { tag: tags.comment, color: "var(--code-comment)" },
    { tag: tags.strong, fontWeight: "bold" },
    { tag: tags.emphasis, fontStyle: "italic" },
])

/** Ends there also when it can do nothing, or the next one with this key would run, such as at the first line. */
const only =
    (command: Command): Command =>
    (view) =>
        command(view) || true

/**
 * As in VS Code on Linux, where many desktops take ctrl+alt with an arrow for themselves, and on macOS.
 * No key is only for Linux, because Firefox can be set to name another system.
 */
const lineKeys: KeyBinding[] = [
    { key: "Shift-Alt-ArrowUp", mac: "Cmd-Alt-ArrowUp", run: only(addCursorAbove) },
    { key: "Shift-Alt-ArrowDown", mac: "Cmd-Alt-ArrowDown", run: only(addCursorBelow) },
    { key: "Ctrl-Shift-Alt-ArrowUp", mac: "Shift-Alt-ArrowUp", run: only(copyLineUp) },
    { key: "Ctrl-Shift-Alt-ArrowDown", mac: "Shift-Alt-ArrowDown", run: only(copyLineDown) },
]

/** Count presses while the switches load. They belong only to the selection that had the focus. */
const pending = new WeakMap<EditorState["selection"], number>()
const addSelection: Command = (view) => {
    const { doc, selection } = view.state
    const count = pending.get(selection) ?? 0
    pending.set(selection, count + 1)
    if (!count) {
        void import("./switches.tsx").then(({ addSelection }) => {
            const presses = pending.get(selection) ?? 0
            pending.delete(selection)
            if (!view.hasFocus || view.state.doc !== doc || view.state.selection !== selection) return
            for (let i = 0; i < presses; i++) addSelection(view)
        })
    }
    return true
}

const searchKeys: KeyBinding[] = [
    { key: "Mod-f", run: openSearchPanel, scope: "editor search-panel" },
    { key: "F3", run: findNext, shift: findPrevious, scope: "editor search-panel", preventDefault: true },
    { key: "Mod-g", run: findNext, shift: findPrevious, scope: "editor search-panel", preventDefault: true },
    { key: "Escape", run: closeSearchPanel, scope: "editor search-panel" },
    { key: "Mod-Shift-l", run: selectSelectionMatches },
    { key: "Mod-Alt-g", run: gotoLine },
    { key: "Mod-d", run: addSelection },
]

const wrapping = new Compartment()

/** Wraps long lines or not, as the user has chosen. */
export function wrap(view: EditorView) {
    const extension = isWrapping() ? EditorView.lineWrapping : none
    if (wrapping.get(view.state) !== extension) view.dispatch({ effects: wrapping.reconfigure(extension) })
}

/** What every view with code has in common. */
export const common: Extension = [
    wrapping.of(none),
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
    scrollMarks,
    // Below the scroll bar, nobody would see the cursor.
    EditorView.scrollMargins.of(() => ({ right: 15 })),
    EditorState.phrases.of(phrases),
    keymap.of([...lineKeys, ...defaultKeymap, ...searchKeys, ...historyKeymap, ...foldKeymap, indentWithTab]),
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

/** What a file needs because of its name, such as its language. It comes later, because it is large. */
export async function syntaxOf(path: string): Promise<Extension> {
    return (await import("./syntaxes.ts")).syntaxOf(path)
}

/** What a language server does for a file. */
export async function featuresOf(document: Document): Promise<Extension> {
    const path = document.path()
    if (!serverOf(path)) return none
    const isTooLarge = document.isTooLarge()
    setServed(path, !isTooLarge)
    if (isTooLarge) return none
    const [{ featuresOf }] = await Promise.all([import("../language/features.ts"), askPart(path)])
    return featuresOf(document)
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
