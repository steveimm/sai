import ChevronRight from "lucide-solid/icons/chevron-right"
import { For, lazy, Show } from "solid-js"
import { isTextToo } from "../media/media.ts"
import { FileIcon } from "../parts/file-icon.tsx"
import { isOutside, nameIn, parentsOf } from "../paths.ts"
import { showFolder } from "./panes.ts"
import type { Tab } from "./tabs.ts"

const TextSwitch = lazy(() => import("../media/text-switch.tsx"))

/** The path of a file. A click on a folder shows it in the tree. A drawing can also be shown as the text that it is. */
export function Path(props: { tab: Tab }) {
    const path = () => props.tab.path
    return (
        <div class="above">
            <nav class="crumbs path" aria-label="Path">
                <bdi>
                    <For each={parentsOf(path())}>
                        {(folder) => (
                            <>
                                <button type="button" disabled={isOutside(folder)} onClick={() => showFolder(folder)}>
                                    {nameIn(folder)}
                                </button>
                                <ChevronRight size={12} />
                            </>
                        )}
                    </For>
                    <FileIcon path={path()} />
                    {nameIn(path())}
                </bdi>
            </nav>
            <Show when={isTextToo(path())}>
                <TextSwitch tab={props.tab} />
            </Show>
        </div>
    )
}
