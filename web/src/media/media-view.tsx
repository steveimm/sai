import "./media.css"
import { createEffect, createMemo, createResource, createSignal, For, Match, on, onCleanup, Show, Switch } from "solid-js"
import { Dynamic } from "solid-js/web"
import { isAllowed } from "../editor/large.ts"
import { Question } from "../editor/question.tsx"
import { isEditable } from "../editor/unsaved.ts"
import { textIn } from "../page/focus.ts"
import { focusGroup, type Group, selectedIn, type Tab } from "../page/tabs.ts"
import { Kept } from "../parts/kept.tsx"
import { nameIn } from "../paths.ts"
import { connection, fail, git, isOffline, RequestError, send, watch } from "../server.ts"
import { sizeOf } from "../size.ts"
import type { OfChange } from "../types/OfChange.ts"
import type { Opening } from "../types/Opening.ts"
import type { SideOfCommit } from "../types/SideOfCommit.ts"
import { isPdf, isTextToo, showsMedia, typeOf } from "./media.ts"

/** How many times its own duration a load is followed by a pause, for a file that is written all the time. */
const PAUSE_FACTOR = 20

/** The bytes of a file and their version. Undefined when the page has this version already. */
async function requestBytes(path: string, input: Record<string, unknown>, signal: AbortSignal) {
    const reply = await send("GET", path, input, { signal })
    if (reply.status === 204) return undefined
    return { blob: await reply.blob().catch(fail), version: reply.headers.get("etag") ?? "" }
}

/** An address without an origin. In a tab of its own, the scripts of a drawing run, and in a `blob:` they could read the token. */
const addressOfDrawing = (blob: Blob) =>
    new Promise<string>((done, fail) => {
        const reader = new FileReader()
        reader.onload = () => done(reader.result as string)
        reader.onerror = () => fail(reader.error)
        reader.readAsDataURL(blob)
    })

interface Loaded {
    blob?: Blob
    drawing?: string
    version?: string
    question?: string
    problem?: string
    /** Whether there is no such version, as before a file was added. */
    isMissing?: boolean
}

interface Source {
    isShown: () => boolean
    path: string
    address: string
    input: object
    /** Changes when there can be another version. */
    news: () => unknown
    /** Hears how long a load has taken, in milliseconds. */
    took: (duration: number) => void
}

/** Loads one version of a file, and again when there is another one. */
function createMedium({ isShown, path, address, input, news, took }: Source) {
    const end = new AbortController()
    onCleanup(() => end.abort())
    const load = async (_: unknown, { value }: { value: Loaded | undefined }): Promise<Loaded> => {
        const known = value?.version ?? ""
        const started = performance.now()
        try {
            const found = await requestBytes(address, { ...input, known, isWanted: isAllowed(path) }, end.signal)
            if (!found) return { ...value, problem: undefined }
            const blob = found.blob.slice(0, found.blob.size, typeOf(path))
            return { blob, drawing: isTextToo(path) ? await addressOfDrawing(blob) : undefined, version: found.version }
        } catch (error) {
            // Without a connection, the page says so itself.
            if (isOffline(error) || !(error instanceof RequestError)) return value ?? {}
            if (error.status === 428) return { question: error.message }
            return error.status === 404 ? { isMissing: true, problem: error.message } : { problem: error.message }
        } finally {
            took(performance.now() - started)
        }
    }
    const [loaded] = createResource(() => isShown() && [news(), isAllowed(path)], load)
    const blob = createMemo(() => loaded.latest?.blob)
    const url = createMemo(() => {
        const now = blob()
        if (!now || isTextToo(path)) return loaded.latest?.drawing
        const url = URL.createObjectURL(now)
        // The next one takes its place, or the tab is closed.
        onCleanup(() => URL.revokeObjectURL(url))
        return url
    })
    return { path, state: () => loaded.latest, blob, url }
}

type Medium = ReturnType<typeof createMedium>

