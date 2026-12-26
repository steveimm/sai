import GitBranch from "lucide-solid/icons/git-branch"
import { Show } from "solid-js"
import { Dynamic } from "solid-js/web"
import { below, serverOf } from "./languages.ts"
import { setShowsBranches } from "./panes.ts"
import { git } from "./server.ts"
import { selectedTab } from "./tabs.ts"
import { isEditable } from "./unsaved.ts"

/** The line at the bottom: the branch, and what the language server of the selected file says. */
export function Line() {
    const server = () => {
        const tab = selectedTab()
        return tab && isEditable(tab) ? serverOf(tab.path) : undefined
    }
    const repository = () => (git()?.isHidden ? undefined : git())
    return (
        <Show when={repository() || server()}>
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
                <Dynamic component={below()?.State} />
            </div>
        </Show>
    )
}
