import { type Component, Show } from "solid-js"
import { Dynamic } from "solid-js/web"

interface Props {
    name: string
    shortcut?: string
    icon: Component<{ size: number }>
    size: number
    isPressed?: boolean
    /** For a button that shows and hides something. */
    isExpanded?: boolean
    isOff?: boolean
    mark?: string
    press: () => void
}

/** A button that is only an icon. */
export function Button(props: Props) {
    return (
        <button
            type="button"
            class="icon"
            aria-label={props.name}
            aria-pressed={props.isPressed}
            aria-expanded={props.isExpanded}
            title={[props.name, props.shortcut].filter(Boolean).join(" · ")}
            disabled={props.isOff}
            onClick={() => props.press()}
        >
            <Dynamic component={props.icon} size={props.size} />
            <Show when={props.mark}>
                <span class="mark">{props.mark}</span>
            </Show>
        </button>
    )
}
