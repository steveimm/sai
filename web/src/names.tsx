import { createEffect, createMemo, createResource, createSignal, For, on, onCleanup, onMount, Show } from "solid-js"
import { setShowsNames, wanted } from "./panes.ts"
import { folderOf, nameIn } from "./paths.ts"
import { request } from "./server.ts"
import { focusTab, openTab } from "./tabs.ts"
import type { Name } from "./types/Name.ts"
import type { Names as Found } from "./types/Names.ts"

/** Opens a file by a part of its path, and at a line with `path:line`. */
export default function Names() {
    let dialog!: HTMLDialogElement
    const [typed, setTyped] = createSignal("")
    const [selected, setSelected] = createSignal(0)
    const [isChosen, setChosen] = createSignal(false)

    const parts = createMemo(() => /^(.*?)(?::(\d*))?(?::(\d*))?$/.exec(typed().trim()) ?? [])
    const query = createMemo(() => parts()[1] ?? "")
    const load = async ({ query }: Name, { value }: { value: Found | undefined }) => {
        // Without a connection, the page says so itself.
        return request<Found>("GET", "/api/names", { query }).catch(() => value ?? { paths: [], hasMore: false })
    }
    const [found] = createResource<Found, Name>(() => ({ query: query() }), load)
    createEffect(on(found, () => setSelected(0)))

    onMount(() => dialog.showModal())
    // This also gives the focus back.
    onCleanup(() => dialog.close())
    const close = () => setShowsNames(false)
    createEffect(() => wanted() && close())
    // The list can still be that of an earlier text when enter is pressed.
    createEffect(() => {
        if (!isChosen() || found.loading) return
        setChosen(false)
        const path = found()?.paths[selected()]
        if (!path) return
        const [line, column] = [Number(parts()[2]), Number(parts()[3])]
        close()
        openTab({ kind: "file", path })
        focusTab({ kind: "file", path }, line ? { line, column: column || 1 } : undefined)
    })

    const press = (event: KeyboardEvent) => {
        const count = found.latest?.paths.length ?? 0
        const step = { ArrowDown: 1, ArrowUp: -1 }[event.key]
        if (step && count > 0) setSelected((selected() + step + count) % count)
        else if (event.key === "Enter" && !event.isComposing) setChosen(true)
        else return
        event.preventDefault()
    }
    return (
        // biome-ignore lint/a11y/useKeyWithClickEvents: esc closes it too
        <dialog class="names" ref={dialog} onCancel={close} onClick={(event) => event.target === dialog && close()}>
            <input
                role="combobox"
                aria-label="Open a file"
                aria-expanded="true"
                aria-controls="names"
                aria-activedescendant={`name-${selected()}`}
                placeholder="Name or path:line"
                spellcheck={false}
                onInput={(event) => setTyped(event.currentTarget.value)}
                onKeyDown={press}
            />
            <Show when={found.latest?.paths.length} fallback={<p class="note">{found.latest ? "No files" : ""}</p>}>
                <div id="names" role="listbox">
                    <For each={found.latest?.paths}>
                        {(path, index) => (
                            // biome-ignore lint/a11y/useKeyWithClickEvents: the field has the focus and its keys
                            <div
                                id={`name-${index()}`}
                                class="row"
                                role="option"
                                tabIndex={-1}
                                aria-selected={index() === selected()}
                                ref={(row) => createEffect(() => index() === selected() && row.scrollIntoView({ block: "nearest" }))}
                                onClick={() => {
                                    setSelected(index())
                                    setChosen(true)
                                }}
                            >
                                <span class="name">
                                    {nameIn(path)} <span class="folder">{folderOf(path)}</span>
                                </span>
                            </div>
                        )}
                    </For>
                </div>
            </Show>
            <Show when={found.latest?.hasMore}>
                <p class="note warning">■ The project has more files than sai looks at.</p>
            </Show>
        </dialog>
    )
}
