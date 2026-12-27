import Plus from "lucide-solid/icons/plus"
import X from "lucide-solid/icons/x"
import { createEffect, createRenderEffect, For, type JSX, lazy, Show } from "solid-js"
import { Dynamic } from "solid-js/web"
import { below, places, setPlaces } from "../language/languages.ts"
import { Button } from "../parts/button.tsx"
import { EndDialog } from "../parts/dialog.tsx"
import { Kept } from "../parts/kept.tsx"
import { Problem } from "../parts/problem.tsx"
import { terminals } from "../server.ts"
import {
    asking,
    closeBottom,
    closeTerminal,
    problem,
    setAsking,
    setProblem,
    shownTab,
    showTab,
    showTerminal,
    startTerminal,
    wantsFocus,
} from "../terminal/terminals.ts"
import { Border } from "./border.tsx"
import { actions } from "./keys.ts"
import { showsBottom } from "./panes.ts"
import { TabBar } from "./tab-bar.tsx"

const ShellView = lazy(() => import("../terminal/shell.tsx"))

function Tab(props: { id: string; show: () => void; close?: () => void; children: JSX.Element }) {
    let tab!: HTMLDivElement
    const isShown = () => shownTab() === props.id
    createEffect(() => showsBottom() && isShown() && tab.scrollIntoView({ block: "nearest", inline: "nearest" }))
    return (
        <div class="tab" classList={{ selected: isShown() }} ref={tab}>
            <button
                type="button"
                class="name"
                aria-pressed={isShown()}
                onClick={props.show}
                onAuxClick={(event) => event.button === 1 && props.close?.()}
            >
                {props.children}
            </button>
            <Show when={props.close}>
                {(close) => (
                    <button type="button" class="close" aria-label="Close" title="Close" onClick={() => close()()}>
                        <X size={14} />
                    </button>
                )}
            </Show>
        </div>
    )
}

/** The pane below the editor: the errors and warnings of the project, the places of a name, and the terminals. */
export function Bottom() {
    let bottom!: HTMLDivElement
    // The terminal takes the focus from here when it is there.
    createRenderEffect(() => wantsFocus() && bottom.focus())
    const showsList = () => showsBottom() && ["errors", "places"].includes(shownTab())
    const nameOf = (id: string) => terminals().find((shell) => shell.id === id)?.name
    // The names change while a terminal stays.
    const ids = () => terminals().map(({ id }) => id)
    return (
        <>
            <Border pane="bottom" isShown={showsBottom()} />
            <div class="bottom" ref={bottom} tabIndex={-1} hidden={!showsBottom()}>
                <div class="title">
                    <TabBar>
                        <Tab id="errors" show={() => showTab("errors")}>
                            Errors
                        </Tab>
                        <Show when={places()}>
                            {(places) => (
                                <Tab id="places" show={() => showTab("places")} close={() => setPlaces(undefined)}>
                                    {places().title}
                                </Tab>
                            )}
                        </Show>
                        <For each={ids()}>
                            {(id) => (
                                <Tab id={id} show={() => showTerminal(id)} close={() => closeTerminal(id)}>
                                    {nameOf(id)}
                                </Tab>
                            )}
                        </For>
                    </TabBar>
                    <Button name="New terminal" icon={Plus} size={14} press={startTerminal} />
                    <span class="space" />
                    <Button name="Close" shortcut={actions.bottom.keys[0]} icon={X} size={14} press={closeBottom} />
                </div>
                <Problem text={problem()} close={() => setProblem(undefined)} />
                <Show when={showsList()}>
                    {/* biome-ignore lint/a11y/noStaticElementInteractions: the rows in it have the focus */}
                    <div class="view" onKeyDown={(event) => event.key === "Escape" && closeBottom()}>
                        <Dynamic component={below()?.List} />
                    </div>
                </Show>
                <For each={ids()}>
                    {(id) => (
                        <Kept isShown={showsBottom() && shownTab() === id}>
                            <ShellView id={id} />
                        </Kept>
                    )}
                </For>
            </div>
            <Show when={asking()}>
                {(asking) => (
                    <EndDialog
                        running={[asking().running]}
                        place="terminal"
                        end={() => closeTerminal(asking().id, true)}
                        cancel={() => setAsking(undefined)}
                    />
                )}
            </Show>
        </>
    )
}
