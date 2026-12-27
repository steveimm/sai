import { linter } from "@codemirror/lint"
import { hoverTooltips, signatureHelp } from "@codemirror/lsp-client"
import { Compartment, type Extension, Prec } from "@codemirror/state"
import { type Command, keymap } from "@codemirror/view"
import { menuItems } from "../editor/code-menu.ts"
import { none } from "../editor/codemirror.ts"
import type { Document } from "../editor/documents.ts"
import { mod } from "../page/keys.ts"
import { isOutside } from "../paths.ts"
import { List, Over, State } from "./below.tsx"
import { completion } from "./completion.ts"
import { errorKeys } from "./errors.ts"
import { fixes, showFixes } from "./fixes.ts"
import { type OpenFile, serverFor } from "./language.ts"
import { below, ownerOf, setBelow } from "./languages.ts"
import { notes } from "./note.ts"
import { renameSymbol } from "./rename.ts"
import { findReferences, goToDefinition, pointer, symbolKeys, wordAt } from "./symbols.ts"
import { tokens } from "./tokens.ts"
import { tooltips } from "./tooltips.ts"

const parameters = new Compartment()

/** The package has no other way to close them. */
const closeParameters: Command = (view) => {
    if (!view.dom.querySelector(".cm-lsp-signature-tooltip")) return false
    view.dispatch({ effects: parameters.reconfigure([]) })
    view.dispatch({ effects: parameters.reconfigure(signatureHelp()) })
    return true
}

// Otherwise esc would only end the selection of the place that was opened from the list.
const changeKeys = [
    { key: "F2", run: renameSymbol },
    { key: "Mod-.", run: showFixes },
    { key: "Escape", run: closeParameters },
]
const keys = Prec.high(keymap.of([...errorKeys, ...changeKeys, ...symbolKeys]))
const items = menuItems.of((view, at) => {
    if (!wordAt(view, at)) return []
    const symbol = [
        { name: "Go to definition", shortcut: "f12", run: () => goToDefinition(view) },
        { name: "Find references", shortcut: "shift+f12", run: () => findReferences(view) },
    ]
    const change = [
        { name: "Rename", shortcut: "f2", run: () => renameSymbol(view) },
        { name: "Fix", shortcut: `${mod}+.`, run: () => showFixes(view) },
    ]
    return view.state.readOnly ? symbol : [...symbol, ...change]
})
// The errors stand above the documentation, because their tooltip comes first.
const common = [
    linter(null),
    completion,
    hoverTooltips(),
    parameters.of(signatureHelp()),
    notes,
    pointer,
    fixes,
    items,
    keys,
    tokens,
    tooltips,
]

const extensions = new WeakMap<OpenFile, Extension>()

/** Connects a file with its language server. The result is always the same one for a file. */
export function featuresOf(document: Document): Extension {
    const owner = ownerOf(document.path())
    if (!owner) return none
    const server = serverFor(owner.known, owner.folder)
    // A file of a library belongs to the server that has led there, and starts none.
    if (isOutside(document.path()) && server.state().type !== "ready") return none
    if (!below()) setBelow({ List, State, Over })
    const file = server.open(document)
    const extension = extensions.get(file) ?? [server.client.plugin(file.uri, file.languageId), common]
    extensions.set(file, extension)
    return extension
}
