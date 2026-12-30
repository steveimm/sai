import X from "lucide-solid/icons/x"
import { createMemo, createSignal, Show } from "solid-js"
import { createAttempt } from "../parts/attempt.ts"
import { Dialog } from "../parts/dialog.tsx"
import { Picker } from "../parts/picker.tsx"
import { Problem } from "../parts/problem.tsx"
import { Small } from "../parts/small.tsx"
import { agents, request, sai, shortPath } from "../server.ts"
import { cancelMention, chooseAgent } from "../terminal/sai.tsx"
import type { Agent } from "../types/Agent.ts"
import type { CloseAgent } from "../types/CloseAgent.ts"
import { setShowsAgents } from "./panes.ts"

const NEW: Agent = { id: "", name: "New agent", folder: "" }

/** The agents of this server. Several can have the same name and folder. */
export default function Agents() {
    const [typed, setTyped] = createSignal("")
    const [ending, setEnding] = createSignal<Agent>()
    const { attempt, problem, setProblem } = createAttempt()
    const choices = createMemo(() => {
        const text = typed().trim().toLowerCase()
        return [NEW, ...agents()].filter(({ name, folder }) => `${name} ${shortPath(folder)}`.toLowerCase().includes(text))
    })
    const label = (agent: Agent) => {
        const alike = agents().filter(({ name, folder }) => name === agent.name && folder === agent.folder)
        return alike.length > 1 ? `${agent.name} · ${agent.id}` : agent.name || "sai"
    }
    const close = () => {
        cancelMention()
        setShowsAgents(false)
    }
    const choose = ({ id }: Agent) => {
        setShowsAgents(false)
        chooseAgent(id || undefined)
    }
    const stop = (id: string) => {
        setEnding(undefined)
        attempt(() => request("POST", "/api/agents/close", { id } satisfies CloseAgent))
    }
    return (
        <>
            <Picker
                label="Agents"
                placeholder="Agent or folder"
                items={choices()}
                id={({ id }) => id}
                empty="No agents found"
                type={setTyped}
                choose={choose}
                close={close}
                above={<Problem text={problem()} close={() => setProblem(undefined)} />}
            >
                {(agent) => (
                    <Show when={agent.id} fallback={<span class="name">+ New agent</span>}>
                        <span class="name" title={label(agent)}>
                            {sai()?.id === agent.id ? "●" : "○"} {label(agent)}
                        </span>
                        <span class="path dim" title={agent.folder}>
                            <bdi>{shortPath(agent.folder)}</bdi>
                        </span>
                        <span class="actions">
                            <Small name="Stop agent" icon={X} on={[agent]} isOff={false} press={() => setEnding(agent)} />
                        </span>
                    </Show>
                )}
            </Picker>
            <Show when={ending()}>
                {(agent) => (
                    <Dialog
                        question={`Stop "${label(agent())}" in ${shortPath(agent().folder)} for all tabs?`}
                        choices={[{ name: "Stop", run: () => stop(agent().id) }]}
                        cancel={() => setEnding(undefined)}
                    />
                )}
            </Show>
        </>
    )
}
