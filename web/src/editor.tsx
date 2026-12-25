import { isolateHistory } from "@codemirror/commands"
import { goToNextChunk, unifiedMergeView } from "@codemirror/merge"
import { Compartment, EditorState, type Extension, type StateEffect, type Text } from "@codemirror/state"
import { EditorView } from "@codemirror/view"
import { createEffect, createMemo, type JSX, Match, onMount, Show, Switch, untrack } from "solid-js"
import { common, indentationOf, languageOf, none } from "./codemirror.ts"
import { changesTo, compare } from "./compare.ts"
import { type Document, documentAt } from "./documents.ts"
import { find } from "./find.tsx"
import { focusTab, selectedTab, target } from "./tabs.ts"

/** What the editor has to restore when the user comes back to a file. */
interface Place {
    state: EditorState
    scroll: StateEffect<unknown>
}

const atTop = EditorView.scrollIntoView(0, { y: "start" })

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
        // The keyboard makes a click without a count.
        button.onclick = (event) => event.detail === 0 && run(event)
        return button
    }
    return unifiedMergeView({ original, mergeControls: load, diffConfig: { override: compare } })
}

function Notices(props: { document: Document }) {
    const Warning = (warning: { children: JSX.Element }) => <div class="notice warning">■ {warning.children}</div>
    const button = (name: string, run: () => void) => (
        <button
            type="button"
            class="action"
            onClick={() => {
                run()
                focusTab({ kind: "file", path: props.document.path() })
            }}
        >
            {name}
        </button>
    )
    const save = () => button("Save", props.document.save)
    const load = () => button("Load", props.document.load)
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
                        The file has changed on disk. {button("Compare", props.document.compare)}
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
        let scroll: Place["scroll"] = atTop
        // A hidden view has no scroll position, and the browser forgets it.
        view.scrollDOM.addEventListener("scroll", () => {
            if (container.clientWidth > 0) scroll = view.scrollSnapshot()
        })
        let wasHidden = false
        new ResizeObserver(() => {
            const isHidden = container.clientWidth === 0
            if (wasHidden && !isHidden) view.dispatch({ effects: scroll })
            wasHidden = isHidden
        }).observe(container)

        const listener = EditorView.updateListener.of((update) => {
            if (!update.docChanged) return
            scroll = scroll.map(update.changes) ?? atTop
            shown?.edit(update.state.doc)
        })
        const show = (document: Document, text: Text) => {
            if (shown) places.set(shown, { state: view.state, scroll })
            shown = document
            const extensions = [common, find, indentationOf(text), language.of(none), comparison.of(none), listener]
            const place: Place = places.get(document) ?? { state: EditorState.create({ doc: text, extensions }), scroll: atTop }
            view.setState(place.state)
            scroll = place.scroll
            view.dispatch({ effects: scroll })
        }
        const configure = (part: Compartment, extension: Extension) => {
            if (part.get(view.state) !== extension) view.dispatch({ effects: part.reconfigure(extension) })
        }

        createEffect(() => {
            const document = current()
            const text = document?.text()
            if (!document || !text) return
            if (document !== shown) show(document, text)
            if (view.state.doc === text) return
            // This is a step of its own, so the user can undo it.
            view.dispatch({ changes: changesTo(view.state.doc, text), annotations: isolateHistory.of("full") })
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
            const [document, original] = [current(), current()?.compared()]
            // Until a file is read, the view has the one before it.
            if (!document?.text() || document !== shown) return
            if (!original) return configure(comparison, none)
            // It is still on when the user comes back from another file.
            if (comparison.get(view.state) !== none) return
            configure(comparison, compareWith(original))
            goToNextChunk(view)
        })

        let reached: ReturnType<typeof target>
        createEffect(() => {
            const [goal, document] = [target(), current()]
            if (!goal || goal === reached || goal.tab.kind !== "file" || goal.tab.path !== document?.path() || !document.text()) return
            reached = goal
            if (goal.place) {
                const { line, column = 1, length = 0 } = goal.place
                const { from, to } = view.state.doc.line(Math.max(1, Math.min(line, view.state.doc.lines)))
                const anchor = Math.min(from + Math.max(0, column - 1), to)
                scroll = EditorView.scrollIntoView(anchor, { y: "center" })
                view.dispatch({ selection: { anchor, head: Math.min(anchor + length, to) }, effects: scroll })
            }
            if (goal.takesFocus) view.focus()
        })
    })

    return (
        <div class="editor">
            <Show when={current()}>{(document) => <Notices document={document()} />}</Show>
            <div class="text" ref={container} hidden={!current()?.text()} />
        </div>
    )
}
