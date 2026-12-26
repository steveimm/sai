import { type Component, createSignal } from "solid-js"
import { project } from "./server.ts"
import type { LanguageServer } from "./types/LanguageServer.ts"

/** The files outside of the project to which a language server has led. Those of C++ often have no ending. */
const led = new Map<string, LanguageServer>()

export const leadTo = (path: string, server: LanguageServer) => led.set(path, server)

/** The language server that knows a file. It can be one that is not installed. */
export function serverOf(path: string): LanguageServer | undefined {
    const ending = /\.(\w+)$/.exec(path)?.[1] ?? ""
    return led.get(path) ?? project()?.languageServers.find(({ files }) => Object.hasOwn(files, ending))
}

/** What a language server shows below the editor. It comes with the code for the first one. */
export const [below, setBelow] = createSignal<Component>()
