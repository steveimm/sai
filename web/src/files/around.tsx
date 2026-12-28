import { createMemo, createSignal, onCleanup, onMount } from "solid-js"
import { keepFocus } from "../page/focus.ts"
import { goTo, openTab, previewTab, selectedTab } from "../page/tabs.ts"
import { createAttempt } from "../parts/attempt.ts"
import { Problem } from "../parts/problem.tsx"
import { Rows, type ShowRow } from "../parts/rows.tsx"
import { folderOf, isOutside } from "../paths.ts"
import { request } from "../server.ts"
import type { Entry } from "../types/Entry.ts"
import type { Location } from "../types/Location.ts"
import { locate } from "./locate.ts"
import { isIn, keyOf, partsOf, type Row, rowsOf } from "./tree.ts"
import { pressIn, rowOf } from "./tree-keys.ts"
import { FileRow } from "./tree-row.tsx"

/** What is in the folder around a file or a folder, below its name in the path above the text. */
export default function Around(props: { path: string; left: number; close: () => void }) {
    let list!: HTMLDivElement
    let show!: ShowRow
    const top = folderOf(props.path)
    const [entries, setEntries] = createSignal<ReadonlyMap<string, Entry[]>>(new Map())
    const [open, setOpen] = createSignal<string[]>([])
    /** The path of the row that had the focus last. */
    const [chosen, setChosen] = createSignal(props.path)
    const { attempt, problem, setProblem } = createAttempt()
    const rows = createMemo(() => rowsOf(entries(), open(), undefined, top))

    const load = async (path: string) => {
        const found = await attempt(() =>
            request<Entry[]>("GET", "/api/files", { path } satisfies Location, { isAnywhere: isOutside(path) }),
        )
        if (found) setEntries(new Map(entries()).set(path, found))
    }
    const switchFolder = (row: Row) => {
        const parts = partsOf(row)
        setOpen(row.isOpen ? open().filter((path) => !parts.includes(path)) : [...open(), ...parts])
        if (!row.isOpen) load(row.path)
    }
    let isGone = false
    const click = async (event: MouseEvent, row: Row) => {
        if (row.isFolder) return switchFolder(row)
        const path = isOutside(row.path) ? await attempt(() => locate(row.path)) : row.path
        if (!path || isGone) return
        // The keyboard makes a click without a count.
        goTo({ kind: "file", path }, undefined, event.detail === 0 ? openTab : previewTab)
        props.close()
    }

    const before = document.activeElement as HTMLElement | null
    onMount(async () => {
        list.focus()
        await load(top)
        const index = rows().findIndex((row) => isIn(row, props.path))
        if (list.contains(document.activeElement)) show(index < 0 ? undefined : index, true)
    })
    const pressOutside = ({ target }: PointerEvent) => {
        // A click on a part of the path closes this list itself, or opens another one.
        if (!list.contains(target as Node) && !(target as Element).closest(".crumbs button")) props.close()
    }
    addEventListener("pointerdown", pressOutside, { capture: true })
    onCleanup(() => {
        isGone = true
        removeEventListener("pointerdown", pressOutside, { capture: true })
        // Otherwise the user has gone to another place already.
        if (!list.contains(document.activeElement)) return
        before?.focus()
        queueMicrotask(keepFocus)
    })
    // When it is gone, the list of another part can be open already.
    const leave = ({ relatedTarget: next }: FocusEvent) => next && !isGone && !list.contains(next as Node) && props.close()
    const press = (event: KeyboardEvent) => {
        if (event.key !== "Escape" && event.key !== "Tab") return pressIn({ rows: rows(), show, switchFolder }, event)
        event.preventDefault()
        props.close()
    }
    const choose = (event: FocusEvent) => setChosen(rowOf(event, rows())?.path ?? chosen())
    return (
        // biome-ignore lint/a11y/noStaticElementInteractions: the buttons in the rows have the focus
        <div
            class="around"
            style={{ "--start": `${props.left}px` }}
            ref={list}
            tabIndex={-1}
            onKeyDown={press}
            onFocusIn={choose}
            onFocusOut={leave}
        >
            <Rows rows={rows()} keyOf={keyOf} parentOf={(row) => row.parent} onReady={(ready) => (show = ready)}>
                {(row, isCopy) => (
                    <FileRow
                        item={row()}
                        isCopy={isCopy}
                        isPressed={row().path === selectedTab()?.path}
                        isChosen={isIn(row(), chosen())}
                        isDim={row().isIgnored}
                        onClick={(event) => click(event, row())}
                    />
                )}
            </Rows>
            <Problem text={problem()} close={() => setProblem(undefined)} />
        </div>
    )
}
