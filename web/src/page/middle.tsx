import X from "lucide-solid/icons/x"
import { createEffect, createMemo, createRenderEffect, For, lazy, onMount, Show } from "solid-js"
import { Dynamic } from "solid-js/web"
import { close, closing, forgetDraft, hasUnsavedText, setClosing } from "../editor/unsaved.ts"
import { below } from "../language/languages.ts"
import { showsMedia, showText } from "../media/media.ts"
import { createAttempt } from "../parts/attempt.ts"
import { copyItems } from "../parts/copy.ts"
import { Dialog } from "../parts/dialog.tsx"
import { FileIcon } from "../parts/file-icon.tsx"
import { Kept } from "../parts/kept.tsx"
import { openMenu } from "../parts/menu.tsx"
import { Problem } from "../parts/problem.tsx"
import { folderOf, isOutside, nameIn } from "../paths.ts"
import { shortPath } from "../server.ts"
import { addToSai } from "../terminal/sai.tsx"
import { isFocusLost } from "./focus.ts"
import { actions } from "./keys.ts"
import { Line } from "./line.tsx"
import { isCode, mode, showsShell } from "./panes.ts"
import { Path } from "./path.tsx"
import { TabBar } from "./tab-bar.tsx"
import { closeTab, focusTab, isPreview, isSame, keepTab, selectedTab, selectTab, type Tab, tabs, target } from "./tabs.ts"

const Terminals = lazy(() => import("./bottom.tsx"))
const EditorView = lazy(() => import("../editor/editor.tsx"))
const DiffView = lazy(() => import("../editor/diff.tsx"))
const MediaView = lazy(() => import("../media/media-view.tsx"))

function TabName(props: { tab: Tab }) {
    const kind = () => {
        const { tab } = props
        if (tab.kind === "commit") return ` ${tab.id.slice(0, 7)}`
        return tab.kind === "diff" && (tab.staged ? " staged" : " changed")
    }
    return (
        <>
            <FileIcon path={props.tab.path} />
            {nameIn(props.tab.path)}
            <Show when={kind()}>
                <span class="kind">{kind()}</span>
            </Show>
            <Show when={isOutside(props.tab.path)}>
                <span class="kind path">
                    <bdi>{shortPath(folderOf(props.tab.path))}</bdi>
                </span>
            </Show>
        </>
    )
}

function CloseDialog(props: { tab: Tab }) {
    const save = async () => {
        const { tab } = props
        setClosing(undefined)
        const { documentAt } = await import("../editor/documents.ts")
        if (await documentAt(tab.path).save()) return closeTab(tab)
        // Its text says why.
        selectTab(tab)
        showText(tab)
    }
    const drop = () => {
        const { tab } = props
        setClosing(undefined)
        forgetDraft(tab.path)
        closeTab(tab)
    }
    return (
        <Dialog
            question={`Save "${nameIn(props.tab.path)}" before it is closed?`}
            choices={[
                { name: "Save", run: save },
                { name: "Do not save", run: drop },
            ]}
            cancel={() => setClosing(undefined)}
        />
    )
}

/** The open files and changes, and below them the one that is selected. */
export function Middle() {
    const shows = (view: "file" | "diff" | "media") => {
        const tab = selectedTab()
        return tab !== undefined && (showsMedia(tab) ? "media" : tab.kind === "file" ? "file" : "diff") === view
    }
    // Keep the shells and their scrollback when another view covers them.
    const loaded = createMemo<boolean>((before) => before || showsShell(), false)
    let middle!: HTMLElement
    let views!: HTMLDivElement
    // The keys after enter must not go to where the user was before. The editor takes the focus from here when it has the text.
    createRenderEffect(() => target()?.takesFocus && (isFocusLost() || !views.contains(document.activeElement)) && views.focus())
    const reveal = () => middle.querySelector(".tab.selected")?.scrollIntoView({ block: "nearest", inline: "nearest" })
    createEffect(() => {
        selectedTab()
        reveal()
    })
    onMount(() => new ResizeObserver(reveal).observe(middle))
    const { attempt, problem, setProblem } = createAttempt()
    const showMenu = (event: MouseEvent, tab: Tab) => {
        event.preventDefault()
        openMenu({ x: event.clientX, y: event.clientY }, [
            { name: "Add to sai", run: () => addToSai(tab.path) },
            ...copyItems(tab.path, attempt),
        ])
    }
    return (
        <section class="middle" ref={middle} hidden={mode() === "chat"}>
            <Show when={isCode() && tabs().length > 0}>
                <TabBar>
                    <For each={tabs()}>
                        {(tab) => (
                            // biome-ignore lint/a11y/noStaticElementInteractions: the buttons in it have the focus
                            <div
                                class="tab"
                                onContextMenu={(event) => showMenu(event, tab)}
                                classList={{ selected: isSame(tab, selectedTab()), preview: isPreview(tab), unsaved: hasUnsavedText(tab) }}
                            >
                                <button
                                    type="button"
                                    class="name"
                                    aria-pressed={isSame(tab, selectedTab())}
                                    title={tab.path}
                                    onClick={() => focusTab(tab)}
                                    onDblClick={() => keepTab(tab)}
                                    onAuxClick={(event) => event.button === 1 && close(tab)}
                                >
                                    <TabName tab={tab} />
                                </button>
                                <button
                                    type="button"
                                    class="close"
                                    aria-label="Close"
                                    title={`Close · ${actions.close.keys[0]}`}
                                    onClick={() => close(tab)}
                                >
                                    <X size={14} />
                                    <Show when={hasUnsavedText(tab)}>
                                        <span role="img" aria-label="Unsaved">
                                            ●
                                        </span>
                                    </Show>
                                </button>
                            </div>
                        )}
                    </For>
                </TabBar>
            </Show>
            <Show when={isCode()}>
                <Problem text={problem()} close={() => setProblem(undefined)} />
                <Show when={selectedTab()}>{(tab) => <Path tab={tab()} />}</Show>
            </Show>
            <div class="views" ref={views} tabIndex={-1} hidden={!isCode()}>
                <Kept isShown={shows("file")}>
                    <EditorView />
                </Kept>
                <Kept isShown={shows("diff")}>
                    <DiffView />
                </Kept>
                <Kept isShown={shows("media")}>
                    <MediaView />
                </Kept>
            </div>
            <Show when={loaded()}>
                <Terminals />
            </Show>
            <Show when={isCode()}>
                <Dynamic component={below()?.Over} />
                <Line />
            </Show>
            <Show when={closing()}>{(tab) => <CloseDialog tab={tab()} />}</Show>
        </section>
    )
}
