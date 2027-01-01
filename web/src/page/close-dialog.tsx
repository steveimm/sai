import { forgetDraft, setClosing } from "../editor/unsaved.ts"
import { showText } from "../media/media.ts"
import { Dialog } from "../parts/dialog.tsx"
import { nameIn } from "../paths.ts"
import { closeTab, selectTab, type Tab } from "./tabs.ts"

/** Asks what becomes of unsaved text before its last tab is closed. */
export default function CloseDialog(props: { tab: Tab; group: number }) {
    const save = async () => {
        const { tab, group } = props
        setClosing(undefined)
        const { documentAt } = await import("../editor/documents.ts")
        if (await documentAt(tab.path).save()) return closeTab(tab, group)
        // Its text says why.
        selectTab(tab, group)
        showText(tab)
    }
    const drop = () => {
        const { tab, group } = props
        setClosing(undefined)
        forgetDraft(tab.path)
        closeTab(tab, group)
    }
    return (
        <Dialog
            question={`Save "${nameIn(props.tab.path)}" before it is closed?`}
            choices={[
                { name: "Save", run: save },
                { name: "Do not save", run: drop },
            ]}
            cancel={() => setClosing(undefined)}
        />
    )
}
