import { For, Show } from "solid-js"
import { render } from "solid-js/web"
import { unsaved } from "../editor/unsaved.ts"
import { Dialog } from "../parts/dialog.tsx"

/** More would hold up the page, and nobody reads them. */
const MAX_LISTED = 500

function Listed(props: { paths: string[] }) {
    return (
        <Show when={props.paths.length > 1}>
            <ul class="listed">
                <For each={props.paths.slice(0, MAX_LISTED)}>{(path) => <li>{path}</li>}</For>
                <Show when={props.paths.length > MAX_LISTED}>
                    <li>and {props.paths.length - MAX_LISTED} more</li>
                </Show>
            </ul>
        </Show>
    )
}

export function DeleteDialog(props: { paths: string[]; remove: () => void; cancel: () => void }) {
    const question = () => (props.paths.length === 1 ? `Delete "${props.paths[0]}"?` : `Delete these ${props.paths.length}?`)
    return (
        <Dialog question={question()} choices={[{ name: "Delete", run: props.remove }]} cancel={props.cancel}>
            <Listed paths={props.paths} />
        </Dialog>
    )
}

/**
 * Returns whether an upload or a move may replace these files, which is asked only when there are any.
 * The question is not in the view of the files, because that can be hidden by then, and the page would wait for an answer that nobody can give.
 */
export async function mayReplace(paths: string[]): Promise<boolean> {
    if (paths.length === 0) return true
    const typed = paths.find((path) => unsaved().has(path))
    if (typed) throw new Error(`${typed} would be replaced, and it has unsaved text. Save or close it first.`)
    const question =
        paths.length === 1
            ? `"${paths[0]}" already exists. Move it to the trash and replace it?`
            : `These ${paths.length} files already exist. Move them to the trash and replace them?`

    const place = document.body.appendChild(document.createElement("div"))
    const { promise, resolve } = Promise.withResolvers<boolean>()
    const remove = render(
        () => (
            <Dialog question={question} choices={[{ name: "Replace", run: () => resolve(true) }]} cancel={() => resolve(false)}>
                <Listed paths={paths} />
            </Dialog>
        ),
        place,
    )
    return promise.finally(() => {
        remove()
        place.remove()
    })
}
