import "./style.css"
import { Match, Show, Switch } from "solid-js"
import { render } from "solid-js/web"
import { listenForKeys } from "./keys.ts"
import { Layout } from "./layout.tsx"
import { connection, project, start } from "./server.ts"
import { restoreTabs } from "./tabs.ts"
import { restoreUnsaved } from "./unsaved.ts"

function Page() {
    return (
        <>
            <Show when={project()} keyed>
                {({ folder }) => {
                    restoreTabs(folder)
                    restoreUnsaved(folder)
                    return <Layout />
                }}
            </Show>
            <Switch>
                <Match when={connection() === "lost"}>
                    <div class="notice warning">■ No connection to sai serve</div>
                </Match>
                <Match when={connection() === "refused"}>
                    <div class="notice error">✗ The login is missing or out of date. Open the address that sai serve shows.</div>
                </Match>
            </Switch>
        </>
    )
}

listenForKeys()
render(() => <Page />, document.body)
start()
