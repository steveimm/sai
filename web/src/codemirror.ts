import { closeBrackets, closeBracketsKeymap } from "@codemirror/autocomplete"
import { defaultKeymap, history, historyKeymap, indentWithTab } from "@codemirror/commands"
import {
    bracketMatching,
    foldGutter,
    foldKeymap,
    HighlightStyle,
    indentOnInput,
    LanguageDescription,
    syntaxHighlighting,
} from "@codemirror/language"
import { languages } from "@codemirror/language-data"
import { highlightSelectionMatches, search, searchKeymap } from "@codemirror/search"
import { EditorState, type Extension } from "@codemirror/state"
import { drawSelection, EditorView, highlightActiveLineGutter, highlightSpecialChars, keymap, lineNumbers } from "@codemirror/view"
import { tags } from "@lezer/highlight"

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
    ".cm-button": { border: "1px solid var(--line)", background: "none", fontSize: "var(--size)" },
})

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
    history(),
    indentOnInput(),
    bracketMatching(),
    closeBrackets(),
    search({ top: true }),
    keymap.of([...closeBracketsKeymap, ...defaultKeymap, ...searchKeymap, ...historyKeymap, ...foldKeymap, indentWithTab]),
    theme,
    syntaxHighlighting(highlighting),
]

/** The language of a file by its name. Each one is loaded when it is needed first. */
export async function languageOf(path: string): Promise<Extension> {
    const name = path.slice(path.lastIndexOf("/") + 1)
    return (await LanguageDescription.matchFilename(languages, name)?.load()) ?? []
}
