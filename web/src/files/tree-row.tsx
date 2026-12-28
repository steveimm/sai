import ChevronDown from "lucide-solid/icons/chevron-down"
import ChevronRight from "lucide-solid/icons/chevron-right"
import { For, type JSX, Show } from "solid-js"
import { Dynamic } from "solid-js/web"
import { FileIcon } from "../parts/file-icon.tsx"
import { nameIn } from "../paths.ts"
import { partsOf, type TreeItem } from "./tree.ts"

interface Props {
    item: TreeItem
    /** Whether the page shows this file. */
    isPressed?: boolean
    /** Whether actions beside the tree are about it. */
    isChosen?: boolean
    isDim?: boolean
    /** The name of a color in style.css, when something in it has changed. */
    color?: string
    /** Whether it is the one at the top of the list, which the keyboard does not need. */
    isCopy?: boolean
    /** Without one, the name is shown when it is cut. */
    title?: string
    onClick: (event: MouseEvent) => void
    onDblClick?: () => void
    /** What stands behind the name, such as buttons. */
    children?: JSX.Element
}

/** A file or a folder of a tree, in a row of `Rows`. Each part of a shared row has its path in `data-path`. */
export function TreeRow(props: Props) {
    return (
        <div class="entry" style={{ "--depth": props.item.depth }}>
            <button
                type="button"
                class="name"
                classList={{ dim: props.isDim, chosen: props.isChosen }}
                style={{ color: props.color && `var(--${props.color})` }}
                tabIndex={props.isCopy ? -1 : undefined}
                title={props.title}
                aria-expanded={props.item.isFolder ? props.item.isOpen : undefined}
                aria-pressed={props.item.isFolder ? undefined : props.isPressed}
                onClick={props.onClick}
                onDblClick={() => props.onDblClick?.()}
                onPointerEnter={({ currentTarget: name }) => {
                    if (props.title === undefined) name.title = name.scrollWidth > name.clientWidth ? props.item.name : ""
                }}
            >
                <Icons item={props.item} />
                <Show when={props.item.name.includes("/")} fallback={props.item.name}>
                    <For each={partsOf(props.item)}>
                        {(path, index) => (
                            <>
                                <Show when={index() > 0}>
                                    <span class="folder">/</span>
                                </Show>
                                <span class="part" data-path={path}>
                                    {nameIn(path)}
                                </span>
                            </>
                        )}
                    </For>
                </Show>
            </button>
            {props.children}
        </div>
    )
}

/** The same row with a field in place of the name. */
export function TreeField(props: { item: TreeItem; children: JSX.Element }) {
    return (
        <div class="entry" style={{ "--depth": props.item.depth }}>
            <Icons item={props.item} />
            {props.children}
        </div>
    )
}

function Icons(props: { item: TreeItem }) {
    return (
        <>
            <span class="chevron">
                <Show when={props.item.isFolder}>
                    <Dynamic component={props.item.isOpen ? ChevronDown : ChevronRight} size={14} />
                </Show>
            </span>
            <FileIcon path={props.item.name} isFolder={props.item.isFolder} isOpen={props.item.isOpen} />
        </>
    )
}
