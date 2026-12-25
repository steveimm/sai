import { createMemo, type JSX, Show } from "solid-js"

/** Makes a view when it is shown for the first time, and keeps it as it is while it is hidden. */
export function Kept(props: { isShown: boolean; children: JSX.Element }) {
    const wasShown = createMemo<boolean>((before) => before || props.isShown, false)
    return (
        <Show when={wasShown()}>
            <div class="view" hidden={!props.isShown}>
                {props.children}
            </div>
        </Show>
    )
}
