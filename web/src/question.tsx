import "./question.css"
import { Show } from "solid-js"
import { allow } from "./large.ts"

/** Asks before a large file is loaded. The server says how large it is. */
export function Question(props: { text?: string; path: string }) {
    return (
        <Show when={props.text}>
            <div class="question">
                {props.text}
                <button type="button" class="action" onClick={() => allow(props.path)}>
                    Open anyway
                </button>
            </div>
        </Show>
    )
}
