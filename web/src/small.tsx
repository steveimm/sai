import { type Component, createEffect, createMemo, untrack } from "solid-js"
import { Dynamic } from "solid-js/web"

/** How long a button waits after it got something else, in milliseconds. A press before that was meant for what was there. */
const NEW_THINGS = 500

interface Item {
    /** Changes with everything that the action depends on. */
    id: string
}

const isSameList = (one: Item[], other: Item[]) => one.length === other.length && one.every(({ id }, index) => id === other[index].id)

interface SmallProps<Kind extends Item> {
    name: string
    icon: Component<{ size: number }>
    /** The files, the commit or the match on which it acts. */
    on: Kind[]
    /** When the list has arrived that is on screen. */
    since?: number
    isOff: boolean
    press: (on: Kind[]) => void
}

/** Acts on what it stood for when it was pressed. The list can move until it is released. */
export function Small<Kind extends Item>(props: SmallProps<Kind>) {
    const on = createMemo(() => props.on, undefined, { equals: isSameList })
    let since = 0
    createEffect(() => {
        on()
        since = untrack(() => props.since) ?? 0
    })
    const take = () => ({ on: performance.now() - since < NEW_THINGS ? undefined : on() })
    let pressed: ReturnType<typeof take> | undefined
    const click = (event: MouseEvent) => {
        // A click without a press comes from a tool, such as a screen reader.
        const { on } = pressed ?? take()
        pressed = undefined
        // The second click of a double click is no action of its own.
        if (on && event.detail < 2) props.press(on)
    }
    return (
        <button
            type="button"
            aria-label={props.name}
            title={props.name}
            disabled={props.isOff}
            onPointerDown={() => {
                pressed = take()
            }}
            onKeyDown={() => {
                pressed = take()
            }}
            onClick={click}
        >
            <Dynamic component={props.icon} size={14} />
        </button>
    )
}

/** One press of a key is one action, also when it is held. */
export function ignoreRepeated(event: KeyboardEvent) {
    if (event.repeat && event.key === "Enter" && event.target instanceof HTMLButtonElement) event.preventDefault()
}
