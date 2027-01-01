import "./style.css"
import { lazy, Match, Show, Switch } from "solid-js"
import { render } from "solid-js/web"
import { restoreUnsaved } from "./editor/unsaved.ts"
import { listenForPresses } from "./page/focus.ts"
import { listenForKeys } from "./page/keys.ts"
import { Layout } from "./page/layout.tsx"
import { setShowsFolders, showsFolders } from "./page/panes.ts"
import { followScreen } from "./page/phone.ts"
import { restoreTabs } from "./page/tabs.ts"
import { Dialog } from "./parts/dialog.tsx"
import { connection, exists, openAgain, project, reason, start } from "./server.ts"
import { restoreTerminals } from "./terminal/terminals.ts"

const Folders = lazy(() => import("./page/folders.tsx"))
const Login = lazy(() => import("./page/login.tsx"))

function Page() {
    return (
        <>
            <Show when={project()} keyed>
                {({ folder }) => {
                    restoreTabs(folder)
                    restoreTerminals(folder)
                    restoreUnsaved(folder)
                    return <Layout />
                }}
            </Show>
            <Switch>
                <Match when={connection() === "lost"}>
                    <div class="notice warning">■ No connection to sai serve</div>
                </Match>
                <Match when={connection() === "outdated"}>
                    <div class="notice warning">■ sai has another version now. Save your files, and the page loads itself again.</div>
                </Match>
                <Match when={connection() === "refused"}>
                    <Login />
                </Match>
                <Match when={connection() === "closed"}>
                    <div class="notice warning">
                        ■ {project()?.name ?? "The folder"} was closed.
                        <button type="button" class="action" onClick={openAgain}>
                            Open again
                        </button>
                    </div>
                </Match>
                <Match when={connection() === "missing"}>
                    <div class="notice error">
                        ✗ {reason()}
                        <button type="button" class="action" onClick={openAgain}>
                            Try again
                        </button>
                        <button type="button" class="action" onClick={() => setShowsFolders(true)}>
                            Open another folder
                        </button>
                    </div>
                </Match>
                <Match when={!exists()}>
                    <div class="notice warning">■ {project()?.name} is gone.</div>
                </Match>
            </Switch>
            <Show when={connection() === "asking"}>
                <Dialog
                    question={`Open ${reason()}? sai has not worked there yet, and starts with the settings of this folder.`}
                    choices={[{ name: "Open", run: openAgain }]}
                    cancel={() => location.assign("/")}
                />
            </Show>
            <Show when={showsFolders()}>
                <Folders />
            </Show>
        </>
    )
}

listenForKeys()
listenForPresses()
followScreen()
render(() => <Page />, document.body)
start()
