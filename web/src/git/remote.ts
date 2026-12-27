import { createSignal } from "solid-js"
import { createAttempt } from "../parts/attempt.ts"
import { request } from "../server.ts"
import type { Exchange } from "./next.ts"

/** What waits for a remote repository. The view of the changes and the line at the bottom can both start it. */
const [exchanging, setExchanging] = createSignal<Exchange>()
const { attempt, problem, setProblem } = createAttempt()

export { exchanging, problem, setProblem }

/** `branch` is the one that the user has seen. The server refuses it when another one is checked out by now. */
export async function exchange(step: Exchange, branch: string | null) {
    if (exchanging()) return
    setExchanging(step)
    await attempt(() => request("POST", `/api/changes/${step}`, { branch }))
    setExchanging(undefined)
}
