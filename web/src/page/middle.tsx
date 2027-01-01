import { createMemo, lazy, Show } from "solid-js"
import { Dynamic } from "solid-js/web"
import { closing } from "../editor/unsaved.ts"
import { below } from "../language/languages.ts"
import { createAttempt } from "../parts/attempt.ts"
import { Problem } from "../parts/problem.tsx"
import { Groups } from "./groups.tsx"
import { Line } from "./line.tsx"
import { isCode, mode, showsShell } from "./panes.ts"

const CloseDialog = lazy(() => import("./close-dialog.tsx"))
const Terminals = lazy(() => import("./bottom.tsx"))

/** The open files and changes in their groups, and the terminals. */
export function Middle() {
    // Keep the shells and their scrollback when another view covers them.
    const loaded = createMemo<boolean>((before) => before || showsShell(), false)
    const { attempt, problem, setProblem } = createAttempt()
    return (
        <section class="middle" hidden={mode() === "chat"}>
            <Show when={isCode()}>
                <Problem text={problem()} close={() => setProblem(undefined)} />
            </Show>
            <Groups attempt={attempt} />
            <Show when={loaded()}>
                <Terminals />
            </Show>
            <Show when={isCode()}>
                <Dynamic component={below()?.Over} />
                <Line />
            </Show>
            <Show when={closing()}>{(closing) => <CloseDialog tab={closing().tab} group={closing().group} />}</Show>
        </section>
    )
}
