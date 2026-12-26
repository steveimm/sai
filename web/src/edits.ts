import { isolateHistory } from "@codemirror/commands"
import { ChangeSet, Text } from "@codemirror/state"
import type * as lsp from "vscode-languageserver-protocol"
import { changesTo } from "./compare.ts"
import { type Document, documentAt, documents } from "./documents.ts"
import { offsetOf } from "./errors.ts"
import { pathOf, type Server } from "./language.ts"
import { askPart, ownerOf } from "./languages.ts"
import { isOutside } from "./paths.ts"
import { request } from "./server.ts"
import type { Save } from "./types/Save.ts"
import type { TextFile } from "./types/TextFile.ts"
import type { Together } from "./types/Together.ts"
import { unsaved } from "./unsaved.ts"

/** All edits are about the same text. Several at one place stay in their order. */
export function changesOf(text: Text, edits: readonly lsp.TextEdit[], separator = "\n"): ChangeSet {
    const changes = edits.map(({ range, newText }) => {
        const lines = newText.split(/\r?\n/)
        // Without a separator of its own, a carriage return is a part of each line, also of a new one.
        const insert = Text.of(separator === "\r" ? lines.map((line, index) => (index < lines.length - 1 ? `${line}\r` : line)) : lines)
        return { from: offsetOf(text, range.start), to: offsetOf(text, range.end), insert }
    })
    return ChangeSet.of(changes, text.length)
}

/** The edits of each file. sai says that it can only change texts, so a server sends nothing else. */
export function editsOf({ changes = {}, documentChanges }: lsp.WorkspaceEdit): Map<string, lsp.TextEdit[]> {
    const all: [string, readonly unknown[]][] = documentChanges
        ? documentChanges.map((change) => ("edits" in change ? [change.textDocument.uri, change.edits] : [change.kind, []]))
        : Object.entries(changes)
    const found = new Map<string, lsp.TextEdit[]>()
    for (const [uri, edits] of all) {
        const path = pathOf(uri)
        if (!path) throw new Error("This also creates, renames or deletes files, which is not possible here.")
        found.set(path, [...(found.get(path) ?? []), ...(edits as lsp.TextEdit[])])
    }
    return found
}

/** The new content of a file that is not open. */
export function changeFile(content: string, edits: lsp.TextEdit[]): string {
    // The server does not count the mark at the start.
    const mark = content.startsWith("\ufeff") ? "\ufeff" : ""
    const text = Text.of(content.slice(mark.length).split("\n"))
    return (
        mark +
        changesOf(text, edits, content.includes("\r\n") ? "\r" : "\n")
            .apply(text)
            .toString()
    )
}

const readFile = (path: string) => request<TextFile>("GET", "/api/file", { path })

/** A file with unsaved text that nothing has shown since the page was loaded is not known to the server yet. */
export async function openUnsaved(server: Server) {
    await Promise.all([...unsaved()].map(askPart))
    const isOwn = (path: string) => ownerOf(path)?.known === server.known && ownerOf(path)?.folder === server.folder
    const waiting = [...unsaved()].filter((path) => isOwn(path) && !server.isOpen(path)).map(documentAt)
    await Promise.all(waiting.map((document) => document.refresh()))
    for (const document of waiting) if (document.text()) server.open(document)
}

/**
 * Applies the changes that a server proposes: to the documents that are open, where they can be undone, and to all other files on disk.
 * When one of them cannot be changed, none is, and the error names it.
 */
export async function applyEdit(edit: lsp.WorkspaceEdit, server: Server) {
    const open: { document: Document; text: Text; changes: ChangeSet }[] = []
    const closed: { path: string; edits: lsp.TextEdit[] }[] = []
    for (const [path, edits] of editsOf(edit)) {
        if (isOutside(path)) throw new Error(`${path} is outside of this project.`)
        const document = documents().find((document) => document.path() === path)
        const text = document?.text()
        if (!document || !text) {
            if (unsaved().has(path)) throw new Error(`${path} has unsaved text that is not loaded.`)
            closed.push({ path, edits })
            continue
        }
        if (document.hasChanged() || document.isGone()) throw new Error(`${path} has changed on disk.`)
        // Without the server, the text is that on disk, for which the edits are.
        if (server.isOpen(path) ? !server.knows(document) : document.isUnsaved()) throw new Error(`${path} has changed in the meantime.`)
        open.push({ document, text, changes: changesOf(text, edits) })
    }

    const files = await Promise.all(
        closed.map(async ({ path, edits }): Promise<Save> => {
            const { text, hash } = await readFile(path)
            return { path, text: changeFile(text, edits), hash }
        }),
    )
    const late = open.find(({ document, text }) => document.text() !== text)
    if (late) throw new Error(`${late.document.path()} has changed in the meantime.`)
    if (files.length > 0) await request("POST", "/api/files/save", { files } satisfies Together)

    for (const { document, text, changes } of open) {
        const [wasSaved, now, view] = [!document.isUnsaved(), document.text() ?? text, server.viewOf(document)]
        // The user can have typed while the other files were written.
        const moved = now === text ? changes : changes.map(changesTo(text, now))
        if (view?.state.doc === now) view.dispatch({ changes: moved, annotations: isolateHistory.of("full") })
        else document.edit(moved.apply(now))
        // The other files are on disk already, and they belong together.
        if (wasSaved && open.length + files.length > 1) document.save()
    }
}
