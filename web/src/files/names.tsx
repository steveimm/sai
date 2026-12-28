import { createMemo, createResource, createSignal, Show } from "solid-js"
import { setShowsNames } from "../page/panes.ts"
import { goTo } from "../page/tabs.ts"
import { FileName } from "../parts/found.tsx"
import { Picker } from "../parts/picker.tsx"
import { project, request } from "../server.ts"
import type { Links } from "../types/Links.ts"
import type { Name } from "../types/Name.ts"
import type { Names as Found } from "../types/Names.ts"

/** Whether the server has found a path on the disk and not by its name in the project. */
const isOnDisk = (path: string) => /^(\/|~\/|\.\.\/)/.test(path)

const isFolder = (path: string) => path.endsWith("/")

/** The path of the page for one that the user has typed. A file of the project can be found from outside too. */
async function pathOf(typed: string): Promise<string | null | undefined> {
    const input = { texts: [typed], folder: project()?.folder ?? "" } satisfies Links
    const [found] = await request<(string | null)[]>("POST", "/api/links", input).catch(() => [])
    return found
}

/** Opens a file by a part of its path, or any file on the disk by its whole one, and at a line with `path:line`. */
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
    const choose = async (item: string) => {
        const [line, column] = [Number(parts()[2]), Number(parts()[3])]
        const path = isOnDisk(item) ? await pathOf(item) : item
        if (!path) return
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
            complete={(path) => path}
            isStep={isFolder}
            close={close}
            below={
                <Show when={found.latest?.hasMore}>
                    <p class="note warning">■ The project has more files than sai looks at.</p>
                </Show>
            }
        >
            {(path) => (
                <span class="name">
                    <FileName path={path.replace(/\/$/, "")} isFolder={isFolder(path)} />
                </span>
            )}
        </Picker>
    )
}
