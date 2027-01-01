import ChevronRight from "lucide-solid/icons/chevron-right"
import { createEffect, For, lazy, on, Show } from "solid-js"
import { isTextToo } from "../media/media.ts"
import { FileIcon } from "../parts/file-icon.tsx"
import { nameIn, parentsOf } from "../paths.ts"
import { around, setAround } from "./panes.ts"
import type { Tab } from "./tabs.ts"

const Around = lazy(() => import("../files/around.tsx"))
const TextSwitch = lazy(() => import("../media/text-switch.tsx"))

/** The path of a file. A click on a part of it lists what is next to this part. A drawing can also be shown as the text that it is. */
export function Path(props: { tab: Tab; group: number }) {
    const path = () => props.tab.path
    // The top of the disk has no name.
    const parts = () => [...parentsOf(path()).filter(nameIn), path()]
    const open = () => (around()?.group === props.group ? around() : undefined)
    const close = () => open() && setAround(undefined)
    createEffect(on(path, close, { defer: true }))
    const press = (part: string, { offsetLeft: left }: HTMLElement) =>
        setAround(open()?.path === part ? undefined : { group: props.group, path: part, left })
    return (
        <div class="above">
            <nav class="crumbs path" aria-label="Path">
                <bdi>
                    <For each={parts()}>
                        {(part) => (
                            <>
                                <button
                                    type="button"
                                    aria-expanded={open()?.path === part}
                                    onClick={({ currentTarget }) => press(part, currentTarget)}
                                >
                                    <Show when={part === path()}>
                                        <FileIcon path={part} />
                                    </Show>
                                    {nameIn(part)}
                                </button>
                                <Show when={part !== path()}>
                                    <ChevronRight size={12} />
                                </Show>
                            </>
                        )}
                    </For>
                </bdi>
            </nav>
            <Show when={isTextToo(path())}>
                <TextSwitch tab={props.tab} />
            </Show>
            <Show when={open()} keyed>
                {({ path, left }) => <Around path={path} left={left} close={close} />}
            </Show>
        </div>
    )
}
