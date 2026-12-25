import { historyField, isolateHistory } from "@codemirror/commands"
import { getOriginalDoc, goToNextChunk, goToPreviousChunk, MergeView, originalDocChangeEffect, unifiedMergeView } from "@codemirror/merge"
import { type ChangeSet, type EditorSelection, EditorState, type Extension, Text } from "@codemirror/state"
import { EditorView } from "@codemirror/view"
import Undo2 from "lucide-solid/icons/undo-2"
import { createEffect, createMemo, createResource, createSignal, For, on, onCleanup, onMount, Show } from "solid-js"
import { common, indentationOf, languageOf } from "./codemirror.ts"
import { changesTo, compare } from "./compare.ts"
import { documentAt, olderText } from "./documents.ts"
import { find } from "./find.tsx"
import { Kept } from "./kept.tsx"
import { buttonFor, Notices } from "./notices.tsx"
import { git, RequestError, request, watch } from "./server.ts"
import { isSame, selectedTab, step, type Tab, tabs, target } from "./tabs.ts"
import type { Sides } from "./types/Sides.ts"
import { unsaved } from "./unsaved.ts"

/** Below this width in pixels, both sides are in one column, as in VS Code. */
const MIN_TWO_COLUMNS = 900
/** Of a new or a deleted file, everything has changed, so nothing in its lines stands out. */
const optionsFor = ({ before, after }: Texts) => ({
    diffConfig: { override: compare },
    collapseUnchanged: {},
    highlightChanges: before.length > 0 && after.length > 0,
})

type DiffTab = Extract<Tab, { kind: "diff" }>

interface Texts {
    before: Text
    after: Text
}

/** What an editor starts with. */
interface Start {
    /** Those of both sides. */
    extensions: Extension
    /** Those of the text after the change. */
    main: Extension
    /** Where the cursors were in the same text before. */
    selection?: EditorSelection
    canEdit: boolean
}

/** The text before and after the change, in one or two editors. */
interface Shown {
    /** The one with the text after the change, or both. */
    main: EditorView
    scroller: HTMLElement
    /** Returns what has changed in `main`. */
    update: (texts: Texts) => ChangeSet
    destroy: () => void
}

const linesOf = (text: string) => Text.of(text.split(/\r\n?|\n/))

const readOnly = EditorState.readOnly.of(true)
/** What comes from outside is a step of its own, so the user can undo it. */
const ownStep = isolateHistory.of("full")

