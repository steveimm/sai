import Blocks from "lucide-solid/icons/blocks"
import Code from "lucide-solid/icons/code"
import Files from "lucide-solid/icons/files"
import GitBranch from "lucide-solid/icons/git-branch"
import MessageSquare from "lucide-solid/icons/message-square"
import Monitor from "lucide-solid/icons/monitor"
import Moon from "lucide-solid/icons/moon"
import PanelRight from "lucide-solid/icons/panel-right"
import Search from "lucide-solid/icons/search"
import Sun from "lucide-solid/icons/sun"
import { lazy, Show } from "solid-js"
import { Button } from "./button.tsx"
import { Kept } from "./kept.tsx"
import { actions } from "./keys.ts"
import { Middle } from "./middle.tsx"
import {
    hasRung,
    isCode,
    type Pane,
    setWidth,
    showsBranches,
    showsLeft,
    showsNames,
    showsSai,
    showsView,
    switchMode,
    switchSai,
    switchView,
    widths,
} from "./panes.ts"
import { Sai } from "./sai.tsx"
import { git } from "./server.ts"
import { switchTheme, theme } from "./theme.ts"

const FilesView = lazy(() => import("./files.tsx"))
const SearchView = lazy(() => import("./search.tsx"))
const ChangesView = lazy(() => import("./changes.tsx"))
const ServersView = lazy(() => import("./servers.tsx"))
const Names = lazy(() => import("./names.tsx"))
const Branches = lazy(() => import("./branches.tsx"))

/** How far an arrow key moves a border, in pixels. */
const STEP = 16

const THEMES = {
    system: { name: "Colors of the system", icon: Monitor },
    light: { name: "Light colors", icon: Sun },
    dark: { name: "Dark colors", icon: Moon },
}

function Strip() {
    const [files, search, changes, languages] = [actions.files, actions.search, actions.changes, actions.languages].map(
        ({ keys }) => keys[0],
    )
    const changed = () => git()?.files ?? 0
    return (
        <nav class="strip">
            <Show when={isCode()}>
                <Button
                    name="Files"
                    shortcut={files}
                    icon={Files}
                    size={20}
                    isPressed={showsView("files")}
                    press={() => switchView("files")}
                />
                <Button
                    name="Search"
                    shortcut={search}
                    icon={Search}
                    size={20}
                    isPressed={showsView("search")}
                    press={() => switchView("search")}
                />
                <Button
                    name="Changes"
                    shortcut={changes}
                    icon={GitBranch}
                    size={20}
                    isPressed={showsView("changes")}
                    mark={changed() > 99 ? "99+" : changed() ? String(changed()) : undefined}
                    press={() => switchView("changes")}
                />
                <Button
                    name="Languages"
                    shortcut={languages}
                    icon={Blocks}
                    size={20}
                    isPressed={showsView("languages")}
                    press={() => switchView("languages")}
                />
            </Show>
            <div class="space" />
            <Button name={THEMES[theme()].name} icon={THEMES[theme()].icon} size={20} press={switchTheme} />
            <Show when={isCode()}>
                <Button
                    name="sai"
                    shortcut={actions.sai.keys[0]}
                    icon={PanelRight}
                    size={20}
                    isPressed={showsSai()}
                    mark={hasRung() ? "●" : undefined}
                    press={switchSai}
                />
            </Show>
            <Button name={isCode() ? "Chat" : "Code"} icon={isCode() ? MessageSquare : Code} size={20} press={switchMode} />
        </nav>
    )
}

/** The line next to a pane. It changes the width of the pane, and the middle on its other side gets the rest. */
function Border(props: { pane: Pane; isShown: boolean }) {
    const isLeft = () => props.pane === "left"
    const resize = (border: HTMLElement, change: (pane: HTMLElement) => number) => {
        const neighbors = [border.previousElementSibling, border.nextElementSibling] as HTMLElement[]
        const [pane, middle] = isLeft() ? neighbors : neighbors.reverse()
        const room = middle.offsetWidth - Number.parseFloat(getComputedStyle(middle).minWidth)
        setWidth(props.pane, Math.min(change(pane), pane.offsetWidth + room))
        // The pane does not get narrower than style.css allows.
        setWidth(props.pane, pane.offsetWidth)
    }
    const drag = (event: PointerEvent & { currentTarget: HTMLElement }) => {
        if (!event.currentTarget.hasPointerCapture(event.pointerId)) return
        resize(event.currentTarget, (pane) => {
            const { left, right } = pane.getBoundingClientRect()
            return isLeft() ? event.clientX - left : right - event.clientX
        })
    }
    const press = (event: KeyboardEvent & { currentTarget: HTMLElement }) => {
        const step = { ArrowLeft: -STEP, ArrowRight: STEP }[event.key]
        if (step) resize(event.currentTarget, (pane) => pane.offsetWidth + (isLeft() ? step : -step))
    }
    return (
        // biome-ignore lint/a11y/useSemanticElements: no element of HTML is a border that moves
        <div
            class="border"
            role="separator"
            aria-orientation="vertical"
            aria-valuenow={widths()[props.pane]}
            tabIndex={0}
            hidden={!props.isShown}
            onPointerDown={(event) => event.currentTarget.setPointerCapture(event.pointerId)}
            onPointerMove={drag}
            onKeyDown={press}
        />
    )
}

export function Layout() {
    return (
        <main class="layout" style={{ "--left": `${widths().left}px`, "--sai": `${widths().sai}px` }}>
            <Strip />
            <section class="left" hidden={!showsLeft()}>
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
            <Show when={showsNames()}>
                <Names />
            </Show>
            <Show when={showsBranches()}>
                <Branches />
            </Show>
        </main>
    )
}
