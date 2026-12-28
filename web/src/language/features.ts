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
import { errorKeys, problems } from "./errors.ts"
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

/** The entries of the menu for the word below the pointer. */
const itemsOfWord = (items: { name: string; shortcut: string; run: Command }[]) =>
    menuItems.of((view, at) => (wordAt(view, at) ? items.map(({ run, ...item }) => ({ ...item, run: () => run(view) })) : []))

const symbolItems = itemsOfWord([
    { name: "Go to definition", shortcut: "f12", run: goToDefinition },
    { name: "Find references", shortcut: "shift+f12", run: findReferences },
])
// Otherwise esc would only end the selection of the place that was opened from the list.
const keys = Prec.high(keymap.of([...errorKeys, { key: "Escape", run: closeParameters }, ...symbolKeys]))
// The errors stand above the documentation, because their tooltip comes first.
const common = [
    linter(null),
    problems,
    completion,
    hoverTooltips(),
    parameters.of(signatureHelp()),
    notes,
    pointer,
    symbolItems,
    keys,
    tokens,
    tooltips,
]
/** What a server changes by itself, which can be in several files. */
const changes = [
    fixes,
    itemsOfWord([
        { name: "Rename", shortcut: "f2", run: renameSymbol },
        { name: "Fix", shortcut: `${mod}+.`, run: showFixes },
    ]),
    Prec.high(
        keymap.of([
            { key: "F2", run: renameSymbol },
            { key: "Mod-.", run: showFixes },
        ]),
    ),
]

const extensions = new WeakMap<OpenFile, Extension>()

/** Connects a file with its language server. The result is always the same one for a file. */
export function featuresOf(document: Document): Extension {
    const owner = ownerOf(document.path())
    if (!owner) return none
    const server = serverFor(owner.known, owner.folder)
    // A file outside starts no server, and no rename or fix reaches it.
    const isOwn = !isOutside(document.path())
    if (!isOwn && server.state().type !== "ready") return none
    if (!below()) setBelow({ List, State, Over })
    const file = server.open(document)
    const extension = extensions.get(file) ?? [server.client.plugin(file.uri, file.languageId), common, isOwn ? changes : none]
    extensions.set(file, extension)
    return extension
}
