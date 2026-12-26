import X from "lucide-solid/icons/x"
import { createResource, createSignal, Show } from "solid-js"
import { Button } from "./button.tsx"
import { Dialog, EndDialog } from "./dialog.tsx"
import { setShowsFolders } from "./panes.ts"
import { Picker } from "./picker.tsx"
import { Problem } from "./problem.tsx"
import { addressOf, connection, project, RequestError, request } from "./server.ts"
import { closeTab, focusTab, tabs } from "./tabs.ts"
import type { Close } from "./types/Close.ts"
import type { ClosedFolder } from "./types/ClosedFolder.ts"
import type { Folder } from "./types/Folder.ts"
import type { Open } from "./types/Open.ts"
import type { Typed } from "./types/Typed.ts"
import type { Welcome } from "./types/Welcome.ts"
import { isEditable, unsaved } from "./unsaved.ts"

/** Opens another folder, in this tab of the browser or in a new one, and closes those that are open. */
export default function Folders() {
    const [typed, setTyped] = createSignal("")
    const [problem, setProblem] = createSignal<string>()
    /** The folder that waits until the user has decided about his unsaved text. */
    const [waiting, setWaiting] = createSignal<Folder>()
    /** The folder that was not closed yet, because of these programs. */
    const [ending, setEnding] = createSignal<{ id: string; running: string[] }>()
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
    /** The answer, or undefined when it has failed. */
    const act = async <Answer,>(path: string, input: Open | Close) => {
        setProblem(undefined)
        try {
            return await request<Answer>("POST", `/api/projects/${path}`, { ...input })
        } catch (error) {
            setProblem((error as Error).message)
        }
    }
    const end = async (id: string, isSure = false) => {
        setEnding(undefined)
        const closed = await act<ClosedFolder>("close", { id, isSure })
        if (closed && closed.running.length > 0) setEnding({ id, running: closed.running })
        else if (closed) refetch()
    }
    const open = async ({ folder }: Folder, isElsewhere: boolean) => {
        setWaiting(undefined)
        if (!(await act<Welcome>("open", { folder, isWanted: true }))) return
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
                                    <Button name="Close, which ends its sai and its terminals" icon={X} size={14} press={() => end(id())} />
                                </span>
                            )}
                        </Show>
                    </>
                )}
            </Picker>
            <Show when={ending()}>
                {(ending) => (
                    <EndDialog
                        running={ending().running}
                        place="folder"
                        end={() => end(ending().id, true)}
                        cancel={() => setEnding(undefined)}
                    />
                )}
            </Show>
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
