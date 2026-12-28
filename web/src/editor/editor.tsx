import { isolateHistory } from "@codemirror/commands"
import { goToNextChunk, unifiedMergeView } from "@codemirror/merge"
import { Compartment, EditorState, type Extension, type StateEffect, type Text } from "@codemirror/state"
import { EditorView } from "@codemirror/view"
import { createEffect, createMemo, on, onCleanup, onMount, Show } from "solid-js"
import { mayTakeFocus } from "../page/focus.ts"
import { blame } from "./blame.ts"
import { changedLines } from "./changed-lines.ts"
import { codeMenu } from "./code-menu.ts"
import { common, featuresOf, goToPlace, indentationOf, none, syntaxOf, wrap } from "./codemirror.ts"
import { readOnly, revertWith, wrapInPlace } from "./columns.tsx"
import { committedOf } from "./committed.ts"
import { changesTo, diffConfig } from "./compare.ts"
import { type Document, documentAt } from "./documents.ts"
import { find } from "./find.tsx"
// It has to know each place that the user leaves.
import "../page/jumps.ts"
import { showsMedia } from "../media/media.ts"
import { selectedTab, target } from "../page/tabs.ts"
import { isOutside } from "../paths.ts"
import { inOneColumn } from "./marks-in-lines.ts"
import { Notices } from "./notices.tsx"
import { Question } from "./question.tsx"
import { addScrollBar } from "./scroll-bar.ts"
import { isWrapping } from "./wrapping.ts"

/** What the editor has to restore when the user comes back to a file. */
interface Place {
    state: EditorState
    scroll: StateEffect<unknown>
}

const atTop = EditorView.scrollIntoView(0, { y: "start" })

const language = new Compartment()
const comparison = new Compartment()
const features = new Compartment()
const version = new Compartment()

/** Shows what is on disk above each place where the text differs. */
const compareWith = (original: Text) => [unifiedMergeView({ original, mergeControls: revertWith("Load"), diffConfig }), inOneColumn]

/** Shows the file of the selected tab. One editor serves all of them, with a state for each. */
export default function Editor() {
    let container!: HTMLDivElement
    // While a diff is selected, this view is hidden and keeps its file.
    const current = createMemo<Document | undefined>((before) => {
        const tab = selectedTab()
        return tab?.kind === "file" && !showsMedia(tab) ? documentAt(tab.path) : before
    })

    onMount(() => {
        const view = new EditorView({ parent: container })
        addScrollBar(view.scrollDOM)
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
            const parts = [language, comparison, features, version].map((part) => part.of(none))
            const extensions = [
                common,
                changedLines,
                blame,
                find,
                codeMenu,
                indentationOf(text),
                parts,
                listener,
                isOutside(document.path()) ? readOnly : [],
            ]
            const place: Place = places.get(document) ?? { state: EditorState.create({ doc: text, extensions }), scroll: atTop }
            view.setState(place.state)
            wrap(view)
            scroll = place.scroll
            view.dispatch({ effects: scroll })
        }
        const configure = (part: Compartment, extension: Extension) => {
            if (part.get(view.state) !== extension) view.dispatch({ effects: part.reconfigure(extension) })
        }

        createEffect(() => {
            // While the user types in the diff of the same file, this view is hidden and does not follow each key.
            if (selectedTab()?.kind !== "file") return
            const document = current()
            const text = document?.text()
            if (!document || !text) return
            if (document !== shown) show(document, text)
            if (view.state.doc === text) return
            // This is a step of its own, so the user can undo it.
            view.dispatch({ changes: changesTo(view.state.doc, text), annotations: isolateHistory.of("full") })
        })
        const rewrap = () => wrapInPlace({ main: view, scroller: view.scrollDOM }, () => wrap(view))
        createEffect(on(isWrapping, rewrap, { defer: true }))
        const isRead = createMemo(() => current()?.text() !== undefined)
        /** What a part loads for the file arrives when its text is on screen already. */
        const load = (part: Compartment, extensionFor: (document: Document) => Promise<Extension>) => {
            createEffect(() => {
                const document = current()
                if (!document || !isRead()) return
                // Another one can take its place in the meantime, such as after a new name.
                let isLatest = true
                onCleanup(() => (isLatest = false))
                extensionFor(document).then((extension) => isLatest && shown === document && configure(part, extension))
            })
        }
        load(language, (document) => syntaxOf(document.path()))
        load(features, featuresOf)
        load(version, committedOf)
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
            if (goal.place) scroll = goToPlace(view, goal.place)
            if (goal.takesFocus && mayTakeFocus(".views")) view.focus()
        })
    })

    return (
        <div class="editor">
            <Show when={current()}>{(document) => <Notices document={document()} tab={{ kind: "file", path: document().path() }} />}</Show>
            <Show when={current()}>{(document) => <Question text={document().question()} path={document().path()} />}</Show>
            <div class="text" ref={container} hidden={!current()?.text()} />
        </div>
    )
}