/** A picture, a video, a sound or a PDF as the browser shows it, and what is known about it. */
function MediumView(props: { medium: Medium; isShown: boolean }) {
    let stage!: HTMLDivElement
    const kind = typeOf(props.medium.path)?.split("/")[0]
    const [pixels, setPixels] = createSignal<string>()
    const [hasFailed, setFailed] = createSignal(false)
    const [isOnlySound, setOnlySound] = createSignal(false)
    const [isReal, setReal] = createSignal(false)
    createEffect(
        on(props.medium.url, () => {
            setFailed(false)
            setOnlySound(false)
            setPixels(undefined)
        }),
    )
    // The browser forgets the place of a hidden element.
    let place = { left: 0, top: 0 }
    const remember = () => {
        if (stage.clientWidth > 0) place = { left: stage.scrollLeft, top: stage.scrollTop }
    }
    createEffect(() => props.isShown && stage.scrollTo(place))

    /** Shows a picture at its real size, with the place of the click in the middle, or fits it into the pane again. */
    const zoom = (event: MouseEvent & { currentTarget: HTMLImageElement }) => {
        const picture = event.currentTarget
        const [x, y] = [event.offsetX / picture.width, event.offsetY / picture.height]
        setReal(!isReal() && picture.naturalWidth > picture.width)
        stage.scrollTo(x * picture.width - stage.clientWidth / 2, y * picture.height - stage.clientHeight / 2)
    }
    const measure = (width: number, height: number) => setPixels(width > 0 ? `${width} × ${height}` : undefined)
    const about = () => [pixels(), sizeOf(props.medium.blob()?.size ?? 0)].filter(Boolean).join(" · ")
    return (
        <div class="medium">
            <Show when={props.medium.state()?.problem}>
                <div class="notice error">✗ {props.medium.state()?.problem}</div>
            </Show>
            <Show when={hasFailed()}>
                <div class="notice error">✗ The browser cannot show {nameIn(props.medium.path)}.</div>
            </Show>
            <Show when={isOnlySound()}>
                <div class="notice warning">■ The browser can play only the sound of {nameIn(props.medium.path)}.</div>
            </Show>
            <div class="stage" ref={stage} onScroll={remember}>
                <Show when={!hasFailed() && props.medium.url()}>
                    {(url) => (
                        <Switch
                            fallback={
                                <Dynamic
                                    component={kind as "video"}
                                    src={url()}
                                    controls
                                    onLoadedMetadata={({
                                        currentTarget: { videoWidth, videoHeight },
                                    }: {
                                        currentTarget: HTMLVideoElement
                                    }) => {
                                        measure(videoWidth, videoHeight)
                                        setOnlySound(kind === "video" && !videoWidth)
                                    }}
                                    onError={() => setFailed(true)}
                                />
                            }
                        >
                            <Match when={kind === "image"}>
                                {/* biome-ignore lint/a11y/useKeyWithClickEvents: the browser has a zoom of its own for the keyboard */}
                                <img
                                    src={url()}
                                    alt={nameIn(props.medium.path)}
                                    classList={{ real: isReal() }}
                                    onLoad={({ currentTarget }) => measure(currentTarget.naturalWidth, currentTarget.naturalHeight)}
                                    onError={() => setFailed(true)}
                                    onClick={zoom}
                                />
                            </Match>
                            {/* A new address in the same frame would be a step of the history of the browser. */}
                            <Match when={isPdf(props.medium.path) && url()} keyed>
                                {(address) => <iframe src={address} title={nameIn(props.medium.path)} />}
                            </Match>
                        </Switch>
                    )}
                </Show>
            </div>
            <Show when={props.medium.blob()}>
                <div class="about">{about()}</div>
            </Show>
        </div>
    )
}

/** A file, or both sides of its change. */
function MediaTab(props: { tab: Tab; isShown: boolean }) {
    const { tab } = props
    const { path } = tab
    const [changedOnDisk, setChangedOnDisk] = createSignal({})
    let [pauseEnd, timer] = [0, undefined as ReturnType<typeof setTimeout> | undefined]
    onCleanup(() => clearTimeout(timer))
    watch(
        () => (props.isShown && isEditable(tab) ? [path] : []),
        () => {
            clearTimeout(timer)
            timer = setTimeout(() => setChangedOnDisk({}), Math.max(0, pauseEnd - performance.now()))
        },
    )
    const took = (duration: number) => {
        pauseEnd = performance.now() + PAUSE_FACTOR * duration
    }
    const isShown = createMemo(() => props.isShown)
    const file = { path, address: "/api/bytes", input: { path } satisfies Partial<Opening>, news: changedOnDisk }
    const side = (isBefore: boolean) => {
        if (tab.kind === "commit") {
            const input = { id: tab.id, path, isBefore } satisfies Partial<SideOfCommit>
            return { path, address: "/api/commits/bytes", input, news: () => connection() === "open" }
        }
        const input = { path, staged: tab.kind === "diff" && tab.staged, isBefore } satisfies Partial<OfChange>
        return { path, address: "/api/changes/bytes", input, news: () => [git(), changedOnDisk()] }
    }
    const sources = tab.kind === "file" ? [file] : [side(true), side(false)]
    const media = sources.map((source) => createMedium({ ...source, isShown, took }))
    const question = () => media.map((medium) => medium.state()?.question).find(Boolean)
    /** A side that is not there says nothing next to the other one. */
    const shown = () => {
        const found = media.filter((medium) => !medium.state()?.isMissing)
        return found.length > 0 ? found : media.slice(-1)
    }
    return (
        <Show when={!question()} fallback={<Question text={question()} path={path} />}>
            <div class="media">
                <div class="versions">
                    <For each={shown()}>{(medium) => <MediumView medium={medium} isShown={props.isShown} />}</For>
                </div>
            </div>
        </Show>
    )
}

export default function MediaView(props: { group: Group }) {
    // The page hears of a click into a frame only because its window loses the focus.
    const follow = () => setTimeout(() => document.activeElement?.matches(`${textIn(props.group.id)} iframe`) && focusGroup(props.group.id))
    addEventListener("blur", follow)
    onCleanup(() => removeEventListener("blur", follow))
    return (
        <For each={props.group.tabs.filter(showsMedia)}>
            {(tab) => (
                <Kept isShown={tab === selectedIn(props.group)}>
                    <MediaTab tab={tab} isShown={tab === selectedIn(props.group)} />
                </Kept>
            )}
        </For>
    )
}
