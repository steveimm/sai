import type { JSX } from "solid-js"

/** A row of tabs. The wheel scrolls it to the side. */
export function TabBar(props: { children: JSX.Element }) {
    return (
        <div class="tabs" on:wheel={{ handleEvent: (event) => event.currentTarget.scrollBy(event.deltaY, 0), passive: true }}>
            {props.children}
        </div>
    )
}
