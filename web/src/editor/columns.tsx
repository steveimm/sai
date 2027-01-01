import { isolateHistory } from "@codemirror/commands"
import { type Chunk, getChunks, getOriginalDoc, MergeView, originalDocChangeEffect, unifiedMergeView } from "@codemirror/merge"
import { type ChangeSet, type EditorSelection, EditorState, type Extension, type Text } from "@codemirror/state"
import { EditorView } from "@codemirror/view"
import Undo2 from "lucide-solid/icons/undo-2"
import { createComputed, createRoot, on } from "solid-js"
import { Border } from "../page/border.tsx"
import { sizes } from "../page/panes.ts"
import { alignLines, borders, spaces } from "./aligned-lines.ts"
import { wrap } from "./codemirror.ts"
import { changesTo, diffConfig, takeBack } from "./compare.ts"
import { inOneColumn, marksInLines } from "./marks-in-lines.ts"
import { addScrollBar } from "./scroll-bar.ts"
import { isWrapping } from "./wrapping.ts"

export interface Texts {
    before: Text
    after: Text
}

/** What an editor starts with. */
export interface Start {
    /** Those of both sides. */
    extensions: Extension
    /** Those of the text after the change. */
    main: Extension
    /** Where the cursors were in the same text before. */
    selection?: EditorSelection
    canEdit: boolean
}

/** The text before and after the change, in one or two editors. */
export interface Shown {
    /** The one with the text after the change, or both. */
    main: EditorView
    scroller: HTMLElement
    /** Returns what has changed in `main`. */
    update: (texts: Texts) => ChangeSet
    /** Wraps long lines or not, as the user has chosen. Missing when they are always wrapped. */
    wrap?: () => void
    destroy: () => void
}

export const readOnly = EditorState.readOnly.of(true)
/** What comes from outside is a step of its own, so the user can undo it. */
const ownStep = isolateHistory.of("full")

/** A button in the text. The package of CodeMirror listens to the mouse too, and would insert a string, which can change line ends. */
function buttonThat(run: () => void): HTMLButtonElement {
    const button = document.createElement("button")
    button.onmousedown = (event) => {
        event.stopPropagation()
        if (event.button !== 0) return
        event.preventDefault()
        run()
    }
    // A click without a count comes from a tool, such as a screen reader.
    button.onclick = (event) => event.detail === 0 && run()
    // The focus goes to the text afterwards, where a key that is still held would type.
    const press = (event: KeyboardEvent) => {
        if (event.key !== "Enter" && event.key !== " ") return
        event.preventDefault()
        if (event.type === "keyup") run()
    }
    button.onkeydown = press
    button.onkeyup = press
    return button
}

function revertChange(view: EditorView, change: Chunk, original: Text) {
    view.dispatch({ changes: takeBack(change, original, view.state.doc), userEvent: "revert" })
    // The button is gone with its change, and the next press of a key must not hit another one.
    view.focus()
}

/** The button at a change in one column. It takes the other version, and there is none to accept the change. */
export const revertWith = (name: string) => (kind: "accept" | "reject") => {
    const button = buttonThat(() => {
        const editor = button.closest<HTMLElement>(".cm-editor")
        const view = editor && EditorView.findFromDOM(editor)
        if (!view) return
        const at = view.posAtDOM(button)
        const change = getChunks(view.state)?.chunks.find(({ fromB, endB }) => fromB <= at && at <= endB)
        if (change) revertChange(view, change, getOriginalDoc(view.state))
    })
    button.textContent = name
    button.className = "action"
    button.hidden = kind === "accept"
    return button
}

