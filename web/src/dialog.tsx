import { For, onCleanup, onMount } from "solid-js"

interface Props {
    question: string
    /** The first one has the focus. */
    choices: { name: string; run: () => void }[]
    cancel: () => void
}

/** A question that has to be answered before anything else. */
export function Dialog(props: Props) {
    let dialog!: HTMLDialogElement
    onMount(() => dialog.showModal())
    // This also gives the focus back.
    onCleanup(() => dialog.close())
    return (
        <dialog ref={dialog} onCancel={() => props.cancel()}>
            <p>{props.question}</p>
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
