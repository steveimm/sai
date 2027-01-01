import X from "lucide-solid/icons/x"
import { createEffect, createMemo, createRenderEffect, For, lazy, onCleanup, onMount, Show, untrack } from "solid-js"
import { close, hasUnsavedText } from "../editor/unsaved.ts"
import { showsMedia } from "../media/media.ts"
import type { Attempt } from "../parts/attempt.ts"
import { FileIcon } from "../parts/file-icon.tsx"
import { Kept } from "../parts/kept.tsx"
import { folderOf, isOutside, nameIn } from "../paths.ts"
import { shortPath } from "../server.ts"
import { isFocusLost } from "./focus.ts"
import { actions } from "./keys.ts"
import { Path } from "./path.tsx"
import { TabBar } from "./tab-bar.tsx"
import { focusedGroup, focusGroup, focusTab, type Group, groupAt, isPreview, keepTab, selectedIn, type Tab, target } from "./tabs.ts"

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

/** Some open files and changes, and below them the one that is selected. */
export function GroupView(props: { id: number; area: string; attempt: Attempt }) {
    const { id } = props
    const group = createMemo<Group>((before) => groupAt(id) ?? (before as Group))
    const selected = createMemo(() => selectedIn(group()))
    const shows = (view: "file" | "diff" | "media") => {
        const tab = selected()
        return tab !== undefined && (showsMedia(tab) ? "media" : tab.kind === "file" ? "file" : "diff") === view
    }
    let section!: HTMLElement
    let views!: HTMLDivElement
    // The keys after enter must not go to where the user was before. The editor takes the focus from here when it has the text.
    createRenderEffect(() => {
        const goal = target()
        if (goal?.takesFocus && goal.group === id && (isFocusLost() || !views.contains(document.activeElement))) views.focus()
    })
    const reveal = () => section.querySelector(".tab.selected")?.scrollIntoView({ block: "nearest", inline: "nearest" })
    createEffect(() => {
        selected()
        reveal()
    })
    onMount(() => {
        const observer = new ResizeObserver(reveal)
        observer.observe(section)
        onCleanup(() => observer.disconnect())
    })
    const showMenu = (event: MouseEvent, tab: Tab) => {
        event.preventDefault()
        import("./tab-menu.ts").then(({ openTabMenu }) => openTabMenu(event, tab, props.attempt))
    }
    const hold = (event: PointerEvent, tab: Tab) => import("./drag.ts").then(({ hold }) => hold(event, { tab, from: id }))
    /** Buttons take no focus, so a click on one in another group brings the keys there. */
    const turnTo = () => {
        const tab = groupAt(id) && selected()
        if (tab && focusedGroup() !== id) focusTab(tab, undefined, id)
    }
    return (
        // biome-ignore lint/a11y/noStaticElementInteractions: what is in it has the focus
        // biome-ignore lint/a11y/useKeyWithClickEvents: the keyboard brings the focus here
        <section
            class="group"
            classList={{ focused: focusedGroup() === id }}
            data-group={id}
            style={{ inset: props.area }}
            ref={section}
            // An effect that moves the focus must not follow what is read here.
            onFocusIn={() => untrack(() => focusGroup(id))}
            onClick={turnTo}
        >
            <Show when={group().tabs.length > 0}>
                <TabBar>
                    <For each={group().tabs}>
                        {(tab) => (
                            // biome-ignore lint/a11y/noStaticElementInteractions: the buttons in it have the focus
                            <div
                                class="tab"
                                onContextMenu={(event) => showMenu(event, tab)}
                                classList={{ selected: tab === selected(), preview: isPreview(tab, id), unsaved: hasUnsavedText(tab) }}
                            >
                                <button
                                    type="button"
                                    class="name"
                                    aria-pressed={tab === selected()}
                                    title={tab.path}
                                    onPointerDown={(event) => hold(event, tab)}
                                    onClick={() => focusTab(tab, undefined, id)}
                                    onDblClick={() => keepTab(tab, id)}
                                    onAuxClick={(event) => event.button === 1 && close(tab, id)}
                                >
                                    <TabName tab={tab} />
                                </button>
                                <button
                                    type="button"
                                    class="close"
                                    aria-label="Close"
                                    title={`Close · ${actions.close.keys[0]}`}
                                    onClick={() => close(tab, id)}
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
            <Show when={selected()}>{(tab) => <Path tab={tab()} group={id} />}</Show>
            <div class="views" ref={views} tabIndex={-1}>
                <Kept isShown={shows("file")}>
                    <EditorView group={group()} />
                </Kept>
                <Kept isShown={shows("diff")}>
                    <DiffView group={group()} />
                </Kept>
                <Kept isShown={shows("media")}>
                    <MediaView group={group()} />
                </Kept>
            </div>
        </section>
    )
}
