import { isolateHistory } from "@codemirror/commands"
import { diff, goToNextChunk, unifiedMergeView } from "@codemirror/merge"
import { Compartment, EditorState, type Extension, type StateEffect, type Text } from "@codemirror/state"
import { EditorView } from "@codemirror/view"
import { createEffect, createMemo, type JSX, Match, onMount, Show, Switch, untrack } from "solid-js"
import { common, indentationOf, languageOf, none } from "./codemirror.ts"
import { type Document, documentAt } from "./documents.ts"
import { selectedTab, target } from "./tabs.ts"

/** What the editor has to restore when the user comes back to a file. */
interface Place {
    state: EditorState
    scroll?: StateEffect<unknown>
}

const language = new Compartment()
const comparison = new Compartment()

/** Shows what is on disk above each place where the text differs. */
function compareWith(original: Text): Extension {
    const load = (kind: "accept" | "reject", run: (event: MouseEvent) => void) => {
        const button = document.createElement("button")
        button.textContent = "Load"
        button.className = "action"
        button.hidden = kind === "accept"
        button.onmousedown = run
        return button
    }
    return unifiedMergeView({ original, mergeControls: load })
}

/** Replaces only what differs, so the cursor and the lines on screen stay where they are. */
function follow(view: EditorView, text: Text) {
    const parts = diff(view.state.doc.toString(), text.toString(), { scanLimit: 500, timeout: 200 })
    const changes = parts.map(({ fromA, toA, fromB, toB }) => ({ from: fromA, to: toA, insert: text.slice(fromB, toB) }))
    view.dispatch({ changes, annotations: isolateHistory.of("full") })
}

function Notices(props: { document: Document }) {
    const Warning = (warning: { children: JSX.Element }) => <div class="notice warning">■ {warning.children}</div>
    const save = () => (
        <button type="button" class="action" onClick={() => props.document.save()}>
            Save
        </button>
    )
    const load = () => (
        <button type="button" class="action" onClick={() => props.document.load()}>
            Load
        </button>
    )
    return (
        <>
            <Show when={props.document.error()}>
                <div class="notice error">✗ {props.document.error()}</div>
            </Show>
            <Show when={!props.document.isKept()}>
                <Warning>The browser has no room to keep the unsaved text.</Warning>
            </Show>
            <Switch>
                <Match when={props.document.isGone()}>
                    <Warning>The file is no longer on disk. {save()}</Warning>
                </Match>
                <Match when={props.document.hasChanged()}>
                    <Warning>
                        The file has changed on disk.{" "}
                        <button type="button" class="action" onClick={() => props.document.compare()}>
                            Compare
                        </button>
                        {load()}
                    </Warning>
                </Match>
                <Match when={props.document.compared()}>
                    <Warning>
                        The file has changed on disk. {save()}
                        {load()}
                    </Warning>
                </Match>
            </Switch>
        </>
    )
}

/** Shows the file of the selected tab. One editor serves all of them, with a state for each. */
export default function Editor() {
    let container!: HTMLDivElement
    // While a diff is selected, this view is hidden and keeps its file.
    const current = createMemo<Document | undefined>((before) => {
        const tab = selectedTab()
        return tab?.kind === "file" ? documentAt(tab.path) : before
    })

    onMount(() => {
        const view = new EditorView({ parent: container })
        const places = new WeakMap<Document, Place>()
        let shown: Document | undefined
        let scroll: Place["scroll"]
        // A hidden editor has no scroll position, so it is too late to ask for it when another file is shown.
        view.scrollDOM.addEventListener("scroll", () => {
            if (container.offsetParent) scroll = view.scrollSnapshot()
        })

        const listener = EditorView.updateListener.of((update) => {
            if (!update.docChanged) return
            scroll = scroll?.map(update.changes)
            shown?.edit(update.state.doc)
        })
        const show = (document: Document, text: Text) => {
            if (shown) places.set(shown, { state: view.state, scroll })
            shown = document
            const extensions = [common, indentationOf(text), language.of(none), comparison.of(none), listener]
            const place: Place = places.get(document) ?? { state: EditorState.create({ doc: text, extensions }) }
            view.setState(place.state)
            scroll = place.scroll
            if (scroll) view.dispatch({ effects: scroll })
        }
        const configure = (part: Compartment, extension: Extension) => {
            if (part.get(view.state) !== extension) view.dispatch({ effects: part.reconfigure(extension) })
        }

        createEffect(() => {
            const document = current()
            const text = document?.text()
            if (!document || !text) return
            if (document !== shown) show(document, text)
            if (view.state.doc !== text) follow(view, text)
        })
        createEffect(() => {
            const document = current()
            if (!document?.text()) return
            const path = document.path()
            languageOf(path).then((extension) => {
                if (shown === document && untrack(document.path) === path) configure(language, extension)
            })
        })
        createEffect(() => {
            const original = current()?.compared()
            configure(comparison, original ? compareWith(original) : none)
            if (original) goToNextChunk(view)
        })

        let reached: ReturnType<typeof target>
        createEffect(() => {
            const [goal, document] = [target(), current()]
            if (!goal || goal === reached || goal.tab.kind !== "file" || goal.tab.path !== document?.path() || !document.text()) return
            reached = goal
            if (goal.line !== undefined) {
                const { from } = view.state.doc.line(Math.max(1, Math.min(goal.line, view.state.doc.lines)))
                view.dispatch({ selection: { anchor: from }, effects: EditorView.scrollIntoView(from, { y: "center" }) })
            }
            view.focus()
        })
    })

    return (
        <>
            <Show when={current()}>{(document) => <Notices document={document()} />}</Show>
            <div class="editor" ref={container} hidden={!current()?.text()} />
        </>
    )
}
