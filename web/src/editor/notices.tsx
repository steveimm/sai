import { type JSX, Match, Show, Switch } from "solid-js"
import { focusTab, type Tab } from "../page/tabs.ts"
import type { Document } from "./documents.ts"

/** What the user has to know about a file, above each view that can change it. */
export function Notices(props: { document: Document; tab: Tab }) {
    const Warning = (warning: { children: JSX.Element }) => <div class="notice warning">■ {warning.children}</div>
    const button = (name: string, run: () => void) => (
        <button
            type="button"
            class="action"
            onClick={() => {
                run()
                focusTab(props.tab)
            }}
        >
            {name}
        </button>
    )
    const save = () => button("Save", props.document.save)
    const load = () => button("Load", props.document.load)
    return (
        <>
            <Show when={props.document.error()}>
                <div class="notice error">✗ {props.document.error()}</div>
            </Show>
            <Show when={!props.document.isKept()}>
                <Warning>The browser has no room to keep the unsaved text.</Warning>
            </Show>
            <Switch>
                <Match when={props.document.isGone()}>
                    <Warning>The file is no longer on disk. {save()}</Warning>
                </Match>
                <Match when={props.document.hasChanged()}>
                    <Warning>
                        The file has changed on disk.{" "}
                        {props.document.isUnsaved() &&
                            button(props.document.canCompare() ? "Compare" : "Keep my text", props.document.compare)}
                        {load()}
                    </Warning>
                </Match>
                <Match when={props.document.compared()}>
                    <Warning>
                        The file has changed on disk. {save()}
                        {load()}
                    </Warning>
                </Match>
            </Switch>
        </>
    )
}
