import X from "lucide-solid/icons/x"
import { createEffect, Show } from "solid-js"
import { Button } from "./button.tsx"

interface Props {
    /** Without one, nothing is shown. */
    text?: string
    isWarning?: boolean
    /** Whether the reason is at the end of a long text. */
    showsEnd?: boolean
    close: () => void
}

/** Says why something was not done. A long text scrolls. */
export function Problem(props: Props) {
    let text!: HTMLSpanElement
    createEffect(() => props.text && text.scrollTo(0, props.showsEnd ? text.scrollHeight : 0))
    return (
        <Show when={props.text}>
            <div class="problem" classList={{ warning: props.isWarning }}>
                <span ref={text} class="text">
                    {props.isWarning ? "■" : "✗"} {props.text}
                </span>
                <div>
                    <Button name="Close" icon={X} size={14} press={props.close} />
                </div>
            </div>
        </Show>
    )
}
