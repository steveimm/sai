import CloudUpload from "lucide-solid/icons/cloud-upload"
import RefreshCw from "lucide-solid/icons/refresh-cw"
import { Show } from "solid-js"
import { Dynamic } from "solid-js/web"
import { createPress } from "../parts/press.ts"
import { git } from "../server.ts"
import { countsOf, exchangeOf } from "./next.ts"
import { exchange, exchanging } from "./remote.ts"

/** The button beside the branch when it has a remote repository. */
export default function Exchange() {
    const remote = () => {
        const now = git()
        return now && exchangeOf(now, now.commit !== null)
    }
    const counts = () => {
        const now = git()
        return now && countsOf(now)
    }
    const isPublished = () => git()?.ahead !== null
    const { hold, release } = createPress(
        () => ({ step: remote()?.step, branch: git()?.branch ?? null }),
        () => `${git()?.branch} ${remote()?.name}`,
    )
    const start = () => {
        const { step, branch = null } = release() ?? {}
        if (step) exchange(step, branch)
    }
    return (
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
    )
}
