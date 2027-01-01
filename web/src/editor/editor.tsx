import { isolateHistory } from "@codemirror/commands"
import { goToNextChunk, unifiedMergeView } from "@codemirror/merge"
import { Compartment, EditorState, type Extension, type Text } from "@codemirror/state"
import { EditorView } from "@codemirror/view"
import { createEffect, createMemo, on, onCleanup, onMount, Show, untrack } from "solid-js"
import { mayTakeFocus, textIn } from "../page/focus.ts"
import { blame } from "./blame.ts"
import { changedLines } from "./changed-lines.ts"
import { codeMenu } from "./code-menu.ts"
import { common, featuresOf, goToPlace, indentationOf, none, syntaxOf, wrap } from "./codemirror.ts"
import { revertWith, wrapInPlace } from "./columns.tsx"
import { committedOf } from "./committed.ts"
import { changesTo, diffConfig } from "./compare.ts"
import { type Document, documentAt } from "./documents.ts"
import { find } from "./find.tsx"
// It has to know each place that the user leaves.
import "../page/jumps.ts"
import { showsMedia } from "../media/media.ts"
import { type Group, isSame, selectedIn, type Tab, target } from "../page/tabs.ts"
import { inOneColumn } from "./marks-in-lines.ts"
import { Notices } from "./notices.tsx"
import { keepPlace, placeOf } from "./places.ts"
import { Question } from "./question.tsx"
import { addScrollBar } from "./scroll-bar.ts"
import { isWrapping } from "./wrapping.ts"

/** What an editor has. Its tab can be gone or in another group by now. */
interface Shown {
    tab: Tab
    document: Document
}

const atTop = EditorView.scrollIntoView(0, { y: "start" })

const language = new Compartment()
const comparison = new Compartment()
const features = new Compartment()
const version = new Compartment()
/** What the text tells its editor. It is another one after the tab was moved to another group. */
const owner = new Compartment()

/** Shows what is on disk above each place where the text differs. */
const compareWith = (original: Text) => [unifiedMergeView({ original, mergeControls: revertWith("Load"), diffConfig }), inOneColumn]

/** Shows the file of the selected tab in a group. One editor serves all files of the group, with a state for each. */
export default function Editor(props: { group: Group }) {
    let container!: HTMLDivElement
    const selected = createMemo(() => selectedIn(props.group))
    // While a diff is selected, this view is hidden and keeps its file.
    const tab = createMemo<Tab | undefined>((before) => {
        const now = selected()
        return now?.kind === "file" && !showsMedia(now) ? now : before
    })
    const current = createMemo<Document | undefined>(() => {
        const now = tab()
        return now && documentAt(now.path)
    })

    onMount(() => {
        const view = new EditorView({ parent: container })
        const removeBar = addScrollBar(view.scrollDOM)
        let shown: Shown | undefined
        let scroll = atTop
        // Another group can show the tab at any time, so its place is always up to date.
        const keep = () => {
            if (shown && untrack(() => props.group.tabs).includes(shown.tab)) keepPlace(shown.tab, { state: view.state, scroll })
        }
        // A hidden view has no scroll position, and the browser forgets it.
        view.scrollDOM.addEventListener("scroll", () => {
            if (container.clientWidth === 0) return
            scroll = view.scrollSnapshot()
            keep()
        })
        let wasHidden = false
        const observer = new ResizeObserver(() => {
            const isHidden = container.clientWidth === 0
            if (wasHidden && !isHidden) view.dispatch({ effects: scroll })
            wasHidden = isHidden
        })
        observer.observe(container)
        onCleanup(() => {
            observer.disconnect()
            removeBar()
            view.destroy()
        })

        const listener = EditorView.updateListener.of((update) => {
            if (update.docChanged) scroll = scroll.map(update.changes) ?? atTop
            // Before the document has the change, or this view would take its older place for one from another group.
            keep()
            if (update.docChanged) shown?.document.edit(update.state.doc)
        })
        const show = (next: Shown, text: Text) => {
            shown = next
            const place = placeOf(next.tab)
            const parts = [language, comparison, features, version].map((part) => part.of(none))
            const extensions = [common, changedLines, blame, find, codeMenu, indentationOf(text), parts, owner.of(listener)]
            view.setState(place?.state ?? EditorState.create({ doc: text, extensions }))
            scroll = place?.scroll ?? atTop
            configure(owner, listener)
            wrap(view)
            view.dispatch({ effects: scroll })
        }
        const configure = (part: Compartment, extension: Extension) => {
            if (part.get(view.state) !== extension) view.dispatch({ effects: part.reconfigure(extension) })
        }

        let reached: ReturnType<typeof target>
        createEffect(() => {
            // While the user types in the diff of the same file, this view is hidden and does not follow each key.
            const [now, document] = [tab(), current()]
            if (!now || now !== selected()) return
            const text = document?.text()
            if (!document || !text) return
            const place = placeOf(now)
            // A tab that comes from another group can have a file that this view still has.
            const isNew = document !== shown?.document || (place !== undefined && place.state !== view.state)
            if (isNew) show({ tab: now, document }, text)
            shown = { tab: now, document }
            keep()
            // This is a step of its own, so the user can undo it. The same text in another group is another object.
            if (!view.state.doc.eq(text))
                view.dispatch({ changes: changesTo(view.state.doc, text), annotations: isolateHistory.of("full") })
            // An effect of its own could run before this one, and go to the place in the file that was shown before.
            const goal = target()
            if (!goal || goal === reached || goal.group !== props.group.id || !isSame(goal.tab, now)) return
            reached = goal
            if (goal.place) scroll = goToPlace(view, goal.place)
            if (goal.takesFocus && mayTakeFocus(textIn(props.group.id))) view.focus()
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
                extensionFor(document).then((extension) => isLatest && shown?.document === document && configure(part, extension))
            })
        }
        load(language, (document) => syntaxOf(document.path()))
        load(features, featuresOf)
        load(version, committedOf)
        createEffect(() => {
            const [document, original] = [current(), current()?.compared()]
            // Until a file is read, the view has the one before it.
            if (!document?.text() || document !== shown?.document) return
            if (!original) return configure(comparison, none)
            // It is still on when the user comes back from another file.
            if (comparison.get(view.state) !== none) return
            configure(comparison, compareWith(original))
            goToNextChunk(view)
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
