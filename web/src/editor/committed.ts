import { Chunk } from "@codemirror/merge"
import { type Extension, StateEffect, StateField, Text } from "@codemirror/state"
import { ViewPlugin } from "@codemirror/view"
import { createMemo, createRoot, onCleanup } from "solid-js"
import { isOutside } from "../paths.ts"
import { connection, git, request } from "../server.ts"
import type { Blame } from "../types/Blame.ts"
import type { Location } from "../types/Location.ts"
import { none } from "./codemirror.ts"
import { diffConfig } from "./compare.ts"
import type { Document } from "./documents.ts"

/** While the user types, the text is not compared, in milliseconds. */
const PAUSE = 300

/** The version of the latest commit, and what differs from it. While the user types, that is out of date. */
interface Committed {
    blame: Blame
    text: Text
    chunks: readonly Chunk[]
    isCurrent: boolean
}

const setChunks = StateEffect.define<readonly Chunk[]>()

export const committed = StateField.define<Committed | undefined>({
    create: () => undefined,
    update(value, { docChanged, effects }) {
        const chunks = effects.find((effect) => effect.is(setChunks))?.value
        if (!value || !(chunks || docChanged)) return value
        return { ...value, chunks: chunks ?? value.chunks, isCurrent: chunks !== undefined }
    },
})

function compareWith(before: Text, text: Text): readonly Chunk[] {
    // The version of the commit always has a line break at its end here.
    const now = text.line(text.lines).length > 0 ? text.append(Text.of(["", ""])) : text
    return Chunk.build(before, now, diffConfig)
}

export const committedAs = (blame: Blame, text: Text): Extension =>
    committed.init(({ doc }) => ({ blame, text, chunks: compareWith(text, doc), isCurrent: true }))

/** Compares again when the user has stopped typing. */
const follow = ViewPlugin.define((view) => {
    let timer: ReturnType<typeof setTimeout> | undefined
    const compare = () => {
        // Another commit can have come in the meantime.
        const { text, isCurrent } = view.state.field(committed) ?? {}
        if (text && !isCurrent) view.dispatch({ effects: setChunks.of(compareWith(text, view.state.doc)) })
    }
    const wait = () => {
        clearTimeout(timer)
        timer = setTimeout(compare, PAUSE)
    }
    wait()
    return { update: ({ docChanged }) => docChanged && wait(), destroy: () => clearTimeout(timer) }
})

/** Only a new commit can change the answer. */
const commit = createRoot(() => createMemo(() => (git()?.isHidden ? undefined : git()?.commit)))

/** What git has said last about each file. */
const known = new WeakMap<Document, { key: string; extension: Extension }>()

export async function committedOf(document: Document): Promise<Extension> {
    const [path, now] = [document.path(), commit()]
    // After a lost connection, it is asked again.
    connection()
    if (!now || isOutside(path) || document.isTooLarge()) return none
    const key = `${now} ${path}`
    const last = known.get(document)
    if (last?.key === key) return last.extension

    // With a long history, git can take seconds.
    const cancel = new AbortController()
    onCleanup(() => cancel.abort())
    const blame = await request<Blame | null>("GET", "/api/blame", { path } satisfies Location, cancel).catch(() => undefined)
    if (blame === undefined) return none
    const extension = blame ? [committedAs(blame, document.linesOf(blame.text)), follow] : none
    known.set(document, { key, extension })
    return extension
}
