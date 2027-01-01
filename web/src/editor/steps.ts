import { isolateHistory } from "@codemirror/commands"
import type { ViewUpdate } from "@codemirror/view"

/** How undo takes a change back: alone, as the start of a step, or together with what was typed right before it. */
export type Step = "full" | "before" | "joined"

/** That of a change in the view where it was made, by the rule of CodeMirror. It joins only what was typed or deleted. */
export function stepOf({ transactions }: ViewUpdate): Step {
    const isTyped = transactions.every((change) => !change.docChanged || change.isUserEvent("input.type") || change.isUserEvent("delete"))
    return isTyped ? "joined" : "before"
}

/** Gives a change the same step in another view. */
export const inStep = (step: Step) => (step === "joined" ? [] : isolateHistory.of(step))
