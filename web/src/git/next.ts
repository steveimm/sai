import type { Changes } from "../types/Changes.ts"

/** What sai asks of a remote repository. A push also publishes a branch that is not there yet. */
export type Exchange = "push" | "pull" | "sync"

/** What the one button above the changes does next, and what it says. */
export type Next = { step: "commit" | "commit all"; name: string } | { step: Exchange; name: string }

type State = Pick<Changes, "branch" | "hasRemote" | "ahead" | "behind">

/** The commits that are only there and only here, such as `↓1 ↑2`. */
export const countsOf = ({ ahead, behind }: State) => [behind && `↓${behind}`, ahead && `↑${ahead}`].filter(Boolean).join(" ")

/** What the branch and its remote repository need to be the same. Undefined without one of them, and before the first commit. */
export function exchangeOf(state: State, hasCommit: boolean): { step: Exchange; name: string } | undefined {
    const { branch, hasRemote, ahead, behind } = state
    if (!branch || !hasRemote || !hasCommit) return undefined
    if (ahead === null) return { step: "push", name: "Publish branch" }
    if (ahead > 0 && behind > 0) return { step: "sync", name: "Sync" }
    if (ahead > 0) return { step: "push", name: "Push" }
    // git knows new commits only after it has asked.
    return behind > 0 ? { step: "pull", name: "Pull" } : { step: "sync", name: "Sync" }
}

export function nextOf(changes: Pick<Changes, "staged" | "changed" | "isMerging" | "commits"> & State): Next {
    const { staged, changed, isMerging, commits } = changes
    // Staging everything would say that a conflict is solved, and a commit names it.
    const hasConflict = changed.some(({ letter }) => letter === "!")
    if (staged.length > 0 || isMerging || hasConflict) return { step: "commit", name: "Commit" }
    if (changed.length > 0) return { step: "commit all", name: "Commit all" }
    const next = exchangeOf(changes, commits.length > 0)
    const counts = countsOf(changes)
    if (!next || (!counts && next.step === "sync")) return { step: "commit", name: "Commit" }
    return { ...next, name: `${next.name} ${counts}`.trim() }
}
