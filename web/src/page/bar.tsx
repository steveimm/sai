import Moon from "lucide-solid/icons/moon"
import Sun from "lucide-solid/icons/sun"
import { For, Show } from "solid-js"
import { Button } from "../parts/button.tsx"
import { connection, project, sai, shortPath } from "../server.ts"
import { nameOfAgent } from "../terminal/sai.tsx"
import { actions } from "./keys.ts"
import { hasRung, isCode, mode, type Pane, setShowsAgents, setShowsFolders, showsBottom, showsLeft, showsSai } from "./panes.ts"
import { isPhone } from "./phone.ts"
import { isDark, switchTheme } from "./theme.ts"

/** Where each pane is in its icon, on whole pixels: the area that is filled while it is open, and the line in front of it. */
const PLACES: Record<Pane, { name: string; area: string; line: string }> = {
    left: { name: "Left pane", area: "M2 3h4v10H2z", line: "M5 3h1v10H5z" },
    bottom: { name: "Bottom pane", area: "M2 9h12v4H2z", line: "M2 9h12v1H2z" },
    sai: { name: "sai", area: "M10 3h4v10h-4z", line: "M10 3h1v10h-1z" },
}

function PaneButton(props: { pane: Pane; isOpen: boolean; mark?: string }) {
    const { name, area, line } = PLACES[props.pane]
    const { keys, run } = actions[props.pane]
    const Icon = ({ size }: { size: number }) => (
        <svg width={size} height={size} viewBox="0 0 16 16" aria-hidden="true">
            <rect x="1.5" y="2.5" width="13" height="11" rx="1.5" fill="none" stroke="currentColor" />
            <path d={props.isOpen ? area : line} fill="currentColor" />
        </svg>
    )
    return <Button name={name} shortcut={keys[0]} icon={Icon} size={16} isPressed={props.isOpen} mark={props.mark} press={run} />
}

/** The bar at the top: which folder and agent the page shows, and what of it, and the version of sai. */
export function Bar() {
    return (
        <header class="bar">
            <div class="names">
                <Show when={!isPhone()}>
                    <button type="button" class="folder path" title="Open another folder" onClick={() => setShowsFolders(true)}>
                        <bdi>{project()?.name}</bdi>
                    </button>
                </Show>
                <button
                    type="button"
                    class="agent one-line"
                    title={sai()?.folder ? `Agents · ${shortPath(sai()?.folder ?? "")}` : "Agents"}
                    disabled={connection() !== "open"}
                    onClick={() => setShowsAgents(true)}
                >
                    {nameOfAgent() ?? "No agent"}
                </button>
            </div>
            <span class="version one-line">sai v{project()?.version}</span>
            <div class="controls">
                <Show when={isCode()}>
                    <div class="panes">
                        <PaneButton pane="left" isOpen={showsLeft()} />
                        <PaneButton pane="bottom" isOpen={showsBottom()} />
                        <PaneButton pane="sai" isOpen={showsSai()} mark={hasRung() ? "●" : undefined} />
                    </div>
                </Show>
                <div class="modes">
                    <Button
                        name={isDark() ? "Switch to light" : "Switch to dark"}
                        icon={isDark() ? Moon : Sun}
                        size={16}
                        press={switchTheme}
                    />
                    <div class="switch">
                        <For each={isPhone() ? (["chat", "terminal"] as const) : (["code", "chat", "terminal"] as const)}>
                            {(name) => {
                                const label = name === "code" ? "Code" : name === "chat" ? "Chat" : "Terminal"
                                const { keys, run } = actions[`${name}Mode`]
                                return (
                                    <button type="button" aria-pressed={mode() === name} title={`${label} · ${keys[0]}`} onClick={run}>
                                        {label}
                                    </button>
                                )
                            }}
                        </For>
                    </div>
                </div>
            </div>
        </header>
    )
}
