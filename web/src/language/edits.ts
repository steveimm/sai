import { isolateHistory } from "@codemirror/commands"
import { ChangeSet, Text } from "@codemirror/state"
import type * as lsp from "vscode-languageserver-protocol"
import { changesTo } from "../editor/compare.ts"
import { contentOf, type Document, documentAt, documentOf, stringOf, type Version } from "../editor/documents.ts"
import { unsaved } from "../editor/unsaved.ts"
import { isOutside } from "../paths.ts"
import { request } from "../server.ts"
import type { Opening } from "../types/Opening.ts"
import type { Save } from "../types/Save.ts"
import type { TextFile } from "../types/TextFile.ts"
import type { Together } from "../types/Together.ts"
import { offsetOf } from "./errors.ts"
import { type Known, pathOf, type Server } from "./language.ts"
import { askPart, ownerOf } from "./languages.ts"

/** How often a server is asked for the same edit. It names other files the second time only when something has changed. */
const MAX_TRIES = 3

/** All edits are about the same text. Several at one place stay in their order. What cannot be about this text is refused. */
export function changesOf(text: Text, edits: readonly lsp.TextEdit[]): ChangeSet {
    const isInside = ({ line, character }: lsp.Position) => line < text.lines && character <= text.line(line + 1).length
    if (!edits.every(({ range }) => isInside(range.start) && isInside(range.end))) {
        throw new Error("The server names a place that does not exist.")
    }
    const changes = edits.map(({ range, newText }) => {
        return { from: offsetOf(text, range.start), to: offsetOf(text, range.end), insert: Text.of(newText.split(/\r?\n/)) }
    })
    const inOrder = changes.toSorted((one, other) => one.from - other.from || one.to - other.to)
    if (inOrder.some(({ from }, index) => index > 0 && from < inOrder[index - 1].to)) {
        throw new Error("The server wants to change the same place twice.")
    }
    return ChangeSet.of(changes, text.length)
}

/** The edits of each file. sai says that it can only change texts, so a server sends nothing else. */
export function editsOf({ changes = {}, documentChanges }: lsp.WorkspaceEdit, known: Known = new Map()): Map<string, lsp.TextEdit[]> {
    type Change = { uri: string; version?: number | null; edits: readonly unknown[] }
    const all: Change[] = documentChanges
        ? documentChanges.map((change) => ("edits" in change ? { ...change.textDocument, edits: change.edits } : { uri: "", edits: [] }))
        : Object.entries(changes).map(([uri, edits]) => ({ uri, edits }))
    const found = new Map<string, lsp.TextEdit[]>()
    for (const { uri, version, edits } of all) {
        const path = pathOf(uri)
        if (!path) throw new Error("This also creates, renames or deletes files, which is not possible here.")
        if (version != null && version !== (known.get(path)?.version ?? version)) throw hasChanged(path)
        found.set(path, [...(found.get(path) ?? []), ...(edits as lsp.TextEdit[])])
    }
    return found
}

const hasChanged = (path: string) => new Error(`${path} has changed in the meantime.`)

/** A file with unsaved text that nothing has shown since the page was loaded is not known to the server yet. */
export async function openUnsaved(server: Server) {
    await Promise.all([...unsaved()].map(askPart))
    const isOwn = (path: string) => ownerOf(path)?.known === server.known && ownerOf(path)?.folder === server.folder
    const waiting = [...unsaved()].filter((path) => isOwn(path) && !server.isOpen(path)).map(documentAt)
    await Promise.all(waiting.map((document) => document.refresh()))
    for (const document of waiting) if (document.text()) server.open(document)
}

/**
 * Applies the changes for which `ask` asks a server: to the documents that are open, where they can be undone, and to all other files
 * on disk. When one of them cannot be changed, none is, and the error names it.
 *
 * A place in a file counts only for the text for which it was made, and nobody knows what a server has read from the disk, or when.
 * So it gets the text of each file that it wants to change, and is asked again. Its answer counts when none has changed since then.
 */
export async function applyEdit(server: Server, ask: () => Promise<lsp.WorkspaceEdit | null | undefined>, refusal: string) {
    const closed = new Map<string, Version>()
    const read = async (path: string): Promise<Text> => {
        if (isOutside(path)) throw new Error(`${path} is outside of this project.`)
        const text = documentOf(path)?.text()
        if (text) return text
        if (unsaved().has(path)) throw new Error(`${path} has unsaved text that is not loaded.`)
        const file = await request<TextFile>("GET", "/api/file", { path, known: "", isWanted: false } satisfies Opening)
        const version = { hash: file.hash, content: contentOf(file.text ?? "") }
        closed.set(path, version)
        return version.content.text
    }
    try {
        for (let tries = 0; tries < MAX_TRIES; tries++) {
            server.client.sync()
            const known = server.texts()
            const edit = await ask()
            if (!edit) throw new Error(refusal)
            const edits = editsOf(edit, known)
            const missing = [...edits.keys()].filter((path) => !known.has(path))
            if (missing.length === 0) return await change(server, edits, known, closed)
            const texts = await Promise.all(missing.map(read))
            missing.forEach((path, index) => {
                server.lend(path, texts[index])
            })
        }
        throw new Error("The files have changed in the meantime.")
    } finally {
        server.takeBack()
    }
}

async function change(server: Server, edits: Map<string, lsp.TextEdit[]>, known: Known, closed: Map<string, Version>) {
    const open: { document: Document; text: Text; changes: ChangeSet }[] = []
    const files: Save[] = []
    const now = server.texts()
    for (const [path, own] of edits) {
        const [text, document, version] = [known.get(path)?.doc as Text, documentOf(path), closed.get(path)]
        if (isOutside(path)) throw new Error(`${path} is outside of this project.`)
        if (document?.hasChanged() || document?.isGone()) throw new Error(`${path} has changed on disk.`)
        const isSame = now.get(path)?.doc === text && (document ? document.text() : version?.content.text) === text
        if (!isSame) throw hasChanged(path)
        // For a server, such a line has ended there.
        if (/\r(?!\n|$)/.test(text.toString())) throw new Error(`${path} has a carriage return within a line.`)
        const changes = changesOf(text, own)
        if (document) open.push({ document, text, changes })
        else if (version) files.push({ path, text: stringOf({ ...version.content, text: changes.apply(text) }), hash: version.hash })
    }
    if (files.length > 0) await request("POST", "/api/files/save", { files } satisfies Together)

    const saves = open.map(async ({ document, text, changes }) => {
        const [wasSaved, now, view] = [!document.isUnsaved(), document.text() ?? text, server.viewOf(document)]
        // The user can have typed while the other files were written.
        const moved = now === text ? changes : changes.map(changesTo(text, now))
        if (view?.state.doc === now) view.dispatch({ changes: moved, annotations: isolateHistory.of("full") })
        else document.edit(moved.apply(now))
        // The other files are on disk already, and they belong together.
        if (!wasSaved || open.length + files.length === 1) return
        await document.save()
        if (document.error() || document.hasChanged()) throw new Error(`${document.path()} was changed, but could not be saved.`)
    })
    await Promise.all(saves)
}
