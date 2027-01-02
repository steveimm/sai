import { For, type JSX, onCleanup, onMount } from "solid-js"
import { leaveField } from "../page/phone.ts"

interface Props {
    question: string
    /** The first one has the focus. */
    choices: { name: string; run: () => void }[]
    cancel: () => void
    /** What the question is about, such as a list. */
    children?: JSX.Element
}

/** Asks before programs end together with the terminal or the folder in which they run. */
export function EndDialog(props: { running: string[]; place: "terminal" | "folder"; end: () => void; cancel: () => void }) {
    const names = () => [...new Set(props.running)].map((name) => `"${name}"`).join(", ")
    return (
        <Dialog
            question={`Still running in this ${props.place}: ${names()}. End ${props.running.length === 1 ? "it" : "them"}?`}
            choices={[{ name: "End", run: props.end }]}
            cancel={props.cancel}
        />
    )
}

/** A question that has to be answered before anything else. */
export function Dialog(props: Props) {
    let dialog!: HTMLDialogElement
    onMount(() => {
        leaveField()
        dialog.showModal()
    })
    // This also gives the focus back.
    onCleanup(() => dialog.close())
    return (
        <dialog ref={dialog} onCancel={() => props.cancel()}>
            <p>{props.question}</p>
            {props.children}
            <div class="choices">
                <For each={props.choices}>
                    {(choice) => (
                        <button type="button" class="action" onClick={() => choice.run()}>
                            {choice.name}
                        </button>
                    )}
                </For>
                <button type="button" class="action" onClick={() => props.cancel()}>
                    Cancel
                </button>
            </div>
        </dialog>
    )
}
