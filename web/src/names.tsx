import { createEffect, createMemo, createResource, createSignal, Show } from "solid-js"
import { FileName } from "./found.tsx"
import { setShowsNames, wanted } from "./panes.ts"
import { Picker } from "./picker.tsx"
import { request } from "./server.ts"
import { goTo } from "./tabs.ts"
import type { Name } from "./types/Name.ts"
import type { Names as Found } from "./types/Names.ts"

/** Opens a file by a part of its path, and at a line with `path:line`. */
export default function Names() {
    const [typed, setTyped] = createSignal("")
    const parts = createMemo(() => /^(.*?)(?::(\d*))?(?::(\d*))?$/.exec(typed().trim()) ?? [])
    const query = createMemo(() => parts()[1] ?? "")
    const load = async ({ query }: Name, { value }: { value: Found | undefined }) => {
        // Without a connection, the page says so itself.
        return request<Found>("GET", "/api/names", { query }).catch(() => value ?? { paths: [], hasMore: false })
    }
    const [found] = createResource<Found, Name>(() => ({ query: query() }), load)

    const close = () => setShowsNames(false)
    createEffect(() => wanted() && close())
    const choose = (path: string) => {
        const [line, column] = [Number(parts()[2]), Number(parts()[3])]
        close()
        goTo({ kind: "file", path }, line ? { line, column: column || 1 } : undefined)
    }
    return (
        <Picker
            label="Open a file"
            placeholder="Name or path:line"
            items={found.latest?.paths}
            isLoading={found.loading}
            empty="No files"
            id={(path) => path}
            type={setTyped}
            choose={choose}
            close={close}
            below={
                <Show when={found.latest?.hasMore}>
                    <p class="note warning">■ The project has more files than sai looks at.</p>
                </Show>
            }
        >
            {(path) => (
                <span class="name">
                    <FileName path={path} />
                </span>
            )}
        </Picker>
    )
}
