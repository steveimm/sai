import ChevronRight from "lucide-solid/icons/chevron-right"
import { For } from "solid-js"
import { FileIcon } from "./file-icon.tsx"
import { showFolder } from "./panes.ts"
import { isOutside, nameIn, parentsOf } from "./paths.ts"

/** The path of a file. A click on a folder shows it in the tree. */
export function Path(props: { path: string }) {
    return (
        <nav class="crumbs" aria-label="Path">
            <For each={parentsOf(props.path)}>
                {(folder) => (
                    <>
                        <button type="button" disabled={isOutside(folder)} onClick={() => showFolder(folder)}>
                            {nameIn(folder)}
                        </button>
                        <ChevronRight size={12} />
                    </>
                )}
            </For>
            <FileIcon path={props.path} />
            <span class="file">{nameIn(props.path)}</span>
        </nav>
    )
}
