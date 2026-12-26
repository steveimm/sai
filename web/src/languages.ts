import { type Component, createSignal } from "solid-js"
import { project } from "./server.ts"
import type { Places } from "./symbols.ts"
import type { LanguageServer } from "./types/LanguageServer.ts"

/** The files outside of the project to which a language server has led. Those of C++ often have no ending. */
const led = new Map<string, LanguageServer>()

export const leadTo = (path: string, server: LanguageServer) => led.set(path, server)

const endingOf = (path: string) => /\.(\w+)$/.exec(path)?.[1] ?? ""

/** The language server that knows a file. It can be one that is not installed. */
export function serverOf(path: string): LanguageServer | undefined {
    return led.get(path) ?? project()?.languageServers.find(({ files }) => Object.hasOwn(files, endingOf(path)))
}

/** What a server calls the language of a file. Only headers of C++ have no known ending, and that is the last one of its server. */
export const languageIn = ({ files }: LanguageServer, path: string): string => files[endingOf(path)] ?? Object.values(files).at(-1)

/**
 * What a language server shows: a list in the pane at the bottom, its state in the line below that, and the menu of a right click.
 * It comes with the code for the first one.
 */
export const [below, setBelow] = createSignal<{ List: Component; State: Component; RightClick: Component }>()
/** What the pane at the bottom shows in place of the errors and warnings. */
export const [places, setPlaces] = createSignal<Places>()
