import { type Component, createSignal } from "solid-js"
import { project } from "./server.ts"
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

/** What a language server shows below the editor: its lists, and its state in the line at the bottom. It comes with the code for the first one. */
export const [below, setBelow] = createSignal<{ Lists: Component; State: Component }>()
