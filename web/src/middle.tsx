import X from "lucide-solid/icons/x"
import { For, lazy, Show } from "solid-js"
import { Kept } from "./kept.tsx"
import { actions } from "./keys.ts"
import { isCode } from "./panes.ts"
import { closeTab, isSame, selectedTab, selectTab, type Tab, tabs } from "./tabs.ts"

const EditorView = lazy(() => import("./editor.tsx"))
const DiffView = lazy(() => import("./diff.tsx"))

function TabName(props: { tab: Tab }) {
    const name = () => props.tab.path.slice(props.tab.path.lastIndexOf("/") + 1)
    const kind = () => props.tab.kind === "diff" && (props.tab.staged ? " staged" : " changed")
    return (
        <>
            {name()}
            <Show when={kind()}>
                <span class="kind">{kind()}</span>
            </Show>
        </>
    )
}

/** The open files and changes, and below them the one that is selected. */
export function Middle() {
    const shows = (kind: Tab["kind"]) => selectedTab()?.kind === kind
    return (
        <section class="middle" hidden={!isCode()}>
            <Show when={tabs().length > 0}>
                <div class="tabs">
                    <For each={tabs()}>
                        {(tab) => (
                            <div class="tab" classList={{ selected: isSame(tab, selectedTab()) }}>
                                <button
                                    type="button"
                                    class="name"
                                    aria-pressed={isSame(tab, selectedTab())}
                                    title={tab.path}
                                    onClick={() => selectTab(tab)}
                                    onAuxClick={(event) => event.button === 1 && closeTab(tab)}
                                >
                                    <TabName tab={tab} />
                                </button>
                                <button
                                    type="button"
                                    class="close"
                                    aria-label="Close"
                                    title={`Close · ${actions.close.keys[0]}`}
                                    onClick={() => closeTab(tab)}
                                >
                                    <X size={14} />
                                </button>
                            </div>
                        )}
                    </For>
                </div>
            </Show>
            <Kept isShown={shows("file")}>
                <EditorView />
            </Kept>
            <Kept isShown={shows("diff")}>
                <DiffView />
            </Kept>
        </section>
    )
}
