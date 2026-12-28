import { type Accessor, createEffect, createMemo, createSignal, For, type JSX, on, onCleanup, onMount, Show } from "solid-js"
import { chainOf, stickyAt } from "./sticky.ts"

/** How many rows there are above and below the ones on screen, so that the keyboard can go on to them. */
const MARGIN = 10
/** As in VS Code: how many folders stay at the top, and which part of the height they take at most. */
const [MAX_STICKY, MAX_STICKY_PART] = [7, 0.4]

/** Scrolls to a row and can give the focus to its name. Without an index, the list itself gets it, and no row is selected. */
export type ShowRow = (index: number | undefined, takesFocus: boolean) => void

/** A list with rows of the same height. Only those on screen exist, so it can have many thousands. The arrow keys go from name to name. */
export function Rows<Row>(props: {
    rows: Row[]
    /** `isCopy` is true for a folder at the top, whose own row is above the screen. */
    children: (row: Accessor<NonNullable<Row>>, isCopy: boolean) => JSX.Element
    /**
     * With it, a row keeps its element and its focus when it moves, and no other one gets the focus when it is gone.
     * Without it, both stay at their place on the screen.
     */
    keyOf?: (row: Row) => string
    /** With it, the folders around the first row on the screen stay at the top. Returns the index of the one around a row, or -1. */
    parentOf?: (row: Row) => number
    onReady?: (show: ShowRow) => void
}) {
    let list!: HTMLDivElement
    const [height, setHeight] = createSignal(0)
    const [screen, setScreen] = createSignal({ top: 0, height: 0 })
    const parentAt = (index: number) => (props.rows[index] ? (props.parentOf?.(props.rows[index]) ?? -1) : undefined)
    const maxSticky = createMemo(() => Math.floor(Math.min(MAX_STICKY, (MAX_STICKY_PART * screen().height) / height())))
    /** The folders at the top, with the innermost one first, so that it is drawn below the others when it leaves. */
    const sticky = createMemo(() => {
        const found = props.parentOf ? stickyAt(screen().top / height(), maxSticky(), parentAt) : []
        return new Map(found.reverse().map((folder) => [keyAt(folder.index), folder]))
    })
    /** How much of the list is below the folders at the top. */
    const stickyEnd = () => {
        const [last] = sticky().values()
        return last ? (last.y + 1) * height() : 0
    }
    /** How much is below them once this row is the first one that is not. */
    const stickyAbove = (index: number) =>
        props.parentOf ? Math.min(chainOf(index, (at) => parentAt(at) ?? -1).length - 1, maxSticky()) * height() : 0
    /** The first row that is not below a folder at the top, and how much of it is above the screen. */
    let anchor: { key: string | number; above: number } | undefined
    const look = () => {
        const { scrollTop: top, clientHeight } = list
        setScreen({ top, height: clientHeight })
        const index = Math.floor((top + stickyEnd()) / height())
        anchor = props.rows[index] && { key: keyAt(index), above: top - index * height() }
    }
    onMount(() => {
        setHeight(Number.parseInt(getComputedStyle(list).getPropertyValue("--list-row"), 10))
        const observer = new ResizeObserver(look)
        observer.observe(list)
        onCleanup(() => observer.disconnect())
    })

    const first = createMemo(() => Math.max(0, Math.floor(screen().top / height()) - MARGIN))
    const count = createMemo(() => Math.ceil(screen().height / height()) + 2 * MARGIN)
    const [held, setHeld] = createSignal<string>()
    const keyAt = (index: number) => props.keyOf?.(props.rows[index]) ?? index
    /** The index of each row that exists. The one that is held has the focus and stays when it leaves the screen. */
    const places = createMemo(() => {
        const last = Math.min(first() + count(), props.rows.length)
        const indexes = Array.from({ length: Math.max(0, last - first()) || 0 }, (_, index) => first() + index)
        const other = held() === undefined ? -1 : props.rows.findIndex((_, index) => keyAt(index) === held())
        if (other >= 0 && other < first()) indexes.unshift(other)
        else if (other >= last) indexes.push(other)
        return new Map(indexes.map((index) => [keyAt(index), index]))
    })

    /** At the end of a scrolled list, a row that goes would pull another one below the pointer, so its room stays until the next scroll. */
    const length = createMemo(() => {
        const [{ top, height: seen }, all] = [screen(), props.rows.length * height()]
        return top > 0 && all > top ? Math.max(all, top + seen) : all
    })

    const nameAt = (index: number) => list.querySelector<HTMLElement>(`:not(.sticky) > [data-index="${index}"] :is(button.name, input)`)
    const firstOnScreen = () => Math.min(Math.ceil((list.scrollTop + stickyEnd()) / height()), props.rows.length - 1)
    /** Scrolls only as far as needed to see the whole row. */
    const reveal = (index: number) => {
        const top = index * height()
        list.scrollTop = Math.max(top + height() - list.clientHeight, Math.min(top - stickyAbove(index), list.scrollTop))
    }
    props.onReady?.((index, takesFocus) => {
        // The height can be new, such as right after the list was hidden.
        look()
        if (index !== undefined) reveal(index)
        look()
        if (!takesFocus) return
        const goal = index ?? -1
        // In an effect, the list draws its rows only afterwards.
        if (!nameAt(goal)) queueMicrotask(() => document.activeElement === list && nameAt(goal)?.focus())
        ;(nameAt(goal) ?? list).focus()
    })
    /** The row with the focus. When it is gone and the list itself has the focus, the one at its place. */
    let focused: number | undefined
    const enter = (event: FocusEvent) => {
        const row = (event.target as Element).closest<HTMLElement>("[data-index]")
        if (!row) return
        focused = Number(row.dataset.index)
        if (props.keyOf) setHeld(props.keyOf(props.rows[focused]))
    }
    const leave = (event: FocusEvent) => {
        if (!(event.target as Element).isConnected) return
        focused = undefined
        setHeld(undefined)
    }
    /** The name of this row or the next one below it. */
    const focusFrom = (from: number) => {
        const size = props.rows.length
        for (let index = Math.min(from, size - 1); index < size; index++) {
            const name = nameAt(index)
            if (name) return name.focus()
        }
        list.focus()
    }
    // The button with the focus can be gone, such as after it has moved its file to another place.
    createEffect(() => {
        const place = places().get(held() ?? -1)
        if (focused === undefined || document.activeElement === list) return
        focused = place ?? focused
        if (list.contains(document.activeElement)) return
        if (document.activeElement !== document.body) focused = undefined
        // The next key would be meant for the row that is gone, so no other one gets it.
        else if (props.keyOf && place === undefined) list.focus()
        else focusFrom(focused)
    })
    // Rows that come and go above do not move those on the screen.
    createEffect(
        on(
            () => props.rows,
            (rows) => {
                const index = props.keyOf && anchor && list.scrollTop > 0 ? rows.findIndex((_, index) => keyAt(index) === anchor?.key) : -1
                if (anchor && index >= 0) list.scrollTop = index * height() + anchor.above
                look()
            },
            { defer: true },
        ),
    )
    // After an action, its button belongs to another file, and the next press of a key must not hit that.
    const leaveButton = (event: MouseEvent) => {
        if (focused !== undefined && (event.target as Element).closest("button:not(.name)")) focusFrom(focused)
    }

    const move = (event: KeyboardEvent) => {
        const step = { ArrowUp: -1, ArrowDown: 1 }[event.key]
        if (!step) return
        event.preventDefault()
        const isBetween = event.target === list
        const from = focused ?? firstOnScreen()
        const next = isBetween && step > 0 ? from : from + step
        // A title between two files has no name to press.
        const goal = nameAt(next) ? next : next + step
        if (!nameAt(goal)) return
        if (props.parentOf) reveal(goal)
        nameAt(goal)?.focus()
    }

    /** The folder at the top that is clicked. */
    let clicked: { key: string | number; place: number } | undefined
    const holdSticky = (event: MouseEvent) => {
        clicked = undefined
        // A press on one of them and a release on another is a click on neither.
        const row = (event.target as Element).closest<HTMLElement>("[data-index]")
        if (!row) return
        const key = keyAt(Number(row.dataset.index))
        // One that is on its way out comes back as a whole.
        clicked = { key, place: Math.ceil(sticky().get(key)?.y ?? 0) }
    }
    /** Puts the row of the folder below the pointer, so that a second click hits nothing else. */
    const leaveSticky = () => {
        const index = props.rows.findIndex((_, index) => keyAt(index) === clicked?.key)
        if (!clicked || index < 0) return
        const top = (index - clicked.place) * height()
        clicked = undefined
        // The end of the list has to make room first.
        setScreen({ top, height: list.clientHeight })
        list.scrollTop = top
        look()
        nameAt(index)?.focus({ preventScroll: true })
    }
    return (
        // biome-ignore lint/a11y/noStaticElementInteractions: the buttons in the rows have the focus
        <div
            class="rows"
            ref={list}
            tabIndex={-1}
            onScroll={look}
            onFocusIn={enter}
            onFocusOut={leave}
            onKeyDown={move}
            onClick={leaveButton}
        >
            <Show when={props.parentOf}>
                <div class="sticky" aria-hidden="true" on:click={{ handleEvent: holdSticky, capture: true }} onClick={leaveSticky}>
                    <For each={[...sticky().keys()]}>
                        {(key) => {
                            const folder = () => sticky().get(key)
                            return (
                                <Show when={props.rows[folder()?.index ?? -1]}>
                                    {(row) => (
                                        <div class="row" data-index={folder()?.index} style={{ top: `${(folder()?.y ?? 0) * height()}px` }}>
                                            {props.children(row, true)}
                                        </div>
                                    )}
                                </Show>
                            )
                        }}
                    </For>
                </div>
            </Show>
            <div style={{ height: `${length()}px` }}>
                <For each={[...places().keys()]}>
                    {(key) => {
                        const index = () => places().get(key) ?? -1
                        return (
                            <Show when={props.rows[index()]}>
                                {(row) => (
                                    <div
                                        class="row"
                                        data-index={index()}
                                        style={{ top: `${index() * height()}px`, "--above": `${stickyAbove(index())}px` }}
                                    >
                                        {props.children(row, false)}
                                    </div>
                                )}
                            </Show>
                        )
                    }}
                </For>
            </div>
        </div>
    )
}
