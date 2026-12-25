import { historyField } from "@codemirror/commands"
import { getChunks, goToNextChunk, goToPreviousChunk } from "@codemirror/merge"
import { type Extension, Text } from "@codemirror/state"
import { EditorView } from "@codemirror/view"
import { createEffect, createMemo, createResource, createSignal, For, on, onCleanup, onMount, Show, untrack } from "solid-js"
import { common, indentationOf, languageOf } from "./codemirror.ts"
import { goTo, oneColumn, type Place, placeOf, readOnly, type Shown, type Start, type Texts, twoColumns } from "./columns.tsx"
import { type Document, documentAt, olderText } from "./documents.ts"
import { find } from "./find.tsx"
import { Kept } from "./kept.tsx"
import { Notices } from "./notices.tsx"
import { git, RequestError, request, watch } from "./server.ts"
import { isSame, selectedTab, step, type Tab, tabs, target } from "./tabs.ts"
import type { Sides } from "./types/Sides.ts"
import { unsaved } from "./unsaved.ts"

/** Below this width in pixels, both sides are in one column, as in VS Code. */
const MIN_TWO_COLUMNS = 900

type DiffTab = Extract<Tab, { kind: "diff" }>

const linesOf = (text: string) => Text.of(text.split(/\r\n?|\n/))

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
    const edited = createMemo<Document | undefined>((before) => {
        const { canEdit, problem, texts } = loaded.latest ?? {}
        // A file that was gone is there again as soon as it is saved, and git says so only later.
        const isBack = !canEdit && texts?.after.length === 0 && before?.isGone() === false
        return isUnsaved() || (!problem && (canEdit || isBack)) ? documentAt(props.tab.path) : undefined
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
    let made: { isWide: boolean; document: Document | undefined; texts: Texts } | undefined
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

    /** Also when the view is made, because it can be asked for before that. */
    const takeFocus = (goal: ReturnType<typeof target>) => {
        if (!shown || !goal?.takesFocus || goal === reached || !isSame(goal.tab, props.tab)) return
        reached = goal
        shown.main.focus()
    }
    const follow = (shown: Shown, now: Texts) => {
        if (container.clientWidth > 0) place = placeOf(shown)
        const old = place
        const changes = shown.update(now)
        if (!old) return
        place = { ...old, position: changes.mapPos(old.position) }
        goTo(shown, place)
    }
    const make = (isWide: boolean, document: Document | undefined, now: Texts) => {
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
        // At the start of the text, the cursor would be in folded lines.
        const first = state ? undefined : getChunks(shown.main.state)?.chunks[0]
        if (first) shown.main.dispatch({ selection: { anchor: first.fromB } })
        if (hadFocus) shown.main.focus()
        if (place) goTo(shown, place)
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
        const isThere = now.after === last.after || now.after === shown.main.state.doc
        if (now.before !== last.before || !isThere) follow(shown, now)
    })

    createEffect(() => takeFocus(target()))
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
        const { problem, note } = loaded.latest ?? {}
        // The document has the same problem when it was read at the same time.
        return problem === edited()?.error() ? note : (problem ?? note)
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
