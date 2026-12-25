import { type Accessor, createEffect, createMemo, createSignal, For, type JSX, onCleanup, onMount, Show } from "solid-js"

/** How many rows there are above and below the ones on screen, so that the keyboard can go on to them. */
const MARGIN = 10

/** A list with rows of the same height. Only those on screen exist, so it can have many thousands. The arrow keys go from name to name. */
export function Rows<Row>(props: {
    rows: Row[]
    children: (row: Accessor<NonNullable<Row>>) => JSX.Element
    /** Gets a function that scrolls to a row and can give the focus to its name. */
    onReady?: (show: (index: number, takesFocus: boolean) => void) => void
}) {
    let list!: HTMLDivElement
    const [height, setHeight] = createSignal(0)
    const [screen, setScreen] = createSignal({ top: 0, height: 0 })
    const look = () => setScreen({ top: list.scrollTop, height: list.clientHeight })
    onMount(() => {
        setHeight(Number.parseInt(getComputedStyle(list).getPropertyValue("--list-row"), 10))
        const observer = new ResizeObserver(look)
        observer.observe(list)
        onCleanup(() => observer.disconnect())
    })

    const first = createMemo(() => Math.max(0, Math.floor(screen().top / height()) - MARGIN))
    const count = createMemo(() => Math.ceil(screen().height / height()) + 2 * MARGIN)
    // A row keeps its element when others above it change, so the focus stays at its place on the screen.
    const indexes = createMemo(() => {
        const size = Math.min(count(), props.rows.length - first())
        return Array.from({ length: Math.max(0, size) }, (_, index) => first() + index)
    })

    const nameAt = (index: number) => list.querySelector<HTMLElement>(`[data-index="${index}"] button.name`)
    props.onReady?.((index, takesFocus) => {
        const top = index * height()
        list.scrollTop = Math.max(top + height() - list.clientHeight, Math.min(top, list.scrollTop))
        look()
        if (takesFocus) nameAt(index)?.focus()
    })
    /** The row with the focus. */
    let focused: number | undefined
    const enter = (event: FocusEvent) => {
        focused = Number((event.target as Element).closest<HTMLElement>("[data-index]")?.dataset.index)
    }
    const leave = (event: FocusEvent) => {
        if ((event.target as Element).isConnected) focused = undefined
    }
    /** The name of this row or the next one below it. */
    const focusFrom = (from: number) => {
        const size = props.rows.length
        for (let index = Math.min(from, size - 1); index < size; index++) {
            const name = nameAt(index)
            if (name) return name.focus()
        }
    }
    // The button with the focus can be gone, such as after it has moved its file to another place.
    createEffect(() => {
        props.rows
        if (focused !== undefined && !list.contains(document.activeElement)) focusFrom(focused)
    })
    // After an action, its button belongs to another file, and the next press of a key must not hit that.
    const leaveButton = (event: MouseEvent) => {
        if (focused !== undefined && (event.target as Element).closest("button:not(.name)")) focusFrom(focused)
    }

    const move = (event: KeyboardEvent) => {
        const step = { ArrowUp: -1, ArrowDown: 1 }[event.key]
        if (!step || focused === undefined) return
        event.preventDefault()
        // A title between two files has no name to press.
        ;(nameAt(focused + step) ?? nameAt(focused + 2 * step))?.focus()
    }
    return (
        // biome-ignore lint/a11y/noStaticElementInteractions: the buttons in the rows have the focus
        <div class="rows" ref={list} onScroll={look} onFocusIn={enter} onFocusOut={leave} onKeyDown={move} onClick={leaveButton}>
            <div style={{ height: `${props.rows.length * height()}px` }}>
                <For each={indexes()}>
                    {(index) => (
                        <Show when={props.rows[index]}>
                            {(row) => (
                                <div class="row" data-index={index} style={{ top: `${index * height()}px` }}>
                                    {props.children(row)}
                                </div>
                            )}
                        </Show>
                    )}
                </For>
            </div>
        </div>
    )
}
