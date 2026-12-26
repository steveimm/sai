import RefreshCw from "lucide-solid/icons/refresh-cw"
import { createMemo, createResource, createSignal, onCleanup, Show } from "solid-js"
import { Button } from "./button.tsx"
import { setShowsBranches } from "./panes.ts"
import { Picker } from "./picker.tsx"
import { Problem } from "./problem.tsx"
import { git, RequestError, request } from "./server.ts"
import type { Branch } from "./types/Branch.ts"
import type { Branches as Found } from "./types/Branches.ts"
import type { Target } from "./types/Target.ts"

/** More than these are only shown when they fit what was typed. */
const MAX_SHOWN = 200

type Choice = Branch | { isNew: true; name: string }

/** What git does at the moment. A hook can take long, and the list can be closed meanwhile. */
const [running, setRunning] = createSignal<string>()
const [problem, setProblem] = createSignal<string>()

async function act(text: string, path: string, input = {}) {
    setProblem(undefined)
    setRunning(text)
    try {
        await request("POST", `/api/branches/${path}`, input)
        return true
    } catch (error) {
        setProblem((error as Error).message)
        // It opens again when it was closed, or nobody would hear why.
        setShowsBranches(true)
        return false
    } finally {
        setRunning(undefined)
    }
}

const load = async (_: unknown, { value }: { value: Found | undefined }) => {
    try {
        return await request<Found>("GET", "/api/branches")
    } catch (error) {
        // Without a connection, the page says so itself.
        if (!(error instanceof RequestError) || error.status !== 0) setProblem((error as Error).message)
        return value ?? { branches: [], hasRemote: false }
    }
}

/** Switches to another branch, or to a new one. */
export default function Branches() {
    const [typed, setTyped] = createSignal("")
    const [found] = createResource(() => ({ git: git() }), load)
    const close = () => setShowsBranches(false)
    onCleanup(() => setProblem(undefined))

    const matches = createMemo((): Choice[] | undefined => {
        const name = typed().trim()
        const branches = found.latest?.branches
        if (!branches) return undefined
        const matching = branches.filter((branch) => branch.name.toLowerCase().includes(name.toLowerCase()))
        const isThere = branches.some((branch) => branch.name === name)
        // The one with exactly this name comes first.
        matching.sort((one, other) => Number(other.name === name) - Number(one.name === name))
        return name && !isThere ? [...matching.slice(0, MAX_SHOWN), { isNew: true, name }] : matching.slice(0, MAX_SHOWN)
    })
    const hidden = () => (found.latest?.branches.length ?? 0) - MAX_SHOWN

    const choose = async (choice: Choice) => {
        if (running()) return
        const { name } = choice
        if ("isCurrent" in choice && choice.isCurrent) return close()
        const isDone =
            "isNew" in choice
                ? await act(`Creating ${name}`, "create", { name })
                : await act(`Switching to ${name}`, "switch", { name, remote: choice.remote } satisfies Target)
        if (isDone) close()
    }
    return (
        <Picker
            label="Switch to a branch"
            placeholder="Branch"
            items={matches()}
            id={(choice) => ("isNew" in choice ? "new" : `${choice.remote ?? ""} ${choice.name}`)}
            empty="No branches"
            type={setTyped}
            choose={choose}
            close={close}
            beside={
                <Show when={found.latest?.hasRemote}>
                    <Button name="Fetch" icon={RefreshCw} size={16} isOff={!!running()} press={() => act("Fetching", "fetch")} />
                </Show>
            }
            above={
                <>
                    <Show when={running()}>{(text) => <p class="note one-line">● {text()}</p>}</Show>
                    <Show when={problem()}>{(text) => <Problem text={text()} close={() => setProblem(undefined)} />}</Show>
                </>
            }
            below={
                <Show when={!typed().trim() && hidden() > 0}>
                    <p class="note">{hidden()} more</p>
                </Show>
            }
        >
            {(choice) => (
                <span class="name">
                    <Show
                        when={!("isNew" in choice) && choice}
                        fallback={
                            <>
                                Create <b>{choice.name}</b>
                            </>
                        }
                    >
                        {(branch) => (
                            <>
                                {branch().isCurrent ? "●" : "○"} {branch().name}{" "}
                                <span class="folder">{branch().remote ?? (branch().usedIn && `in ${branch().usedIn}`)}</span>
                            </>
                        )}
                    </Show>
                </span>
            )}
        </Picker>
    )
}
