import { linter } from "@codemirror/lint"
import { hoverTooltips, signatureHelp } from "@codemirror/lsp-client"
import { type Extension, Prec } from "@codemirror/state"
import { keymap } from "@codemirror/view"
import { List, Over, State } from "./below.tsx"
import { codeMenu } from "./code-menu.ts"
import { none } from "./codemirror.ts"
import { completion } from "./completion.ts"
import type { Document } from "./documents.ts"
import { errorKeys } from "./errors.ts"
import { fixes, showFixes } from "./fixes.ts"
import { type OpenFile, serverFor } from "./language.ts"
import { below, ownerOf, setBelow } from "./languages.ts"
import { notes } from "./note.ts"
import { isOutside } from "./paths.ts"
import { renameSymbol } from "./rename.ts"
import { pointer, symbolKeys } from "./symbols.ts"
import { tokens } from "./tokens.ts"
import { tooltips } from "./tooltips.ts"

// Otherwise esc would only end the selection of the place that was opened from the list.
const changeKeys = [
    { key: "F2", run: renameSymbol },
    { key: "Mod-.", run: showFixes },
]
const keys = Prec.high(keymap.of([...errorKeys, ...symbolKeys, ...changeKeys]))
// The errors stand above the documentation, because their tooltip comes first.
const common = [linter(null), completion, hoverTooltips(), signatureHelp(), notes, pointer, fixes, codeMenu, keys, tokens, tooltips]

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
