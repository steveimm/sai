import { createEffect, createSignal, For, type JSX, on, onCleanup, onMount, Show } from "solid-js"
import { holdsMod } from "../page/keys.ts"
import { leaveField } from "../page/phone.ts"

interface Props<Item> {
    /** What the user chooses, for screen readers. */
    label: string
    placeholder: string
    /** Undefined until there is an answer for what was typed first. */
    items?: Item[]
    /** Whether the list is still that of an earlier text. */
    isLoading?: boolean
    /** What stands in place of an empty list. */
    empty: string
    /** What an item is called, to find it again in another list. */
    id: (item: Item) => string
    type: (text: string) => void
    /** With ctrl, or cmd on macOS, or the middle button, in another tab of the browser. */
    choose: (item: Item, isElsewhere: boolean) => void
    /** The text for an item that the tab key puts into the field. Without it, the key does nothing special. */
    complete?: (item: Item) => string
    /** Whether an item only leads to others, so that choosing it does what the tab key does. */
    isStep?: (item: Item) => boolean
    close: () => void
    /** Next to the field. */
    beside?: JSX.Element
    /** Between the field and the list. */
    above?: JSX.Element
    /** Below the list. */
    below?: JSX.Element
    children: (item: Item) => JSX.Element
}

/** A list over the page, with a field that filters it. */
export function Picker<Item>(props: Props<Item>) {
    let dialog!: HTMLDialogElement
    let field!: HTMLInputElement
    const [selected, setSelected] = createSignal(0)
    /** What happens to the selected item when the list is that of the text in the field. */
    const [wanted, setWanted] = createSignal<{ run: (item: Item) => void }>()
    /** The one to which the user has gone. It stays selected when the list changes by itself. */
    let kept: string | undefined
    createEffect(
        on(
            () => props.items,
            (items = []) => setSelected(Math.max(0, kept === undefined ? 0 : items.findIndex((item) => props.id(item) === kept))),
        ),
    )
    const type = (text: string) => {
        kept = undefined
        setSelected(0)
        props.type(text)
    }
    const select = (index: number) => {
        kept = props.items?.[index] && props.id(props.items[index])
        setSelected(index)
    }

    onMount(() => {
        leaveField()
        dialog.showModal()
    })
    // This also gives the focus back.
    onCleanup(() => dialog.close())
    // The list can still be that of an earlier text when enter is pressed.
    createEffect(() => {
        const now = wanted()
        if (!now || props.isLoading) return
        setWanted(undefined)
        const item = props.items?.[selected()]
        if (item !== undefined) now.run(item)
    })
    const complete = () => {
        const { value } = field
        const run = (item: Item) => {
            const text = props.complete?.(item)
            // The user can have typed more in the meantime.
            if (text === undefined || text === value || field.value !== value) return
            field.value = text
            type(text)
        }
        return { run }
    }
    const choose = (isElsewhere: boolean) => {
        const { run } = complete()
        setWanted({ run: (item) => (props.isStep?.(item) ? run(item) : props.choose(item, isElsewhere)) })
    }

    const press = (event: MouseEvent, index: number) => {
        // A button in the row has its own action.
        if ((event.target as Element).closest("button")) return
        select(index)
        choose(holdsMod(event) || event.button === 1)
    }
    const move = (event: KeyboardEvent) => {
        const count = props.items?.length ?? 0
        const step = { ArrowDown: 1, ArrowUp: -1 }[event.key]
        if (step && count > 0) select((selected() + step + count) % count)
        else if (event.key === "Enter" && !event.isComposing && !event.repeat) choose(holdsMod(event))
        else if (event.key === "Tab" && !event.shiftKey && !event.isComposing && props.complete) setWanted(complete())
        else return
        event.preventDefault()
    }
    return (
        // biome-ignore lint/a11y/useKeyWithClickEvents: esc closes it too
        <dialog
            class="picker"
            ref={dialog}
            onCancel={props.close}
            onClick={(event) => (event.target === dialog ? props.close() : field.focus())}
        >
            <div class="line">
                <input
                    ref={field}
                    role="combobox"
                    aria-label={props.label}
                    aria-expanded="true"
                    aria-controls="choices"
                    aria-activedescendant={`choice-${selected()}`}
                    placeholder={props.placeholder}
                    spellcheck={false}
                    onInput={(event) => type(event.currentTarget.value)}
                    onKeyDown={move}
                />
                {props.beside}
            </div>
            {props.above}
            <Show when={props.items?.length} fallback={<p class="note">{props.items && props.empty}</p>}>
                <div id="choices" role="listbox">
                    <For each={props.items}>
                        {(item, index) => (
                            // biome-ignore lint/a11y/useKeyWithClickEvents: the field has the focus and its keys
                            <div
                                id={`choice-${index()}`}
                                class="row"
                                role="option"
                                tabIndex={-1}
                                aria-selected={index() === selected()}
                                ref={(row) => createEffect(() => index() === selected() && row.scrollIntoView({ block: "nearest" }))}
                                onClick={(event) => press(event, index())}
                                onAuxClick={(event) => event.button === 1 && press(event, index())}
                            >
                                {props.children(item)}
                            </div>
                        )}
                    </For>
                </div>
            </Show>
            {props.below}
        </dialog>
    )
}
