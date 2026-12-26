import { createSignal } from "solid-js"
import { createAttempt } from "./attempt.ts"
import type { Exchange } from "./next.ts"
import { request } from "./server.ts"

/** What waits for a remote repository. The view of the changes and the line at the bottom can both start it. */
const [exchanging, setExchanging] = createSignal<Exchange>()
const { attempt, problem, setProblem } = createAttempt()

export { exchanging, problem, setProblem }

export async function exchange(step: Exchange) {
    if (exchanging()) return
    setExchanging(step)
    await attempt(() => request("POST", `/api/changes/${step}`))
    setExchanging(undefined)
}