function twoColumns(parent: HTMLElement, texts: Texts, { extensions, main, selection, canEdit }: Start): Shown {
    // The package misses changes of the height that come while it waits for the next frame. Then both sides would not be aligned.
    // With wrapped lines, it would never be done, because it changes the height that it assumes for the lines off the screen.
    const align = EditorView.updateListener.of((update) => {
        if (update.heightChanged || update.viewportChanged) view.reconfigure({})
    })
    const scrollBoth = EditorView.domEventHandlers({
        scroll: (_, { scrollDOM }) => {
            const { scrollLeft } = scrollDOM
            for (const side of [view.a, view.b]) side.scrollDOM.scrollLeft = scrollLeft
        },
    })
    const icon = (<Undo2 size={14} />) as Element
    const revert = () => {
        const button = document.createElement("button")
        button.title = button.ariaLabel = "Revert"
        button.className = "revert"
        button.append(icon.cloneNode(true))
        // The package only listens to the mouse, and the keyboard makes a click without a count.
        button.onclick = (event) => event.detail === 0 && button.dispatchEvent(new MouseEvent("mousedown", { bubbles: true }))
        return button
    }
    const shared = [extensions, align, scrollBoth]
    const view: MergeView = new MergeView({
        parent,
        a: { doc: texts.before, extensions: [shared, readOnly] },
        b: { doc: texts.after, extensions: [shared, main], selection },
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
        destroy: () => view.destroy(),
    }
}

function oneColumn(parent: HTMLElement, texts: Texts, start: Start): Shown {
    const mergeControls = start.canEdit && buttonFor("Revert")
    const merge = unifiedMergeView({ original: texts.before, mergeControls, ...optionsFor(texts) })
    const extensions = [start.extensions, start.main, EditorView.lineWrapping, merge]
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

/** The line of the cursor or else the first one on screen, and how far its text is from the top. */
interface Place {
    position: number
    margin: number
}

function placeOf({ main, scroller }: Shown): Place {
    const { top, bottom } = scroller.getBoundingClientRect()
    const { head } = main.state.selection.main
    const cursor = main.hasFocus && main.coordsAtPos(head)
    if (cursor && cursor.top >= top && cursor.bottom <= bottom) return { position: head, margin: cursor.top - top }
    const position = main.lineBlockAtHeight(top - main.documentTop).from
    return { position, margin: (main.coordsAtPos(position)?.top ?? top) - top }
}

/** What unfolds or grows above this place does not move it. */
function goTo({ main }: Shown, { position, margin }: Place) {
    const go = () => {
        const target = Math.min(position, main.state.doc.length)
        if (main.dom.isConnected) main.dispatch({ effects: EditorView.scrollIntoView(target, { y: "start", yMargin: margin }) })
    }
    go()
    // Two columns get the space that aligns their lines only in the next frame.
    requestAnimationFrame(go)
}

interface Loaded {
    /** What git has, and what was on disk then. */
    texts?: Texts
    canEdit?: boolean
    note?: string
    language?: Extension
    problem?: string
}

/** What had the focus last because of `target`, in any diff. */
let reached: ReturnType<typeof target>

function Diff(props: { tab: DiffTab; isShown: boolean }) {
    let container!: HTMLDivElement
    /** Undefined until the view was on screen. */
    const [isWide, setWide] = createSignal<boolean>()
    const [changedOnDisk, setChangedOnDisk] = createSignal({})
    watch(
        () => (props.isShown && !props.tab.staged ? [props.tab.path] : []),
        () => setChangedOnDisk({}),
    )
    const load = async (_: unknown, { value }: { value: Loaded | undefined }): Promise<Loaded> => {
        const { path, staged } = props.tab
        try {
            const [sides, language] = await Promise.all([request<Sides>("GET", "/api/changes/file", { path, staged }), languageOf(path)])
            const { before, after, canEdit, note } = sides
            // The state of git also changes with other files, and then the view must not move.
            const known = (text: Text, last?: Text) => (last?.eq(text) ? last : text)
            const texts = {
                before: known(canEdit ? olderText(before, after) : linesOf(before), value?.texts?.before),
                after: known(linesOf(after), value?.texts?.after),
            }
            return { texts, canEdit, note: note ?? undefined, language }
        } catch (error) {
            // Without a connection, the last text stays.
            if (error instanceof RequestError && error.status === 0 && value) return value
            return { ...value, problem: (error as Error).message }
        }
    }
    const [loaded] = createResource(() => props.isShown && [git(), changedOnDisk()], load)

    const isUnsaved = () => !props.tab.staged && unsaved().has(props.tab.path)
    /** The document that the user edits here. Unsaved text stays in view, also when the file is gone. */
    const edited = createMemo(() => {
        const isFile = loaded.latest?.canEdit && !loaded.latest.problem
        const document = isFile || isUnsaved() ? documentAt(props.tab.path) : undefined
        // After a rename in the files, it belongs to the new path.
        return document?.path() === props.tab.path ? document : undefined
    })
    const texts = createMemo((): Texts | undefined => {
        const [document, last] = [edited(), loaded.latest]
        if (!document) return last?.problem ? undefined : last?.texts
        const after = document.text()
        // To compare, the version on disk takes the place of the one in git.
        return after && { before: document.compared() ?? last?.texts?.before ?? after, after }
    })

    let shown: Shown | undefined
    let place: Place | undefined
    /** What the view was made for, and the texts that it has got last. */
    let made: { isWide: boolean; document: ReturnType<typeof edited>; texts: Texts } | undefined
    const destroy = () => {
        shown?.destroy()
        shown = made = undefined
    }
    onCleanup(destroy)
    onMount(() => {
        // A hidden view keeps its form, but the browser forgets its place.
        let wasHidden = false
        const observer = new ResizeObserver(() => {
            const isHidden = container.clientWidth === 0
            if (!isHidden) setWide(container.clientWidth >= MIN_TWO_COLUMNS)
            if (!isHidden && wasHidden && shown && place) goTo(shown, place)
            wasHidden = isHidden
        })
        observer.observe(container)
        onCleanup(() => observer.disconnect())
        const remember = () => {
            if (shown && container.clientWidth > 0) place = placeOf(shown)
        }
        container.addEventListener("scroll", remember, { capture: true, passive: true })
    })

    const follow = (shown: Shown, now: Texts) => {
        if (container.clientWidth > 0) place = placeOf(shown)
        const old = place
        const changes = shown.update(now)
        if (!old) return
        place = { ...old, position: changes.mapPos(old.position) }
        goTo(shown, place)
    }
    const make = (isWide: boolean, document: ReturnType<typeof edited>, now: Texts) => {
        const old = shown?.main
        const state = made?.document === document && old?.state.doc === now.after ? old.state : undefined
        const hadFocus = old?.hasFocus
        // When the file is gone or there again, it is another text, which starts at its top.
        if (made && made.document !== document) place = undefined
        destroy()

        const listener = EditorView.updateListener.of((update) => {
            if (!update.docChanged) return
            if (place) place = { ...place, position: update.changes.mapPos(place.position) }
            document?.edit(update.state.doc)
        })
        const start: Start = {
            extensions: [common, find, loaded.latest?.language ?? []],
            main: [
                document ? [indentationOf(now.after), listener] : readOnly,
                // The same text goes on with its undo history and its cursors.
                state ? historyField.init(() => state.field(historyField)) : [],
            ],
            selection: state?.selection,
            canEdit: document !== undefined,
        }
        shown = (isWide ? twoColumns : oneColumn)(container, now, start)
        made = { isWide, document, texts: now }
        if (hadFocus) shown.main.focus()
        if (place) goTo(shown, place)
    }
    createEffect(() => {
        // While it is hidden, the file can change with each key in another tab.
        if (!props.isShown) return
        const [form, document, now] = [isWide(), edited(), texts()]
        if (form === undefined) return
        if (!now) {
            // A document that is still being read replaces the view later.
            if (!document) destroy()
            return
        }
        if (!shown || made?.isWide !== form || made.document !== document) return make(form, document, now)
        const last = made.texts
        made.texts = now
        // What the user types is in the view already.
        const isThere = now.after === last.after || now.after === shown.main.state.doc
        if (now.before !== last.before || !isThere) follow(shown, now)
    })

    createEffect(() => {
        const goal = target()
        if (!texts() || !shown || !goal || goal === reached || !isSame(goal.tab, props.tab)) return
        reached = goal
        shown.main.focus()
    })
    createEffect(
        on(
            step,
            (step) => {
                if (!step || !shown || !props.isShown) return
                shown.main.focus()
                ;(step.by > 0 ? goToNextChunk : goToPreviousChunk)(shown.main)
            },
            { defer: true },
        ),
    )

    const note = () => loaded.latest?.problem ?? loaded.latest?.note
    return (
        <div class="diff">
            <Show when={edited()}>{(document) => <Notices document={document()} tab={props.tab} />}</Show>
            <Show when={note()}>
                <p class="note">{note()}</p>
            </Show>
            <div class="text" ref={container} />
        </div>
    )
}

export default function DiffView() {
    const diffs = () => tabs().filter((tab) => tab.kind === "diff")
    return (
        <For each={diffs()}>
            {(tab) => (
                <Kept isShown={isSame(tab, selectedTab())}>
                    <Diff tab={tab} isShown={isSame(tab, selectedTab())} />
                </Kept>
            )}
        </For>
    )
}
