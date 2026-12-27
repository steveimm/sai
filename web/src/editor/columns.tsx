import { isolateHistory } from "@codemirror/commands"
import {
    type Chunk,
    getChunks,
    getOriginalDoc,
    MergeView,
    mergeViewSiblings,
    originalDocChangeEffect,
    uncollapseUnchanged,
    unifiedMergeView,
} from "@codemirror/merge"
import { type ChangeSet, type EditorSelection, EditorState, type Extension, StateField, type Text } from "@codemirror/state"
import { BlockType, Decoration, type DecorationSet, EditorView, WidgetType } from "@codemirror/view"
import Undo2 from "lucide-solid/icons/undo-2"
import { wrap } from "./codemirror.ts"
import { changesTo, compare, takeBack } from "./compare.ts"
import { isWrapping } from "./wrapping.ts"

/** Of a new or a deleted file, everything has changed, so nothing in its lines stands out. */
const optionsFor = ({ before, after }: Texts) => ({
    diffConfig: { override: compare },
    collapseUnchanged: {},
    highlightChanges: before.length > 0 && after.length > 0,
})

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

/** Shows unchanged lines again when the cursor gets there, such as by a search, or what the user types would land out of sight. */
const unfoldAtCursor = EditorView.updateListener.of(({ view, selectionSet, docChanged, focusChanged }) => {
    if (!selectionSet && !docChanged && !(focusChanged && view.hasFocus)) return
    const { head, from: start, to: end } = view.state.selection.main
    const { type, from } = view.lineBlockAt(head)
    // What is typed over everything is in view.
    const isEverything = start === 0 && end === view.state.doc.length && end > 0
    if (type !== BlockType.WidgetRange || isEverything) return
    view.dispatch({ effects: [uncollapseUnchanged.of(from), EditorView.scrollIntoView(head, { y: "center" })] })

    const other = mergeViewSiblings(view)?.a
    if (!other) return
    // The lines are the same on both sides, so they are as far from the change above them.
    const above = getChunks(view.state)?.chunks.findLast(({ toB }) => toB <= from)
    other.dispatch({ effects: uncollapseUnchanged.of(above ? from - above.toB + above.toA : from) })
})

class Border extends WidgetType {
    toDOM() {
        return document.createElement("div")
    }
    get estimatedHeight() {
        return 0
    }
}

const border = Decoration.widget({ widget: new Border(), block: true, side: -1 })

/**
 * An empty block after each change. Off the screen, CodeMirror estimates the height of all lines between two blocks together.
 * Without these, each space that aligns wrapped lines would change the estimate, and aligning them would never end.
 */
const borders = StateField.define<DecorationSet>({
    create: () => Decoration.none,
    update: (borders, { state, startState, changes }) => {
        const now = getChunks(state)
        if (!now || now.chunks === getChunks(startState)?.chunks) return borders.map(changes)
        const ends = now.chunks.map(({ toA, toB }) => (now.side === "a" ? toA : toB))
        return Decoration.set(ends.filter((end) => end <= state.doc.length).map((end) => border.range(end)))
    },
    provide: (field) => EditorView.decorations.from(field),
})

export function twoColumns(parent: HTMLElement, texts: Texts, { extensions, main, selection, canEdit }: Start): Shown {
    // The package misses changes of the height that come while it waits for the next frame. Then both sides would not be aligned.
    const align = EditorView.updateListener.of((update) => {
        if (update.heightChanged || update.viewportChanged) view.reconfigure({})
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
    const shared = [extensions, borders, align, scrollBoth]
    const view: MergeView = new MergeView({
        parent,
        a: { doc: texts.before, extensions: [shared, readOnly] },
        b: { doc: texts.after, extensions: [shared, main, unfoldAtCursor], selection },
        ...optionsFor(texts),
        ...(canEdit && { revertControls: "a-to-b", renderRevertControl: revert }),
    })
    const update = (editor: EditorView, text: Text) => {
        const changes = changesTo(editor.state.doc, text)
        if (!changes.empty) editor.dispatch({ changes, annotations: ownStep })
        return changes
    }
    return {
        main: view.b,
        scroller: view.dom,
        update: ({ before, after }) => {
            update(view.a, before)
            return update(view.b, after)
        },
        wrap: () => {
            alignNumbers()
            for (const side of [view.a, view.b]) wrap(side)
        },
        destroy: () => view.destroy(),
    }
}

export function oneColumn(parent: HTMLElement, texts: Texts, start: Start): Shown {
    const mergeControls = start.canEdit && revertWith("Revert")
    const merge = unifiedMergeView({ original: texts.before, mergeControls, ...optionsFor(texts) })
    const extensions = [start.extensions, start.main, unfoldAtCursor, EditorView.lineWrapping, merge]
    const main = new EditorView({ parent, doc: texts.after, selection: start.selection, extensions })
    const update = ({ before, after }: Texts) => {
        const original = changesTo(getOriginalDoc(main.state), before)
        const changes = changesTo(main.state.doc, after)
        const effects = originalDocChangeEffect(main.state, original)
        if (!original.empty || !changes.empty) main.dispatch({ changes, effects, annotations: ownStep })
        return changes
    }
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

/** What unfolds or grows above this place does not move it. */
export function scrollTo({ main }: Scrolled, { position, margin }: Scroll) {
    const { doc } = main.state
    const go = () => {
        const target = Math.min(position, doc.length)
        // In the next frame, the editor can have another file.
        if (main.dom.isConnected && main.state.doc === doc)
            main.dispatch({ effects: EditorView.scrollIntoView(target, { y: "start", yMargin: margin }) })
    }
    go()
    // Two columns get the space that aligns their lines only in the next frame.
    requestAnimationFrame(go)
}

/** Wraps lines or not, and what is on screen stays there. A hidden view gets its place back when it is shown. */
export function wrapInPlace(view: Scrolled, wrap: () => void) {
    if (view.scroller.clientWidth === 0) return wrap()
    const place = scrollOf(view, true)
    wrap()
    scrollTo(view, place)
}
