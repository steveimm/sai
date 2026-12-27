import CloudUpload from "lucide-solid/icons/cloud-upload"
import GitBranch from "lucide-solid/icons/git-branch"
import RefreshCw from "lucide-solid/icons/refresh-cw"
import { Show } from "solid-js"
import { Dynamic } from "solid-js/web"
import { isEditable } from "../editor/unsaved.ts"
import { countsOf, exchangeOf } from "../git/next.ts"
import { exchange, exchanging, problem, setProblem } from "../git/remote.ts"
import { below, serverOf, unserved } from "../language/languages.ts"
import { createPress } from "../parts/press.ts"
import { Problem } from "../parts/problem.tsx"
import { git } from "../server.ts"
import { setShowsBranches, showsView } from "./panes.ts"
import { selectedTab } from "./tabs.ts"

/** The line at the bottom: the branch, and what the language server of the selected file says. */
export function Line() {
    const server = () => {
        const tab = selectedTab()
        return tab && isEditable(tab) ? serverOf(tab.path) : undefined
    }
    const tooLarge = () => server() && unserved().has(selectedTab()?.path ?? "")
    const repository = () => (git()?.isHidden ? undefined : git())
    const remote = () => {
        const now = repository()
        return now && exchangeOf(now, now.commit !== null)
    }
    const counts = () => {
        const now = repository()
        return now && countsOf(now)
    }
    const isPublished = () => repository()?.ahead !== null
    const { hold, release } = createPress(
        () => ({ step: remote()?.step, branch: git()?.branch ?? null }),
        () => `${git()?.branch} ${remote()?.name}`,
    )
    const start = () => {
        const { step, branch = null } = release() ?? {}
        if (step) exchange(step, branch)
    }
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
                <Show when={remote()}>
                    {(next) => (
                        <button
                            type="button"
                            class="exchange"
                            title={next().name}
                            aria-label={next().name}
                            disabled={!!exchanging()}
                            onPointerDown={hold}
                            onKeyDown={hold}
                            onClick={start}
                        >
                            {exchanging() ? "●" : counts() || <Dynamic component={isPublished() ? RefreshCw : CloudUpload} size={14} />}
                        </button>
                    )}
                </Show>
                <Show when={tooLarge()} fallback={<Dynamic component={below()?.State} />}>
                    <span class="space" />
                    <span>○ {server()?.name} · file too large</span>
                </Show>
            </div>
        </Show>
    )
}
