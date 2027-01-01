import { createSignal } from "solid-js"
import { createPress } from "../parts/press.ts"
import { isText, remembered } from "../remembered.ts"

const [text, setText] = remembered("message to sai", "", isText)

interface Props {
    isOff: boolean
    /** Gives a message to sai and says when it is there. */
    send: (text: string, received: () => void) => void
}

/** Where the keyboard of a phone can correct and suggest words. Its keys never send, so a new line needs no other key. */
export default function Message(props: Props) {
    const [received, setReceived] = createSignal(0)
    // The second tap of a double tap would send what the first one has left in the input box of sai.
    const { hold, release } = createPress(text, received)
    const send = () => {
        const sent = release()
        if (sent === undefined) return
        props.send(sent, () => {
            // The user can have gone on writing.
            if (text().startsWith(sent)) setText(text().slice(sent.length))
            setReceived(received() + 1)
        })
    }
    return (
        <div class="message">
            <textarea
                aria-label="Message to sai"
                placeholder="Message"
                rows={2}
                value={text()}
                onInput={(event) => setText(event.currentTarget.value)}
            />
            <button type="button" class="action" disabled={props.isOff} onPointerDown={hold} onClick={send}>
                Send
            </button>
        </div>
    )
}
