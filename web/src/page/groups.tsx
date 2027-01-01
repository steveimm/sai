import { createMemo, For, Show } from "solid-js"
import type { Attempt } from "../parts/attempt.ts"
import { ShareBorder } from "./border.tsx"
import { GroupView } from "./group.tsx"
import { isCode } from "./panes.ts"
import { grid, groups, setShare } from "./tabs.ts"

/** Where a border is. Both sides keep the smallest size of style.css, which is half of the middle when there is no room for both. */
const cut = (share: number, isBelow: boolean) => {
    const min = `var(--min-group-${isBelow ? "height" : "width"})`
    return `clamp(${min}, ${share}%, 100% - ${min})`
}

/** The start and the end of one of two neighbors, or of one that is alone, each from its own side. */
function rangeOf(index: number, count: number, border: string): [string, string] {
    return [index > 0 ? `calc(${border} + 1px)` : "0px", index < count - 1 ? `calc(100% - ${border})` : "0px"]
}

/**
 * The groups of the middle and the borders between them.
 * They lie next to each other in the page and get their place from a style, because an element that moves in the page forgets its scroll position.
 */
export function Groups(props: { attempt: Attempt }) {
    const insetOf = ([left, right]: [string, string], [top, bottom]: [string, string]) => `${top} ${right} ${bottom} ${left}`
    /** What is from `outer` across the parts, and from `inner` in one of them. */
    const areaOf = (outer: [string, string], inner: [string, string]) =>
        grid().isSideBySide ? insetOf(outer, inner) : insetOf(inner, outer)
    const partRange = (index: number) => {
        const { isSideBySide, parts, share } = grid()
        return rangeOf(index, parts.length, cut(share, !isSideBySide))
    }
    const areas = createMemo(() => {
        const { isSideBySide, parts } = grid()
        const found = parts.flatMap(({ groups, share }, part) =>
            groups.map(({ id }, index) => {
                const inner = rangeOf(index, groups.length, cut(share, isSideBySide))
                return [id, areaOf(partRange(part), inner)] as const
            }),
        )
        return new Map(found)
    })
    // In the order in which they were made, a group that comes or goes moves no other one.
    const ids = () =>
        groups()
            .map(({ id }) => id)
            .sort((one, other) => one - other)
    const ends = (at: string): [string, string] => [at, "auto"]
    return (
        <div class="groups" hidden={!isCode()}>
            <For each={ids()}>{(id) => <GroupView id={id} area={areas().get(id) ?? "0"} attempt={props.attempt} />}</For>
            <Show when={grid().parts.length > 1}>
                <ShareBorder
                    isBelow={!grid().isSideBySide}
                    share={grid().share}
                    area={areaOf(ends(cut(grid().share, !grid().isSideBySide)), ["0px", "0px"])}
                    setShare={(share) => setShare(share)}
                />
            </Show>
            <For each={[0, 1]}>
                {(part) => (
                    <Show when={grid().parts[part]?.groups.length === 2 && grid().parts[part]}>
                        {(now) => (
                            <ShareBorder
                                isBelow={grid().isSideBySide}
                                share={now().share}
                                area={areaOf(partRange(part), ends(cut(now().share, grid().isSideBySide)))}
                                setShare={(share) => setShare(share, part)}
                            />
                        )}
                    </Show>
                )}
            </For>
        </div>
    )
}
