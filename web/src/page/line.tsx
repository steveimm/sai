import GitBranch from "lucide-solid/icons/git-branch"
import { lazy, Show } from "solid-js"
import { Dynamic } from "solid-js/web"
import { isEditable } from "../editor/unsaved.ts"
import { problem, setProblem } from "../git/remote.ts"
import { below, serverOf, unserved } from "../language/languages.ts"
import { Problem } from "../parts/problem.tsx"
import { git } from "../server.ts"
import { setShowsBranches, showsView } from "./panes.ts"
import { selectedTab } from "./tabs.ts"

const Exchange = lazy(() => import("../git/exchange.tsx"))

/** The line at the bottom: the branch, and what the language server of the selected file says. */
export function Line() {
    const server = () => {
        const tab = selectedTab()
        return tab && isEditable(tab) ? serverOf(tab.path) : undefined
    }
    const tooLarge = () => server() && unserved().has(selectedTab()?.path ?? "")
    const repository = () => (git()?.isHidden ? undefined : git())
    return (
        <Show when={repository() || server()}>
            {/* The view of the changes shows it itself. */}
            <Problem text={showsView("changes") ? undefined : problem()} showsEnd close={() => setProblem(undefined)} />
            <div class="status">
                <Show when={repository()}>
                    {(git) => (
                        <button type="button" class="branch one-line" title="Switch to a branch" onClick={() => setShowsBranches(true)}>
                            <GitBranch size={14} />
                            <span class="one-line">
                                {[git().branch ?? `No branch, at ${git().commit}`, git().unfinished].filter(Boolean).join(" · ")}
                            </span>
                        </button>
                    )}
                </Show>
                <Show when={repository()?.hasRemote}>
                    <Exchange />
                </Show>
                <Show when={tooLarge()} fallback={<Dynamic component={below()?.State} />}>
                    <span class="space" />
                    <span>○ {server()?.name} · file too large</span>
                </Show>
            </div>
        </Show>
    )
}
