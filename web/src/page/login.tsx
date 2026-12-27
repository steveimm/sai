import { createSignal, onCleanup, onMount } from "solid-js"
import { logIn } from "../server.ts"
import { isFocusLost, keepFocus } from "./focus.ts"

/** Asks for the token, which is another one each time that `sai serve` starts. */
export default function Login() {
    let field!: HTMLInputElement
    const [isWrong, setWrong] = createSignal(false)
    const submit = async (event: SubmitEvent) => {
        event.preventDefault()
        setWrong(!(await logIn(field.value)))
        field.select()
    }
    // The user can be typing in the editor when the server has started again.
    onMount(() => isFocusLost() && field.focus())
    onCleanup(() => setTimeout(keepFocus))
    return (
        <form class="notice error" onSubmit={submit}>
            {isWrong() ? "✗ This token is wrong." : "✗ The login is missing or out of date. Enter the token that sai serve shows."}
            <input ref={field} aria-label="Token" placeholder="Token" autocomplete="off" spellcheck={false} />
            <button type="submit" class="action">
                Log in
            </button>
        </form>
    )
}
