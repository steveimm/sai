import { type Component, createMemo } from "solid-js"
import { Dynamic } from "solid-js/web"
import { createPress } from "./press.ts"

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
    const { hold, release } = createPress(on, on, () => props.since ?? 0)
    const click = (event: MouseEvent) => {
        const pressed = release()
        // The second click of a double click is no action of its own.
        if (pressed && event.detail < 2) props.press(pressed)
    }
    return (
        <button
            type="button"
            class="icon"
            aria-label={props.name}
            title={props.name}
            disabled={props.isOff}
            onPointerDown={hold}
            onKeyDown={hold}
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
