import { linter } from "@codemirror/lint"
import { hoverTooltips, signatureHelp } from "@codemirror/lsp-client"
import { type Extension, Prec } from "@codemirror/state"
import { keymap } from "@codemirror/view"
import { List, RightClick, State } from "./below.tsx"
import { none } from "./codemirror.ts"
import { completion } from "./completion.ts"
import type { Document } from "./documents.ts"
import { errorKeys } from "./errors.ts"
import { type OpenFile, serverNamed } from "./language.ts"
import { below, serverOf, setBelow } from "./languages.ts"
import { notes } from "./note.ts"
import { isOutside } from "./paths.ts"
import { pointer, symbolKeys } from "./symbols.ts"
import { tokens } from "./tokens.ts"
import { tooltips } from "./tooltips.ts"

// Otherwise esc would only end the selection of the place that was opened from the list.
const keys = Prec.high(keymap.of([...errorKeys, ...symbolKeys]))
// The errors stand above the documentation, because their tooltip comes first.
const common = [linter(null), completion, hoverTooltips(), signatureHelp(), notes, pointer, keys, tokens, tooltips]

const extensions = new WeakMap<OpenFile, Extension>()

/** Connects a file with its language server. The result is always the same one for a file. */
export function featuresOf(document: Document): Extension {
    const known = serverOf(document.path())
    if (!known) return none
    const server = serverNamed(known)
    // A file of a library belongs to the server that has led there, and starts none.
    if (isOutside(document.path()) && server.state().type !== "ready") return none
    if (!below()) setBelow({ List, State, RightClick })
    const file = server.open(document)
    const extension = extensions.get(file) ?? [server.client.plugin(file.uri, file.languageId), common]
    extensions.set(file, extension)
    return extension
}
