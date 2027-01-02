import type { Attempt } from "../parts/attempt.ts"
import { copyItems } from "../parts/copy.ts"
import { openMenu } from "../parts/menu.ts"
import { addToSai } from "../terminal/sai.tsx"
import type { Tab } from "./tabs.ts"

/** The menu of a right click on a tab. */
export function openTabMenu({ clientX, clientY }: MouseEvent, { path }: Tab, attempt: Attempt) {
    openMenu({ x: clientX, y: clientY }, [{ name: "Add to sai", run: () => addToSai([path]) }, ...copyItems([path], attempt)])
}
