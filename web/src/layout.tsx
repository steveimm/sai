import "./bar.css"
import Blocks from "lucide-solid/icons/blocks"
import Files from "lucide-solid/icons/files"
import GitBranch from "lucide-solid/icons/git-branch"
import Moon from "lucide-solid/icons/moon"
import Search from "lucide-solid/icons/search"
import Sun from "lucide-solid/icons/sun"
import { createEffect, lazy, Show } from "solid-js"
import { Bar } from "./bar.tsx"
import { Border } from "./border.tsx"
import { Button } from "./button.tsx"
import { keepFocus } from "./focus.ts"
import { Kept } from "./kept.tsx"
import { actions } from "./keys.ts"
import { Middle } from "./middle.tsx"
import {
    isCode,
    setWanted,
    showsBottom,
    showsBranches,
    showsLeft,
    showsNames,
    showsSai,
    showsView,
    sizes,
    switchView,
    wanted,
} from "./panes.ts"
import { Sai } from "./sai.tsx"
import { git } from "./server.ts"
import { selectedTab } from "./tabs.ts"
import { isDark, switchTheme } from "./theme.ts"

const FilesView = lazy(() => import("./files.tsx"))
const SearchView = lazy(() => import("./search.tsx"))
const ChangesView = lazy(() => import("./changes.tsx"))
const ServersView = lazy(() => import("./servers.tsx"))
const Names = lazy(() => import("./names.tsx"))
const Branches = lazy(() => import("./branches.tsx"))

function Strip() {
    const [files, search, changes, languages] = [actions.files, actions.search, actions.changes, actions.languages].map(
        ({ keys }) => keys[0],
    )
    const changed = () => git()?.files ?? 0
    return (
        <nav class="strip" hidden={!isCode()}>
            <Button name="Files" shortcut={files} icon={Files} size={20} isPressed={showsView("files")} press={() => switchView("files")} />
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
            <div class="space" />
            <Button name={isDark() ? "Switch to light" : "Switch to dark"} icon={isDark() ? Moon : Sun} size={20} press={switchTheme} />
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
    createEffect(() => {
        const what = [isCode(), showsLeft(), showsBottom(), showsSai(), selectedTab()]
        if (what) queueMicrotask(keepFocus)
    })
    return (
        <>
            <Bar />
            <main class="layout" style={{ "--left": `${sizes().left}px`, "--sai": `${sizes().sai}vw`, "--bottom": `${sizes().bottom}px` }}>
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
                <Show when={showsNames()}>
                    <Names />
                </Show>
                <Show when={showsBranches()}>
                    <Branches />
                </Show>
            </main>
        </>
    )
}
