import "./bar.css"
import Files from "lucide-solid/icons/files"
import GitBranch from "lucide-solid/icons/git-branch"
import Monitor from "lucide-solid/icons/monitor"
import Moon from "lucide-solid/icons/moon"
import Search from "lucide-solid/icons/search"
import Sun from "lucide-solid/icons/sun"
import { lazy, Show } from "solid-js"
import { Bar } from "./bar.tsx"
import { Border } from "./border.tsx"
import { Button } from "./button.tsx"
import { Kept } from "./kept.tsx"
import { actions } from "./keys.ts"
import { Middle } from "./middle.tsx"
import { isCode, showsBranches, showsLeft, showsNames, showsSai, showsView, sizes, switchView } from "./panes.ts"
import { Sai } from "./sai.tsx"
import { git } from "./server.ts"
import { switchTheme, theme } from "./theme.ts"

const FilesView = lazy(() => import("./files.tsx"))
const SearchView = lazy(() => import("./search.tsx"))
const ChangesView = lazy(() => import("./changes.tsx"))
const Names = lazy(() => import("./names.tsx"))
const Branches = lazy(() => import("./branches.tsx"))

const THEMES = {
    system: { name: "Colors of the system", icon: Monitor },
    light: { name: "Light colors", icon: Sun },
    dark: { name: "Dark colors", icon: Moon },
}

function Strip() {
    const [files, search, changes] = [actions.files, actions.search, actions.changes].map((action) => action.keys[0])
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
            <div class="space" />
            <Button name={THEMES[theme()].name} icon={THEMES[theme()].icon} size={20} press={switchTheme} />
        </nav>
    )
}

export function Layout() {
    return (
        <>
            <Bar />
            <main class="layout" style={{ "--left": `${sizes().left}px`, "--sai": `${sizes().sai}px`, "--bottom": `${sizes().bottom}px` }}>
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
