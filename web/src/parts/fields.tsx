import CaseSensitive from "lucide-solid/icons/case-sensitive"
import Regex from "lucide-solid/icons/regex"
import WholeWord from "lucide-solid/icons/whole-word"
import { type JSX, Show } from "solid-js"
import type { Query } from "../types/Query.ts"
import { Button } from "./button.tsx"

interface Props {
    query: Query
    setQuery: (query: Query) => void
    replacement: string
    setReplacement: (text: string) => void
    /** Whether the text can only be read. */
    isReadOnly?: boolean
    /** The buttons next to the first field. */
    children?: JSX.Element
    /** Those next to the second one. */
    replaceButtons: JSX.Element
    /** More fields below these. */
    more?: JSX.Element
    onReady: (field: HTMLInputElement) => void
    /** Why nothing can be found. */
    problem?: string
    /** Gets every key, and whether it was pressed in the field for the replacement. */
    press: (event: KeyboardEvent, isReplacement: boolean) => void
}

/** The same switches for a search and for adding another selection. */
export function Options(props: Pick<Props, "query" | "setQuery">) {
    const change = (part: Partial<Query>) => props.setQuery({ ...props.query, ...part })
    const option = (name: "isCaseSensitive" | "isWholeWord" | "isRegex", title: string, icon: typeof Regex) => (
        <Button name={title} icon={icon} size={16} isPressed={props.query[name]} press={() => change({ [name]: !props.query[name] })} />
    )
    return (
        <>
            {option("isCaseSensitive", "Match case", CaseSensitive)}
            {option("isWholeWord", "Whole word", WholeWord)}
            {option("isRegex", "Regular expression", Regex)}
        </>
    )
}

/** What to search for and to replace it with, for the project and for one file. */
export function Fields(props: Props) {
    const change = (part: Partial<Query>) => props.setQuery({ ...props.query, ...part })
    let replacement: HTMLInputElement | undefined
    return (
        // biome-ignore lint/a11y/noStaticElementInteractions: its fields and buttons have the focus
        <div class="fields" onKeyDown={(event) => props.press(event, event.target === replacement)}>
            <div class="line">
                <div class="field">
                    <input
                        ref={props.onReady}
                        aria-label="Search"
                        placeholder="Search"
                        spellcheck={false}
                        value={props.query.text}
                        onInput={(event) => change({ text: event.currentTarget.value })}
                    />
                    <Options query={props.query} setQuery={props.setQuery} />
                </div>
                {props.children}
            </div>
            <Show when={!props.isReadOnly}>
                <div class="line">
                    <div class="field">
                        <input
                            ref={replacement}
                            aria-label="Replace"
                            placeholder="Replace"
                            spellcheck={false}
                            value={props.replacement}
                            onInput={(event) => props.setReplacement(event.currentTarget.value)}
                        />
                    </div>
                    {props.replaceButtons}
                </div>
            </Show>
            {props.more}
            <Show when={props.problem}>
                <span class="invalid">✗ {props.problem}</span>
            </Show>
        </div>
    )
}
