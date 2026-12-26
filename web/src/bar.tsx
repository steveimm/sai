import { For, Show } from "solid-js"
import { actions } from "./keys.ts"
import { hasRung, isCode, mode, type Pane, setMode, setShowsFolders, showsBottom, showsLeft, showsSai } from "./panes.ts"
import { sessionName } from "./sai.tsx"
import { project } from "./server.ts"

/** Where each pane is in its icon, on whole pixels: the area that is filled while it is open, and the line in front of it. */
const PLACES: Record<Pane, { name: string; area: string; line: string }> = {
    left: { name: "Left pane", area: "M2 3h4v10H2z", line: "M5 3h1v10H5z" },
    bottom: { name: "Errors and warnings", area: "M2 9h12v4H2z", line: "M2 9h12v1H2z" },
    sai: { name: "sai", area: "M10 3h4v10h-4z", line: "M10 3h1v10h-1z" },
}

function PaneButton(props: { pane: Pane; isOpen: boolean; mark?: string }) {
    const place = () => PLACES[props.pane]
    const action = () => actions[props.pane]
    return (
        <button
            type="button"
            aria-label={place().name}
            aria-pressed={props.isOpen}
            title={`${place().name} · ${action().keys[0]}`}
            onClick={() => action().run()}
        >
            <svg width="16" height="16" viewBox="0 0 16 16" aria-hidden="true">
                <rect x="1.5" y="2.5" width="13" height="11" rx="1.5" fill="none" stroke="currentColor" />
                <path d={props.isOpen ? place().area : place().line} fill="currentColor" />
            </svg>
            <Show when={props.mark}>
                <span class="mark">{props.mark}</span>
            </Show>
        </button>
    )
}

/** The bar at the top: which folder and session the page shows, and what of it. */
export function Bar() {
    return (
        <header class="bar">
            <button type="button" class="folder path" title="Open another folder" onClick={() => setShowsFolders(true)}>
                <bdi>{project()?.name}</bdi>
            </button>
            <span class="session one-line" title={sessionName()}>
                {sessionName()}
            </span>
            <span class="space" />
            <div class="switch">
                <For each={["code", "chat"] as const}>
                    {(name) => (
                        <button type="button" aria-pressed={mode() === name} onClick={() => setMode(name)}>
                            {name === "code" ? "Code" : "Chat"}
                        </button>
                    )}
                </For>
            </div>
            {/* Their room stays, so that the switch does not move below the pointer. */}
            <div class="panes" classList={{ unused: !isCode() }}>
                <PaneButton pane="left" isOpen={showsLeft()} />
                <PaneButton pane="bottom" isOpen={showsBottom()} />
                <PaneButton pane="sai" isOpen={showsSai()} mark={hasRung() ? "●" : undefined} />
            </div>
        </header>
    )
}
