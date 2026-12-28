import { Chunk } from "@codemirror/merge"
import { EditorSelection, type EditorState, type Extension, StateEffect, StateField, Text } from "@codemirror/state"
import { EditorView, layer, RectangleMarker, ViewPlugin } from "@codemirror/view"
import { createMemo, createRoot, onCleanup } from "solid-js"
import { isOutside } from "../paths.ts"
import { connection, git, request } from "../server.ts"
import type { Blame } from "../types/Blame.ts"
import type { Location } from "../types/Location.ts"
import { none } from "./codemirror.ts"
import { diffConfig } from "./compare.ts"
import type { Document } from "./documents.ts"

/** What a line has behind its text, in pixels. */
const PADDING = 2
/** While the user types, the text is not compared, in milliseconds. */
const PAUSE = 300

const UNITS = [
    ["year", 365 * 24 * 60 * 60],
    ["month", 30 * 24 * 60 * 60],
    ["week", 7 * 24 * 60 * 60],
    ["day", 24 * 60 * 60],
    ["hour", 60 * 60],
    ["minute", 60],
] as const
const ages = new Intl.RelativeTimeFormat("en")

/** Such as "3 weeks ago". Both times are in seconds since 1970. */
export function ageOf(time: number, now = Date.now() / 1000): string {
    const [unit, length] = UNITS.find(([, length]) => now - time >= length) ?? []
    return unit ? ages.format(-Math.floor((now - time) / length), unit) : "now"
}

/** The version of the latest commit, and what differs from it. While the user types, that is out of date. */
interface Committed {
    blame: Blame
    text: Text
    chunks: readonly Chunk[]
    isCurrent: boolean
}

const setChunks = StateEffect.define<readonly Chunk[]>()

const committed = StateField.define<Committed | undefined>({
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
    const wait = () => {
        const { text, isCurrent } = view.state.field(committed) ?? {}
        clearTimeout(timer)
        if (!text || isCurrent) return
        timer = setTimeout(() => view.dispatch({ effects: setChunks.of(compareWith(text, view.state.doc)) }), PAUSE)
    }
    wait()
    return { update: ({ docChanged }) => docChanged && wait(), destroy: () => clearTimeout(timer) }
})

/** Who has changed the line at its start last. */
export function blameAt(state: EditorState, start: number): string | undefined {
    const { blame, text, chunks, isCurrent } = state.field(committed) ?? {}
    if (!blame || !text || !chunks || !isCurrent) return
    const above = chunks.findLast(({ fromB }) => fromB <= start)
    if (above && start < above.toB) return "Not committed yet"
    const { number } = text.lineAt(above ? start - above.toB + above.toA : start)
    const commit = blame.commits[blame.lines[number - 1]]
    return commit && `${commit.subject}, ${commit.author} (${ageOf(commit.time)})`
}

class Note extends RectangleMarker {
    readonly text: string

    constructor(text: string, { left, top, height }: RectangleMarker, width: number | null) {
        super("cm-blame", left, top, width, height)
        this.text = text
    }
    override eq(other: Note) {
        return super.eq(other) && other.text === this.text
    }
    override draw() {
        const note = super.draw()
        note.textContent = this.text
        return note
    }
    override update(note: HTMLElement, before: Note) {
        note.textContent = this.text
        return super.update(note, before)
    }
}

/** Behind the line with the cursor. It is no part of the text, so nothing moves because of it, but the user can scroll to its end. */
const notes = layer({
    above: true,
    update: ({ docChanged, selectionSet, startState, state }) =>
        docChanged || selectionSet || startState.field(committed) !== state.field(committed),
    markers(view) {
        const { from, to } = view.state.doc.lineAt(view.state.selection.main.head)
        const text = blameAt(view.state, from)
        if (!text) return []
        const { offsetLeft, offsetWidth } = view.contentDOM
        // A wrapped text does not scroll to the side, so the note ends with it.
        const widthAt = (left: number) => (view.lineWrapping ? Math.max(0, offsetLeft + offsetWidth - PADDING - left) : null)
        return RectangleMarker.forRange(view, "", EditorSelection.cursor(to)).map((end) => new Note(text, end, widthAt(end.left)))
    },
})

const theme = EditorView.baseTheme({
    ".cm-blame": {
        alignContent: "center",
        overflow: "hidden",
        paddingRight: "2ch",
        color: "var(--dim)",
        textIndent: "4ch",
        textOverflow: "ellipsis",
        whiteSpace: "pre",
        pointerEvents: "none",
    },
})

const show = (blame: Blame, text: Text): Extension => [committedAs(blame, text), follow, notes, theme]

/** Only a new commit can change the answer. */
const commit = createRoot(() => createMemo(() => (git()?.isHidden ? undefined : git()?.commit)))

/** What git has said last about each file. */
const known = new WeakMap<Document, { key: string; extension: Extension }>()

export async function blameOf(document: Document): Promise<Extension> {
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
    const blame = await request<Blame>("GET", "/api/blame", { path } satisfies Location, cancel).catch(() => undefined)
    if (!blame) return none
    const extension = blame.lines.length > 0 ? show(blame, document.linesOf(blame.text)) : none
    known.set(document, { key, extension })
    return extension
}
