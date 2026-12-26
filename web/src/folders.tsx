import X from "lucide-solid/icons/x"
import { createResource, createSignal, Show } from "solid-js"
import { Button } from "./button.tsx"
import { Dialog } from "./dialog.tsx"
import { setShowsFolders } from "./panes.ts"
import { Picker } from "./picker.tsx"
import { Problem } from "./problem.tsx"
import { addressOf, connection, project, RequestError, request } from "./server.ts"
import { closeTab, focusTab, tabs } from "./tabs.ts"
import type { Close } from "./types/Close.ts"
import type { Folder } from "./types/Folder.ts"
import type { Open } from "./types/Open.ts"
import type { Typed } from "./types/Typed.ts"
import { isEditable, unsaved } from "./unsaved.ts"

/** Opens another folder, in this tab of the browser or in a new one, and closes those that are open. */
export default function Folders() {
    const [typed, setTyped] = createSignal("")
    const [problem, setProblem] = createSignal<string>()
    /** The folder that waits until the user has decided about his unsaved text. */
    const [waiting, setWaiting] = createSignal<Folder>()
    const load = async ({ text }: Typed, { value }: { value: Folder[] | undefined }) => {
        try {
            return await request<Folder[]>("GET", "/api/projects", { text })
        } catch (error) {
            // Without a connection, the page says so itself.
            if (!(error instanceof RequestError) || error.status !== 0) setProblem((error as Error).message)
            return value ?? []
        }
    }
    // The list has another one when the folder of this page was closed or opened again.
    const [found, { refetch }] = createResource(() => ({ text: typed(), connection: connection() }), load)

    const close = () => setShowsFolders(false)
    const act = async (path: string, input: Open | Close) => {
        setProblem(undefined)
        try {
            await request("POST", `/api/projects/${path}`, { ...input })
            return true
        } catch (error) {
            setProblem((error as Error).message)
            return false
        }
    }
    const open = async ({ folder }: Folder, isElsewhere: boolean) => {
        setWaiting(undefined)
        if (!(await act("open", { folder, isWanted: true }))) return
        close()
        // A tab that knows this one would start with a copy of its unsaved text.
        if (isElsewhere) window.open(addressOf(folder), "_blank", "noopener")
        else location.assign(addressOf(folder))
    }
    const choose = (item: Folder, isElsewhere: boolean) => {
        if (!isElsewhere && item.folder === project()?.folder) return close()
        if (!isElsewhere && unsaved().size > 0) setWaiting(item)
        else open(item, isElsewhere)
    }

    const unsavedTabs = () => tabs().filter((tab) => isEditable(tab) && unsaved().has(tab.path))
    const save = async (item: Folder) => {
        const { documentAt } = await import("./documents.ts")
        for (const tab of unsavedTabs()) {
            if (await documentAt(tab.path).save()) continue
            // Its view says why.
            close()
            return focusTab(tab)
        }
        await open(item, false)
    }
    const drop = async (item: Folder) => {
        // Closing them forgets their text, as when each one is closed.
        await import("./documents.ts")
        unsavedTabs().forEach(closeTab)
        await open(item, false)
    }
    return (
        <>
            <Picker
                label="Open a folder"
                placeholder="Folder or path"
                items={found.latest}
                isLoading={found.loading}
                empty="No folders"
                id={({ folder }) => folder}
                type={setTyped}
                choose={choose}
                close={close}
                above={<Show when={problem()}>{(text) => <Problem text={text()} close={() => setProblem(undefined)} />}</Show>}
            >
                {({ name, id }) => (
                    <>
                        <span class="state">{id ? "●" : "○"}</span>
                        <span class="path">
                            <bdi>{name}</bdi>
                        </span>
                        <Show when={id}>
                            {(id) => (
                                <span class="actions">
                                    <Button
                                        name="Close, which ends its sai"
                                        icon={X}
                                        size={14}
                                        press={async () => (await act("close", { id: id() })) && refetch()}
                                    />
                                </span>
                            )}
                        </Show>
                    </>
                )}
            </Picker>
            <Show when={waiting()}>
                {(item) => (
                    <Dialog
                        question={`Save your files before ${item().name} is opened?`}
                        choices={[
                            { name: "Save", run: () => save(item()) },
                            { name: "Do not save", run: () => drop(item()) },
                        ]}
                        cancel={() => setWaiting(undefined)}
                    />
                )}
            </Show>
        </>
    )
}
