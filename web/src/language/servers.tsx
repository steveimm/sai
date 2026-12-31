import Download from "lucide-solid/icons/download"
import Play from "lucide-solid/icons/play"
import Square from "lucide-solid/icons/square"
import Trash from "lucide-solid/icons/trash"
import { type Component, createEffect, Index, onCleanup, Show } from "solid-js"
import { setWanted, showsView, wanted } from "../page/panes.ts"
import { Problem } from "../parts/problem.tsx"
import { ignoreRepeated, Small } from "../parts/small.tsx"
import { nameIn } from "../paths.ts"
import { project } from "../server.ts"
import { sizeOf } from "../size.ts"
import type { Listed } from "../types/Listed.ts"
import type { RunningPart } from "../types/RunningPart.ts"
import { describeLoading, follow, install, problems, programs, remove, setProblem, start, stop } from "./programs.ts"

/** Installs, updates, removes, starts and stops the language servers. */
export default function ServersView() {
    let view!: HTMLDivElement
    createEffect(() => follow(showsView("languages")))
    onCleanup(() => follow(false))
    createEffect(() => {
        if (wanted() !== "languages" || !programs()) return
        setWanted(undefined)
        view.querySelector("button")?.focus()
    })

    const Icon = (own: {
        name: string
        icon: Component<{ size: number }>
        server: Listed
        folder?: string
        press: (pressed: { id: string; folder?: string }[]) => void
    }) => (
        <Small
            name={own.name}
            icon={own.icon}
            on={[{ id: `${own.server.name} ${own.server.version} ${own.folder ?? ""}`, folder: own.folder }]}
            isOff={false}
            press={own.press}
        />
    )
    const Text = (own: { name: string; title?: string; server: Listed }) => (
        // The second click of a double click can be meant for the button that was here before.
        <button type="button" class="action" title={own.title} onClick={(event) => event.detail < 2 && install(own.server.name)}>
            {own.name}
        </button>
    )
    const Running = (own: { server: Listed; part: RunningPart }) => (
        <div class="row part">
            <span class="name" title={own.part.folder || project()?.folder}>
                ● {own.part.folder || nameIn(project()?.folder ?? "")}
            </span>
            <span class="actions">
                <Icon
                    name="Stop"
                    icon={Square}
                    server={own.server}
                    folder={own.part.folder}
                    press={(pressed) => stop(own.server.name, pressed[0].folder ?? "")}
                />
            </span>
            <span class="letter">{sizeOf(own.part.memory)}</span>
        </div>
    )
    const Server = (own: { server: Listed }) => {
        const name = () => own.server.name
        const isInstalled = () => own.server.version !== null && own.server.path === null
        return (
            <>
                <div class="row">
                    <span class="name" title={`${name()} · ${own.server.languages}`}>
                        {name()} <span class="folder">{own.server.languages}</span>
                    </span>
                    <Show when={!own.server.loading}>
                        <span class="actions">
                            <Show when={own.server.version && own.server.parts.length === 0}>
                                <Icon name="Start" icon={Play} server={own.server} press={() => start(name())} />
                            </Show>
                            <Show when={isInstalled()}>
                                <Icon name="Remove" icon={Trash} server={own.server} press={() => remove(name())} />
                            </Show>
                            <Show when={own.server.path && own.server.canInstall}>
                                <Icon name="Install" icon={Download} server={own.server} press={() => install(name())} />
                            </Show>
                        </span>
                        <Show when={own.server.update}>
                            {(update) => <Text name="Update" title={`${own.server.version} → ${update()}`} server={own.server} />}
                        </Show>
                        <Show when={!own.server.version && own.server.canInstall}>
                            <Text name="Install" server={own.server} />
                        </Show>
                    </Show>
                    <Show when={own.server.version}>
                        {(version) => (
                            <span class="letter one-line" title={version()}>
                                {version()}
                            </span>
                        )}
                    </Show>
                </div>
                <Show when={own.server.path}>
                    {(path) => (
                        <div class="row part">
                            <span class="name folder" title={path()}>
                                {path()}
                            </span>
                        </div>
                    )}
                </Show>
                <Show when={!own.server.version && !own.server.canInstall}>
                    <div class="row part">
                        <span class="name folder">No download for this system</span>
                    </div>
                </Show>
                <Show when={own.server.loading}>
                    {(loading) => (
                        <div class="row part">
                            <span class="name">● {describeLoading(loading())}</span>
                        </div>
                    )}
                </Show>
                <Index each={own.server.parts}>{(part) => <Running server={own.server} part={part()} />}</Index>
                <Problem text={problems()[name()]} close={() => setProblem(name())} />
            </>
        )
    }
    return (
        // biome-ignore lint/a11y/noStaticElementInteractions: it only looks at the keys of its buttons
        <div class="servers" ref={view} onKeyDown={ignoreRepeated}>
            <Index each={programs()?.servers}>{(server) => <Server server={server()} />}</Index>
            <Show when={programs()?.warning}>{(warning) => <p class="note warning">■ {warning()}</p>}</Show>
        </div>
    )
}
