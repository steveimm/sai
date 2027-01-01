import { historyField } from "@codemirror/commands"
import { getChunks, goToNextChunk, goToPreviousChunk } from "@codemirror/merge"
import { Compartment, type EditorState, type Extension, Text } from "@codemirror/state"
import { EditorView } from "@codemirror/view"
import { createEffect, createMemo, createResource, createSignal, For, on, onCleanup, onMount, Show, untrack } from "solid-js"
import { mayTakeFocus, textIn } from "../page/focus.ts"
import { codeMenu } from "./code-menu.ts"
import { common, featuresOf, goToPlace, indentationOf, none, syntaxOf } from "./codemirror.ts"
import {
    oneColumn,
    readOnly,
    type Scroll,
    type Shown,
    type Start,
    scrollOf,
    scrollTo,
    type Texts,
    twoColumns,
    wrapInPlace,
} from "./columns.tsx"
import { type Document, documentAt } from "./documents.ts"
import { find } from "./find.tsx"
// It has to know each place that the user leaves.
import "../page/jumps.ts"
import { showsMedia } from "../media/media.ts"
import { type Group, isSame, selectedIn, step, type Tab, target } from "../page/tabs.ts"
import { Kept } from "../parts/kept.tsx"
import { connection, git, isOffline, request, watch } from "../server.ts"
import type { OfCommit } from "../types/OfCommit.ts"
import type { Sides } from "../types/Sides.ts"
import { Notices } from "./notices.tsx"
import { stepOf } from "./steps.ts"
import { hasUnsavedText, isEditable } from "./unsaved.ts"
import { isWrapping } from "./wrapping.ts"

/** Below this width in pixels, both sides are in one column, as in VS Code. */
const MIN_TWO_COLUMNS = 900

const features = new Compartment()

type DiffTab = Exclude<Tab, { kind: "file" }>

const linesOf = (text: string) => Text.of(text.split(/\r\n?|\n/))

interface Loaded {
    /** What git has, and what was on disk then. */
    sides?: Sides
    language?: Extension
    problem?: string
}

/** What had the focus last because of `target`, in any diff. */
let reached: ReturnType<typeof target>

/** What a view leaves behind for the next one of its tab, which is in another group then. */
const left = new WeakMap<Tab, { document: Document | undefined; state: EditorState; scroll: Scroll | undefined }>()

