import { type Accessor, createEffect, createMemo, on } from "solid-js"

/** How long a button waits after it got another meaning, in milliseconds. A press before that was meant for what was there. */
const NEW_THINGS = 500

/**
 * What a button stood for when it was pressed. That can change until it is released, because the agent works at the same time.
 * `since` changes with the meaning, and can say when the user has got it.
 */
export function createPress<Meaning>(meaning: Accessor<Meaning>, since: Accessor<unknown>, now = () => performance.now()) {
    let changed = 0
    // News with the same meaning do not count.
    createEffect(on(createMemo(since), () => (changed = now())))
    const take = () => ({ meaning: performance.now() - changed < NEW_THINGS ? undefined : meaning() })
    let pressed: ReturnType<typeof take> | undefined
    return {
        hold: () => {
            pressed = take()
        },
        /** Undefined when the user cannot have read it yet. */
        release: () => {
            // A click without a press comes from a tool, such as a screen reader.
            const { meaning } = pressed ?? take()
            pressed = undefined
            return meaning
        },
    }
}
