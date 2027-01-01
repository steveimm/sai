import { For, onCleanup, onMount, Show } from "solid-js"
import { render } from "solid-js/web"
import { closeMenu, rememberClose } from "./menu.ts"

export interface Item {
    name: string
    shortcut?: string
    run: () => void
}

/** A place in the window. */
export interface Point {
    x: number
    y: number
}

interface Props {
    at: Point
    items: Item[]
    close: () => void
}

function Menu(props: Props) {
    let menu!: HTMLDivElement
    const before = document.activeElement as HTMLElement | null
    const list = before?.closest<HTMLElement>(".rows")
    onMount(() => {
        menu.style.left = `${Math.max(0, Math.min(props.at.x, innerWidth - menu.offsetWidth))}px`
        menu.style.top = `${Math.max(0, Math.min(props.at.y, innerHeight - menu.offsetHeight))}px`
        menu.querySelector("button")?.focus()
    })
    const leave = () => {
        // Its row can be gone by now.
        ;(before?.isConnected ? before : list)?.focus()
        props.close()
    }
    rememberClose(leave)
    // A press on a button elsewhere takes no focus from the menu, see `listenForPresses`.
    const pressOutside = (event: PointerEvent) => !menu.contains(event.target as Node) && leave()
    addEventListener("pointerdown", pressOutside, { capture: true })
    onCleanup(() => {
        removeEventListener("pointerdown", pressOutside, { capture: true })
        rememberClose(undefined)
    })
    const press = (event: KeyboardEvent) => {
        const buttons = [...menu.querySelectorAll("button")]
        const index = buttons.indexOf(document.activeElement as HTMLButtonElement)
        const next = { ArrowDown: index + 1, ArrowUp: index - 1, Home: 0, End: -1 }[event.key]
        if (next !== undefined) buttons.at(next % buttons.length)?.focus()
        else if (event.key === "Escape" || event.key === "Tab") leave()
        else return
        event.preventDefault()
        event.stopPropagation()
    }
    return (
        <div
            class="menu"
            role="menu"
            ref={menu}
            onKeyDown={press}
            onContextMenu={(event) => event.preventDefault()}
            onFocusOut={(event) => !menu.contains(event.relatedTarget as Node | null) && props.close()}
        >
            <For each={props.items}>
                {(item) => (
                    <button
                        type="button"
                        class="item"
                        role="menuitem"
                        onClick={() => {
                            leave()
                            item.run()
                        }}
                    >
                        {item.name}
                        <Show when={item.shortcut}>
                            <span class="shortcut">{item.shortcut}</span>
                        </Show>
                    </button>
                )}
            </For>
        </div>
    )
}

/** Opens a menu, such as that of a right click. */
export function openMenu(at: Point, items: Item[]) {
    closeMenu()
    const place = document.body.appendChild(document.createElement("div"))
    const remove = render(() => <Menu at={at} items={items} close={close} />, place)
    function close() {
        remove()
        place.remove()
    }
}
