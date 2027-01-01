import "./bar.css"
import "./phone.css"
import Blocks from "lucide-solid/icons/blocks"
import Files from "lucide-solid/icons/files"
import GitBranch from "lucide-solid/icons/git-branch"
import Keyboard from "lucide-solid/icons/keyboard"
import Search from "lucide-solid/icons/search"
import { createEffect, For, lazy, on, Show } from "solid-js"
import { Button } from "../parts/button.tsx"
import { Kept } from "../parts/kept.tsx"
import { git } from "../server.ts"
import { Sai } from "../terminal/sai.tsx"
import { Bar } from "./bar.tsx"
import { Border } from "./border.tsx"
import { keepFocus } from "./focus.ts"
import { actions } from "./keys.ts"
import { Middle } from "./middle.tsx"
import {
    isCode,
    setShowsShortcuts,
    setWanted,
    showsAgents,
    showsBottom,
    showsBranches,
    showsLeft,
    showsNames,
    showsSai,
    showsShortcuts,
    showsView,
    sizes,
    switchView,
    type View,
    wanted,
} from "./panes.ts"
import { selectedTab } from "./tabs.ts"

const FilesView = lazy(() => import("../files/files.tsx"))
const SearchView = lazy(() => import("../files/search.tsx"))
const ChangesView = lazy(() => import("../git/changes.tsx"))
const ServersView = lazy(() => import("../language/servers.tsx"))
const Agents = lazy(() => import("./agents.tsx"))
const Names = lazy(() => import("../files/names.tsx"))
const Branches = lazy(() => import("../git/branches.tsx"))
const Shortcuts = lazy(() => import("./shortcuts.tsx"))

const VIEWS: { view: View; name: string; icon: typeof Files }[] = [
    { view: "files", name: "Files", icon: Files },
    { view: "search", name: "Search", icon: Search },
    { view: "changes", name: "Changes", icon: GitBranch },
    { view: "languages", name: "Languages", icon: Blocks },
]

function Strip() {
    const changed = () => git()?.files ?? 0
    const mark = () => (changed() > 99 ? "99+" : changed() ? String(changed()) : undefined)
    return (
        <nav class="strip" hidden={!isCode()}>
            <For each={VIEWS}>
                {({ view, name, icon }) => (
                    <Button
                        name={name}
                        shortcut={actions[view].keys[0]}
                        icon={icon}
                        size={20}
                        isPressed={showsView(view)}
                        mark={view === "changes" ? mark() : undefined}
                        press={() => switchView(view)}
                    />
                )}
            </For>
            <div class="space" />
            <Button name="Shortcuts" icon={Keyboard} size={20} press={() => setShowsShortcuts(true)} />
        </nav>
    )
}

export function Layout() {
    let left!: HTMLElement
    // A view that is not ready yet takes the focus later, but only from here. So it never takes it from where the user is by then.
    createEffect(() => wanted() && queueMicrotask(() => wanted() && left.focus()))
    const leave = (event: FocusEvent) => {
        if (document.hasFocus() && !left.contains(event.relatedTarget as Node | null)) setWanted(undefined)
    }
    createEffect(on([isCode, showsLeft, showsBottom, showsSai, selectedTab], () => queueMicrotask(keepFocus)))
    return (
        <>
            <Bar />
            <main
                class="layout"
                style={{
                    "--left": `${sizes().left}px`,
                    "--sai": `${sizes().sai}vw`,
                    "--bottom": `${sizes().bottom}px`,
                    "--before": sizes().before,
                }}
            >
                <Strip />
                <section class="left" ref={left} tabIndex={-1} hidden={!showsLeft()} onFocusOut={leave}>
                    <Kept isShown={showsView("files")}>
                        <FilesView />
                    </Kept>
                    <Kept isShown={showsView("search")}>
                        <SearchView />
                    </Kept>
                    <Kept isShown={showsView("changes")}>
                        <ChangesView />
                    </Kept>
                    <Kept isShown={showsView("languages")}>
                        <ServersView />
                    </Kept>
                </section>
                <Border pane="left" isShown={showsLeft()} />
                <Middle />
                <Border pane="sai" isShown={isCode() && showsSai()} />
                <Sai />
                <Show when={showsAgents()}>
                    <Agents />
                </Show>
                <Show when={showsNames()}>
                    <Names />
                </Show>
                <Show when={showsBranches()}>
                    <Branches />
                </Show>
                <Show when={showsShortcuts()}>
                    <Shortcuts />
                </Show>
            </main>
        </>
    )
}
