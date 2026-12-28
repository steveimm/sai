import { Chunk } from "@codemirror/merge"
import { type EditorState, type Extension, Text } from "@codemirror/state"
import { Decoration, type DecorationSet, EditorView, ViewPlugin, type ViewUpdate } from "@codemirror/view"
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

/** Says who has changed a line last. The text can be another one than that of the commit, also because it is not saved. */
export function blameIn({ commits, lines }: Blame, before: Text) {
    let chunks: readonly Chunk[] = []
    return {
        compare(text: Text) {
            // The version of the commit always has a line break at its end here.
            const now = text.line(text.lines).length > 0 ? text.append(Text.of(["", ""])) : text
            chunks = Chunk.build(before, now, diffConfig)
        },
        /** Takes the start of the line. */
        of(position: number): string | undefined {
            const above = chunks.findLast(({ fromB }) => fromB <= position)
            if (above && position < above.toB) return "Not committed yet"
            const { number } = before.lineAt(above ? position - above.toB + above.toA : position)
            const commit = commits[lines[number - 1]]
            return commit && `${commit.subject}, ${commit.author} (${ageOf(commit.time)})`
        },
    }
}

const theme = EditorView.baseTheme({
    // It takes no room, or a wrapped line would get another row. The browser neither selects nor copies it, and does not read it out.
    ".cm-line[data-blame]::after": {
        content: 'attr(data-blame) / ""',
        display: "inline-block",
        contain: "layout",
        width: 0,
        verticalAlign: "top",
        textIndent: "4ch",
        whiteSpace: "pre",
        color: "var(--dim)",
        pointerEvents: "none",
    },
})

/** Shows it behind the line with the cursor. */
function show(blame: Blame, before: Text): Extension {
    const plugin = ViewPlugin.fromClass(
        class {
            decorations: DecorationSet
            private readonly blamed = blameIn(blame, before)
            private timer?: ReturnType<typeof setTimeout>

            constructor({ state }: EditorView) {
                this.blamed.compare(state.doc)
                this.decorations = this.mark(state)
            }

            update({ docChanged, state, view }: ViewUpdate) {
                if (docChanged) {
                    clearTimeout(this.timer)
                    this.timer = setTimeout(() => {
                        this.timer = undefined
                        this.blamed.compare(view.state.doc)
                        view.dispatch({})
                    }, PAUSE)
                }
                this.decorations = this.timer === undefined ? this.mark(state) : Decoration.none
            }

            destroy() {
                clearTimeout(this.timer)
            }

            private mark(state: EditorState): DecorationSet {
                const { from } = state.doc.lineAt(state.selection.main.head)
                const text = this.blamed.of(from)
                return text ? Decoration.set(Decoration.line({ attributes: { "data-blame": text } }).range(from)) : Decoration.none
            }
        },
        { decorations: ({ decorations }) => decorations },
    )
    return [plugin, theme]
}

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
