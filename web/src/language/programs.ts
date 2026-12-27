import { batch, createSignal, untrack } from "solid-js"
import { isEditable } from "../editor/unsaved.ts"
import { tabs } from "../page/tabs.ts"
import { request } from "../server.ts"
import type { Loading } from "../types/Loading.ts"
import type { Programs } from "../types/Programs.ts"
import type { WantedServer } from "../types/WantedServer.ts"
import { askPart, ownerOf, serverOf } from "./languages.ts"

/** The time between two questions, in milliseconds. A download changes faster than the memory. */
const PAUSE = 2000
const LOADING_PAUSE = 400

/** All projects have the same programs, and each one runs its own servers. */
const INSTALL = "/api/programs/install"

/** The language servers that sai can install, and what each one does. Undefined until something has asked for them. */
const [programs, setPrograms] = createSignal<Programs>()
/** A server whose program is there now, or that the user wants to start. */
const [wantedServer, setWantedServer] = createSignal<{ name: string }>()
/** What the user wanted and what was not done, by the name of the server. */
const [problems, setProblems] = createSignal<Record<string, string | undefined>>({})

export { problems, programs, wantedServer }

export const programNamed = (name: string) => programs()?.servers.find((server) => server.name === name)

export const setProblem = (name: string, text?: string) => setProblems({ ...problems(), [name]: text })

export function sizeOf(bytes: number): string {
    return bytes < 1e9 ? `${Math.round(bytes / 1e6)} MB` : `${(bytes / 1e9).toFixed(1)} GB`
}

export function describeLoading({ done, size }: Loading): string {
    if (done === 0) return "Downloading"
    if (done === size) return "Installing"
    return `Downloading ${size ? `${Math.round(done / 1e6)} of ${sizeOf(size)}` : sizeOf(done)}`
}

/** Whether the view is on screen. */
let isFollowed = false
/** The number of the last question. The answer to an older one can be out of date. */
let last = 0
let timer: ReturnType<typeof setTimeout> | undefined
/** Those that are being installed, until an answer says that this is over. */
const loading = new Set<string>()

async function ask() {
    clearTimeout(timer)
    const own = ++last
    // Without a connection, the page says so itself, and the last state stays.
    const found = await request<Programs>("GET", "/api/languages", { withUpdates: isFollowed }).catch(() => undefined)
    if (own !== last) return
    const isFirst = programs() === undefined
    batch(() => {
        if (found) setPrograms(found)
        for (const { name, loading: progress, problem } of found?.servers ?? []) {
            if (progress) loading.add(name)
            else if (loading.delete(name)) {
                setProblem(name, problem ?? undefined)
                if (!problem) setWantedServer({ name })
            } else if (isFirst && problem) setProblem(name, problem)
        }
    })
    const isShown = isFollowed && document.visibilityState === "visible"
    if (isShown || loading.size > 0) timer = setTimeout(ask, loading.size > 0 ? LOADING_PAUSE : PAUSE)
}

/** Keeps the state up to date, for as long as the view is on screen. */
export function follow(isShown: boolean) {
    isFollowed = isShown
    if (!isShown) return document.removeEventListener("visibilitychange", ask)
    document.addEventListener("visibilitychange", ask)
    ask()
}

async function act(path: string, wanted: { server: string } | WantedServer) {
    const { server } = wanted
    setProblem(server)
    try {
        await request("POST", path, { ...wanted })
        if (path === INSTALL) loading.add(server)
    } catch (error) {
        setProblem(server, (error as Error).message)
    }
    await ask()
}

export const install = (server: string) => act(INSTALL, { server })
export const remove = (server: string) => act("/api/programs/remove", { server })
export const stop = (server: string, folder: string) => act("/api/languages/stop", { server, folder })

/** Starts a server for each part of the project with an open file, also when its tab was not shown yet. Without one, it waits for a file. */
export async function start(server: string) {
    const files = untrack(tabs).filter((tab) => isEditable(tab) && serverOf(tab.path)?.name === server)
    await Promise.all(files.map(({ path }) => askPart(path)))
    const folders = new Set(files.map(({ path }) => ownerOf(path)?.folder ?? ""))
    await Promise.all([...(folders.size > 0 ? folders : [""])].map((folder) => act("/api/languages/start", { server, folder })))
    setWantedServer({ name: server })
}