function Diff(props: { tab: DiffTab; group: number; isShown: boolean }) {
    let container!: HTMLDivElement
    /** Undefined until the view was on screen. */
    const [isWide, setWide] = createSignal<boolean>()
    const [changedOnDisk, setChangedOnDisk] = createSignal({})
    watch(
        () => (props.isShown && isEditable(props.tab) ? [props.tab.path] : []),
        () => setChangedOnDisk({}),
    )
    const load = async (_: unknown, { value }: { value: Loaded | undefined }): Promise<Loaded> => {
        const { tab } = props
        const read = () =>
            tab.kind === "commit"
                ? request<Sides>("GET", "/api/commits/file", { id: tab.id, path: tab.path } satisfies OfCommit)
                : request<Sides>("GET", "/api/changes/file", { path: tab.path, staged: tab.staged })
        try {
            const [sides, language] = await Promise.all([read(), syntaxOf(tab.path)])
            return { sides, language }
        } catch (error) {
            // Without a connection, the last text stays.
            if (isOffline(error) && value) return value
            return { ...value, problem: (error as Error).message }
        }
    }
    // A commit never changes, so it is read again only after the connection was lost.
    const news = () => (props.tab.kind === "commit" ? connection() === "open" : [git(), changedOnDisk()])
    // Every change of the tabs would load it again.
    const isShown = createMemo(() => props.isShown)
    const [loaded] = createResource(() => isShown() && news(), load)

    /** The document that the user edits here. Unsaved text stays in view, also when the file is gone. */
    const edited = createMemo<Document | undefined>((before) => {
        const { sides, problem } = loaded.latest ?? {}
        // A file that was gone is there again as soon as it is saved, and git says so only later.
        const isBack = sides?.canEdit === false && sides.after === "" && before?.isGone() === false
        return hasUnsavedText(props.tab) || (!problem && (sides?.canEdit || isBack)) ? documentAt(props.tab.path) : undefined
    })
    // The state of git also changes with other files, and the view must not move when the texts are the same.
    const [oldString, newString] = [createMemo(() => loaded.latest?.sides?.before), createMemo(() => loaded.latest?.sides?.after)]
    const lineEnds = createMemo(() => edited()?.lineEnds())
    const before = createMemo(() => {
        const [text, document] = [oldString(), edited()]
        lineEnds()
        return text === undefined ? undefined : untrack(() => (document?.linesOf ?? linesOf)(text))
    })
    const onDisk = createMemo(() => linesOf(newString() ?? ""))
    const texts = createMemo((): Texts | undefined => {
        const [document, old] = [edited(), before()]
        if (!document) return loaded.latest?.problem || !old ? undefined : { before: old, after: onDisk() }
        const after = document.text()
        // To compare, the version on disk takes the place of the one in git.
        return after && { before: document.compared() ?? old ?? after, after }
    })

    let shown: Shown | undefined
    let moved = left.get(props.tab)
    let scroll = moved?.scroll
    /** What the view was made for, and the texts that it has got last. */
    let made: { isWide: boolean; document: Document | undefined; texts: Texts } | undefined
    const destroy = () => {
        shown?.destroy()
        shown = made = undefined
    }
    onCleanup(() => {
        if (shown && made) left.set(props.tab, { document: made.document, state: shown.main.state, scroll })
        destroy()
    })
    onMount(() => {
        // A hidden view keeps its form, but the browser forgets its place.
        let wasHidden = false
        const observer = new ResizeObserver(() => {
            const isHidden = container.clientWidth === 0
            if (!isHidden) setWide(container.clientWidth >= MIN_TWO_COLUMNS)
            if (!isHidden && wasHidden && shown && scroll) scrollTo(shown, scroll)
            wasHidden = isHidden
        })
        observer.observe(container)
        onCleanup(() => observer.disconnect())
        const remember = () => {
            if (shown && container.clientWidth > 0) scroll = scrollOf(shown)
        }
        container.addEventListener("scroll", remember, { capture: true, passive: true })
    })

    /** The lines above can get the space that aligns them only after a jump. */
    const settle = (shown: Shown) => scrollTo(shown, scrollOf(shown))
    /** Also when the view is made, because it can be asked for before that. */
    const takeFocus = (goal: ReturnType<typeof target>) => {
        if (!shown || !goal || goal === reached || goal.group !== props.group || !isSame(goal.tab, props.tab)) return
        reached = goal
        if (goal.place) {
            goToPlace(shown.main, goal.place)
            settle(shown)
        }
        if (goal.takesFocus && mayTakeFocus(textIn(props.group))) shown.main.focus()
    }
    const follow = (shown: Shown, now: Texts) => {
        if (container.clientWidth > 0) scroll = scrollOf(shown)
        const old = scroll
        const changes = shown.update(now, made?.document?.step() ?? "full")
        if (!old) return
        scroll = { ...old, position: changes.mapPos(old.position) }
        scrollTo(shown, scroll)
    }
    const make = (isWide: boolean, document: Document | undefined, now: Texts) => {
        const old = shown && made ? { document: made.document, state: shown.main.state } : moved
        const state = old?.document === document && old?.state.doc.eq(now.after) ? old.state : undefined
        const hadFocus = shown?.main.hasFocus
        // When the file is gone or there again, it is another text, which starts at its top.
        if (old && old.document !== document) scroll = undefined
        moved = undefined
        destroy()

        const listener = EditorView.updateListener.of((update) => {
            if (!update.docChanged) return
            if (scroll) scroll = { ...scroll, position: update.changes.mapPos(scroll.position) }
            document?.edit(update.state.doc, stepOf(update))
        })
        const start: Start = {
            extensions: [common, find, codeMenu, loaded.latest?.language ?? []],
            main: [
                document ? [indentationOf(now.after), listener, features.of(none)] : readOnly,
                // The same text goes on with its undo history and its cursors.
                state ? historyField.init(() => state.field(historyField)) : [],
            ],
            selection: state?.selection,
            canEdit: document !== undefined,
        }
        shown = (isWide ? twoColumns : oneColumn)(container, now, start)
        made = { isWide, document, texts: now }
        shown.wrap?.()
        const first = state ? undefined : getChunks(shown.main.state)?.chunks[0]
        if (first) {
            shown.main.dispatch({ selection: { anchor: first.fromB } })
            scroll ??= { position: first.fromB, margin: shown.scroller.clientHeight / 3 }
        }
        if (hadFocus) shown.main.focus()
        if (scroll) scrollTo(shown, scroll)
        if (document) {
            const { main } = shown
            featuresOf(document).then((extension) => shown?.main === main && main.dispatch({ effects: features.reconfigure(extension) }))
        }
        takeFocus(untrack(target))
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
        const isThere = now.after === last.after || now.after.eq(shown.main.state.doc)
        if (now.before !== last.before || !isThere) follow(shown, now)
    })

    createEffect(
        on([isWrapping, isShown], ([_, isShown], before) => {
            // The columns of a hidden view cannot be aligned, so it follows when it is shown.
            if (!isShown || !shown?.wrap) return
            if (before?.[1]) wrapInPlace(shown, shown.wrap)
            else shown.wrap()
        }),
    )

    createEffect(() => takeFocus(target()))
    createEffect(
        on(
            step,
            (step) => {
                if (!step || step.group !== props.group || !shown || !props.isShown) return
                shown.main.focus()
                ;(step.by > 0 ? goToNextChunk : goToPreviousChunk)(shown.main)
                settle(shown)
            },
            { defer: true },
        ),
    )

    const note = () => {
        const { problem, sides } = loaded.latest ?? {}
        // The document has the same problem when it was read at the same time.
        return (problem !== edited()?.error() && problem) || sides?.note
    }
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

export default function DiffView(props: { group: Group }) {
    const diffs = () => props.group.tabs.filter((tab): tab is DiffTab => tab.kind !== "file" && !showsMedia(tab))
    return (
        <For each={diffs()}>
            {(tab) => (
                <Kept isShown={tab === selectedIn(props.group)}>
                    <Diff tab={tab} group={props.group.id} isShown={tab === selectedIn(props.group)} />
                </Kept>
            )}
        </For>
    )
}
