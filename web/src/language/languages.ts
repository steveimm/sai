import { type Component, createSignal } from "solid-js"
import { isOutside } from "../paths.ts"
import { project, request } from "../server.ts"
import type { LanguageServer } from "../types/LanguageServer.ts"
import type { Part } from "../types/Part.ts"
import type { Places } from "./symbols.ts"

/** A server and the part of the project that it is for. */
interface Owner {
    known: LanguageServer
    folder: string
}

/** The files outside of the project to which a language server has led. Those of C++ often have no ending. */
const led = new Map<string, Owner>()

export const leadTo = (path: string, owner: Owner) => led.set(path, owner)

/** The open files that are too large for their language server. */
const [unserved, setUnserved] = createSignal<ReadonlySet<string>>(new Set())

export { unserved }

export const setServed = (path: string, isServed: boolean) =>
    setUnserved((before) => {
        if (before.has(path) !== isServed) return before
        const others = [...before].filter((other) => other !== path)
        return new Set(isServed ? others : [...others, path])
    })

/** What is known about the parts of the project to which the open files belong. */
const [parts, setParts] = createSignal<ReadonlyMap<string, Part>>(new Map())

export const partOf = (path: string) => parts().get(path)

/** The server of a file. It is undefined until the part of the project is known. */
export function ownerOf(path: string): Owner | undefined {
    const [known, part] = [serverOf(path), partOf(path)]
    if (led.has(path)) return led.get(path)
    if (!known?.hasEnvironments) return known && { known, folder: "" }
    return part && { known, folder: part.folder }
}

/** Asks for the part of the project to which a file belongs. It changes when an environment comes or goes. */
export async function askPart(path: string) {
    if (!serverOf(path)?.hasEnvironments || led.has(path)) return
    const part = await request<Part>("GET", "/api/languages/part", { path }).catch(() => undefined)
    if (part && JSON.stringify(part) !== JSON.stringify(partOf(path))) setParts(new Map(parts()).set(path, part))
}

/** Asks for all of them again. */
export const askParts = () => Promise.all([...parts().keys()].map(askPart))

const endingOf = (path: string) => /\.(\w+)$/.exec(path)?.[1] ?? ""

/** The language server that knows a file. It can be one that is not installed. A file outside has only the one that has led there. */
export function serverOf(path: string): LanguageServer | undefined {
    if (isOutside(path)) return led.get(path)?.known
    return project()?.languageServers.find(({ files }) => Object.hasOwn(files, endingOf(path)))
}

/** What a server calls the language of a file. Only headers of C++ have no known ending, and that is the last one of its server. */
export const languageIn = ({ files }: LanguageServer, path: string): string => files[endingOf(path)] ?? Object.values(files).at(-1)

/**
 * What a language server shows: a list in the pane at the bottom, its state in the line below that, and the choice of an environment.
 * It comes with the code for the first one.
 */
export const [below, setBelow] = createSignal<{ List: Component; State: Component; Over: Component }>()
/** What the pane at the bottom shows in place of the errors and warnings. */
export const [places, setPlaces] = createSignal<Places>()
