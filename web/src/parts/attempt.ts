import { createSignal } from "solid-js"

export type Attempt = ReturnType<typeof createAttempt>["attempt"]

/** Runs actions that can fail. `problem` says why the last one has failed, whose result is undefined then. */
export function createAttempt() {
    const [problem, setProblem] = createSignal<string>()
    const attempt = async <Result>(action: () => Promise<Result>): Promise<Result | undefined> => {
        setProblem(undefined)
        try {
            return await action()
        } catch (error) {
            setProblem((error as Error).message)
        }
    }
    return { attempt, problem, setProblem }
}
