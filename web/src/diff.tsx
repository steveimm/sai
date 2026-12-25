import { getOriginalDoc, goToNextChunk, goToPreviousChunk, MergeView, originalDocChangeEffect, unifiedMergeView } from "@codemirror/merge"
import { ChangeSet, EditorState, type Extension, Text } from "@codemirror/state"
import { EditorView } from "@codemirror/view"
import { createEffect, createResource, createSignal, For, on, onCleanup, onMount, Show } from "solid-js"
import { common, languageOf } from "./codemirror.ts"
import { compare } from "./compare.ts"
import { Kept } from "./kept.tsx"
import { git, RequestError, request, watch } from "./server.ts"
import { isSame, selectedTab, step, type Tab, tabs } from "./tabs.ts"
import type { Sides } from "./types/Sides.ts"

/** Below this width in pixels, both sides are in one column, as in VS Code. */
const MIN_TWO_COLUMNS = 900
/** Of a new or a deleted file, everything has changed, so nothing in its lines stands out. */
const optionsFor = ({ before, after }: Sides) => ({
    diffConfig: { override: compare },
    collapseUnchanged: {},
    highlightChanges: before !== "" && after !== "",
})

const theme = EditorView.theme({
    "&.cm-merge-a .cm-changedLine, .cm-deletedChunk": { backgroundColor: "var(--removed)" },
    "&.cm-merge-b .cm-changedLine": { backgroundColor: "var(--added)" },
    "&.cm-merge-a .cm-changedText, .cm-deletedChunk .cm-deletedText": { background: "var(--removed-text)" },
    "&.cm-merge-b .cm-changedText": { background: "var(--added-text)" },
    "&.cm-merge-a .cm-changedLineGutter, .cm-deletedLineGutter": { background: "var(--red)" },
    "&.cm-merge-b .cm-changedLineGutter": { background: "var(--green)" },
    // The package counts on this height until it can measure it.
    ".cm-collapsedLines": {
        height: "27px",
        padding: "0 12px",
        color: "var(--dim)",
        background: "var(--hover)",
        fontFamily: "var(--font)",
        lineHeight: "27px",
    },
    ".cm-collapsedLines:before, .cm-collapsedLines:after": { content: "none" },
})

type DiffTab = Extract<Tab, { kind: "diff" }>

/** The text before and after the change, in one or two editors. */
interface Shown {
    /** The one with the text after the change, or both. */
    main: EditorView
    scroller: HTMLElement
    /** Returns what has changed in `main`. */
    update: (sides: Sides) => ChangeSet
    destroy: () => void
}

const linesOf = (text: string) => Text.of(text.split(/\r\n?|\n/))

function changesTo(before: Text, after: Text): ChangeSet {
    const changes = compare(before.toString(), after.toString())
    const replace = changes.map(({ fromA, toA, fromB, toB }) => ({ from: fromA, to: toA, insert: after.slice(fromB, toB) }))
    return ChangeSet.of(replace, before.length)
}

function twoColumns(parent: HTMLElement, sides: Sides, extensions: Extension): Shown {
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
    const side = (text: string) => ({ doc: linesOf(text), extensions: [extensions, align, scrollBoth] })
    const view: MergeView = new MergeView({ parent, a: side(sides.before), b: side(sides.after), ...optionsFor(sides) })
    const update = (editor: EditorView, text: string) => {
        const changes = changesTo(editor.state.doc, linesOf(text))
        if (!changes.empty) editor.dispatch({ changes })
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

function oneColumn(parent: HTMLElement, sides: Sides, extensions: Extension): Shown {
    const merge = unifiedMergeView({ original: linesOf(sides.before), mergeControls: false, ...optionsFor(sides) })
    const main = new EditorView({ parent, doc: linesOf(sides.after), extensions: [extensions, EditorView.lineWrapping, merge] })
    const update = ({ before, after }: Sides) => {
        const original = changesTo(getOriginalDoc(main.state), linesOf(before))
        const changes = changesTo(main.state.doc, linesOf(after))
        if (!original.empty || !changes.empty) main.dispatch({ changes, effects: originalDocChangeEffect(main.state, original) })
        return changes
    }
    return { main, scroller: main.scrollDOM, update, destroy: () => main.destroy() }
}

/** The first line on screen, and how far its text is from the top. */
interface Place {
    position: number
    margin: number
}

function placeOf({ main, scroller }: Shown): Place {
    const { top } = scroller.getBoundingClientRect()
    const position = main.lineBlockAtHeight(top - main.documentTop).from
    return { position, margin: (main.coordsAtPos(position)?.top ?? top) - top }
}

/** What unfolds or grows above this line does not move it. */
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
    sides?: Sides
    language?: Extension
    problem?: string
}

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
            const isSame = value?.sides?.before === sides.before && value.sides.after === sides.after
            return isSame ? value : { sides, language }
        } catch (error) {
            // Without a connection, the last text stays.
            return error instanceof RequestError && error.status === 0 && value ? value : { problem: (error as Error).message }
        }
    }
    const [loaded] = createResource(() => props.isShown && [git(), changedOnDisk()], load)

    let shown: Shown | undefined
    let place: Place | undefined
    let wasWide: boolean | undefined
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
    createEffect(() => {
        const { sides, language } = loaded.latest ?? {}
        const form = isWide()
        if (form === undefined) return
        if (shown && sides && form === wasWide) {
            if (container.clientWidth > 0) place = placeOf(shown)
            const changes = shown.update(sides)
            if (!place) return
            place = { ...place, position: changes.mapPos(place.position) }
            return goTo(shown, place)
        }

        shown?.destroy()
        shown = undefined
        if (!sides) return
        const extensions = [common, EditorState.readOnly.of(true), theme, language ?? []]
        shown = (form ? twoColumns : oneColumn)(container, sides, extensions)
        wasWide = form
        if (place) goTo(shown, place)
    })
    onCleanup(() => shown?.destroy())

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

    const note = () => {
        const { sides, problem } = loaded.latest ?? {}
        const hasOtherEnds = sides && sides.before !== sides.after && linesOf(sides.before).eq(linesOf(sides.after))
        return hasOtherEnds ? "Only the line ends have changed." : problem
    }
    return (
        <div class="diff">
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
