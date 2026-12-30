import { closeSearchPanel, findNext, findPrevious, replaceAll, replaceNext, selectMatches } from "@codemirror/search"
import type { EditorView } from "@codemirror/view"
import ArrowDown from "lucide-solid/icons/arrow-down"
import ArrowUp from "lucide-solid/icons/arrow-up"
import ListChecks from "lucide-solid/icons/list-checks"
import Replace from "lucide-solid/icons/replace"
import ReplaceAll from "lucide-solid/icons/replace-all"
import X from "lucide-solid/icons/x"
import { Button } from "../parts/button.tsx"

/** The input needs the focus before the buttons have loaded. */
export default function Actions({ view, replace }: { view: EditorView; replace?: boolean }) {
    const button = (name: string, icon: typeof X, run: (view: EditorView) => boolean, shortcut?: string) => (
        <Button name={name} icon={icon} size={16} shortcut={shortcut} press={() => run(view)} />
    )

    const selectAll = () => {
        view.focus()
        return selectMatches(view)
    }

    return replace ? (
        <>
            {button("Replace", Replace, replaceNext, "enter")}
            {button("Replace all", ReplaceAll, replaceAll)}
        </>
    ) : (
        <>
            {button("Previous", ArrowUp, findPrevious, "shift+enter")}
            {button("Next", ArrowDown, findNext, "enter")}
            {button("Select all", ListChecks, selectAll)}
            {button("Close", X, closeSearchPanel, "esc")}
        </>
    )
}
