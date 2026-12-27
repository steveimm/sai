import { createMemo, createResource, createSignal } from "solid-js"
import { createAttempt } from "../parts/attempt.ts"
import { Picker } from "../parts/picker.tsx"
import { Problem } from "../parts/problem.tsx"
import { request } from "../server.ts"
import type { Choice } from "../types/Choice.ts"
import type { Environment } from "../types/Environment.ts"
import type { Environments as Found } from "../types/Environments.ts"
import type { Part } from "../types/Part.ts"
import { askParts } from "./languages.ts"

export const [showsEnvironments, setShowsEnvironments] = createSignal(false)

export const labelOf = ({ name, version }: Environment) => [name, version].filter(Boolean).join(" ")

/** What the user can choose: the automatic one, one that was found, or a path that he has typed. */
interface Item {
    id: string
    environment?: string
    name: string
    about?: string
    isCurrent: boolean
}

/** Chooses the Python of a part of the project for the language server. */
export function Environments(props: { part: Part }) {
    const [typed, setTyped] = createSignal("")
    const { attempt, problem, setProblem } = createAttempt()
    const close = () => setShowsEnvironments(false)
    const load = (folder: string) => attempt(() => request<Found>("GET", "/api/languages/environments", { folder }))
    const [found] = createResource(() => props.part.folder, load)

    const items = createMemo((): Item[] | undefined => {
        const all = found()
        if (!all) return undefined
        const { environment, isChosen } = props.part
        const automatic: Item = { id: "", name: "Automatic", about: all.automatic ? labelOf(all.automatic) : "none", isCurrent: !isChosen }
        const others = all.found.map((one): Item => {
            const about = [one.version, one.isConda && "conda"].filter(Boolean).join(" · ")
            return { id: one.path, environment: one.path, name: one.name, about, isCurrent: isChosen && one.path === environment?.path }
        })
        const text = typed().trim()
        const matching = [automatic, ...others].filter(({ id, name }) => `${name} ${id}`.toLowerCase().includes(text.toLowerCase()))
        return text.includes("/") && !others.some(({ id }) => id === text)
            ? [...matching, { id: "typed", environment: text, name: text, isCurrent: false }]
            : matching
    })
    const choose = ({ environment = null }: Partial<Choice>) =>
        attempt(async () => {
            await request("POST", "/api/languages/environment", { folder: props.part.folder, environment } satisfies Choice)
            await askParts()
            close()
        })
    return (
        <Picker
            label="Choose a Python environment"
            placeholder={`Environment or path${props.part.folder && ` for ${props.part.folder}`}`}
            items={items()}
            id={({ id }) => id}
            empty="No environments"
            type={setTyped}
            choose={choose}
            close={close}
            above={<Problem text={problem()} close={() => setProblem(undefined)} />}
        >
            {(item) => (
                <span class="name" title={item.environment}>
                    {item.isCurrent ? "●" : "○"} {item.name} <span class="folder">{item.about}</span>
                </span>
            )}
        </Picker>
    )
}