export function twoColumns(parent: HTMLElement, texts: Texts, { extensions, main, selection, canEdit }: Start): Shown {
    /** What decides about the height of each line. */
    let measures = ""
    let frame = 0
    // The package misses changes of the height that come while it waits for the next frame. Then both sides would not be aligned.
    const align = EditorView.updateListener.of((update) => {
        if (update.heightChanged || update.viewportChanged) {
            view.reconfigure({})
            cancelAnimationFrame(frame)
            frame = requestAnimationFrame(() => {
                const now = [view.a, view.b].map((side) => [
                    side.lineWrapping,
                    side.contentDOM.clientWidth,
                    side.defaultCharacterWidth,
                    side.defaultLineHeight,
                ])
                alignLines(view.a, view.b, `${now}` !== measures)
                measures = `${now}`
            })
        }
        if (update.docChanged) alignNumbers()
    })
    // With line numbers of another width, the same line would be wrapped at another place.
    const alignNumbers = () => {
        const lines = Math.max(view.a.state.doc.lines, view.b.state.doc.lines)
        view.dom.style.setProperty("--digits", isWrapping() ? `${String(lines).length}` : null)
    }
    const scrollBoth = EditorView.domEventHandlers({
        scroll: (_, { scrollDOM }) => {
            const { scrollLeft } = scrollDOM
            for (const side of [view.a, view.b]) side.scrollDOM.scrollLeft = scrollLeft
        },
    })
    const icon = (<Undo2 size={14} />) as Element
    const revert = () => {
        // The package adds the number of the change.
        const button = buttonThat(() => {
            const change = view.chunks[Number(button.dataset.chunk)]
            if (change) revertChange(view.b, change, view.a.state.doc)
        })
        button.title = button.ariaLabel = "Revert"
        button.className = "icon revert"
        button.append(icon.cloneNode(true))
        return button
    }
    const shared = [extensions, borders, spaces, align, scrollBoth]
    const view: MergeView = new MergeView({
        parent,
        a: { doc: texts.before, extensions: [shared, readOnly, marksInLines("a")] },
        b: { doc: texts.after, extensions: [shared, main, marksInLines("b")], selection },
        diffConfig,
        ...(canEdit && { revertControls: "a-to-b", renderRevertControl: revert }),
    })
    const [before, after] = [view.a, view.b].map(({ dom }) => dom.parentElement as HTMLElement)
    const scrolled: Scrolled = { main: view.b, scroller: view.dom }
    const removeBar = addScrollBar(view.dom)
    const removeBorder = createRoot((dispose) => {
        before.after((<Border pane="before" isShown />) as Element)
        // This runs before the page has the new width. A hidden view gets its place back when it is shown.
        const hold = () => {
            if (view.dom.clientWidth === 0) return
            const place = scrollOf(scrolled, true)
            queueMicrotask(() => scrollTo(scrolled, place))
        }
        createComputed(on(() => sizes().before, hold, { defer: true }))
        return dispose
    })
    // The buttons for the changes, which are there when the user can edit.
    after.parentElement?.append(...view.dom.querySelectorAll(".cm-merge-revert"))
    const update = (editor: EditorView, text: Text) => {
        const changes = changesTo(editor.state.doc, text)
        if (!changes.empty) editor.dispatch({ changes, annotations: ownStep })
        return changes
    }
    return {
        ...scrolled,
        update: ({ before, after }) => {
            measures = ""
            update(view.a, before)
            return update(view.b, after)
        },
        wrap: () => {
            alignNumbers()
            for (const side of [view.a, view.b]) wrap(side)
        },
        destroy: () => {
            cancelAnimationFrame(frame)
            removeBorder()
            removeBar()
            view.destroy()
        },
    }
}

export function oneColumn(parent: HTMLElement, texts: Texts, start: Start): Shown {
    const mergeControls = start.canEdit && revertWith("Revert")
    const merge = unifiedMergeView({ original: texts.before, mergeControls, diffConfig })
    const extensions = [start.extensions, start.main, EditorView.lineWrapping, merge, inOneColumn]
    const main = new EditorView({ parent, doc: texts.after, selection: start.selection, extensions })
    const update = ({ before, after }: Texts) => {
        const original = changesTo(getOriginalDoc(main.state), before)
        const changes = changesTo(main.state.doc, after)
        const effects = originalDocChangeEffect(main.state, original)
        if (!original.empty || !changes.empty) main.dispatch({ changes, effects, annotations: ownStep })
        return changes
    }
    addScrollBar(main.scrollDOM)
    return { main, scroller: main.scrollDOM, update, destroy: () => main.destroy() }
}

type Scrolled = Pick<Shown, "main" | "scroller">

/** The line of the cursor or else the first one on screen, and how far its text is from the top. */
export interface Scroll {
    position: number
    margin: number
}

/** With `isExact`, the first character on screen counts, and not the start of its line. */
export function scrollOf({ main, scroller }: Scrolled, isExact = false): Scroll {
    const { top, bottom } = scroller.getBoundingClientRect()
    const { head } = main.state.selection.main
    const cursor = main.hasFocus && main.coordsAtPos(head)
    if (cursor && cursor.top >= top && cursor.bottom <= bottom) return { position: head, margin: cursor.top - top }
    const left = main.scrollDOM.querySelector(".cm-gutters")?.getBoundingClientRect().right ?? 0
    const position = isExact ? main.posAtCoords({ x: left, y: top + 1 }, false) : main.lineBlockAtHeight(top - main.documentTop).from
    return { position, margin: (main.coordsAtPos(position)?.top ?? top) - top }
}

/** Two columns get the space that aligns their lines in the next frame, and again when the lines that are drawn then have another height. */
const SETTLED_FRAMES = 4

/** Only the last call for an editor goes on. */
const latest = new WeakMap<EditorView, object>()

/** What grows above this place does not move it, until nothing has grown for some frames. */
export function scrollTo({ main }: Scrolled, { position, margin }: Scroll) {
    const { doc } = main.state
    const target = Math.min(position, doc.length)
    const own = {}
    latest.set(main, own)
    let [top, left] = [-1, SETTLED_FRAMES]
    const go = () => {
        // In the next frame, the editor can have another file.
        if (latest.get(main) !== own || !main.dom.isConnected || main.state.doc !== doc) return
        main.dispatch({ effects: EditorView.scrollIntoView(target, { y: "start", yMargin: margin }) })
        const now = main.lineBlockAt(target).top
        left = now === top ? left - 1 : SETTLED_FRAMES
        top = now
        if (left > 0) requestAnimationFrame(go)
    }
    go()
}

/** Wraps lines or not, and what is on screen stays there. A hidden view gets its place back when it is shown. */
export function wrapInPlace(view: Scrolled, wrap: () => void) {
    if (view.scroller.clientWidth === 0) return wrap()
    const place = scrollOf(view, true)
    wrap()
    scrollTo(view, place)
}
