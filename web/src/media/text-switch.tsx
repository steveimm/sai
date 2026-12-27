import Code from "lucide-solid/icons/code"
import Image from "lucide-solid/icons/image"
import { createEffect, on } from "solid-js"
import type { Tab } from "../page/tabs.ts"
import { Button } from "../parts/button.tsx"
import { setText, showsMedia } from "./media.ts"

/** Switches between a drawing and its text. */
export default function TextSwitch(props: { tab: Tab }) {
    const isPicture = () => showsMedia(props.tab)
    // Unsaved text from before a reload stays in view when it is saved.
    createEffect(
        on(
            () => props.tab.path,
            () => setText(props.tab, !isPicture()),
        ),
    )
    return (
        <Button
            name={isPicture() ? "Show the text" : "Show the picture"}
            icon={isPicture() ? Code : Image}
            size={14}
            press={() => setText(props.tab, isPicture())}
        />
    )
}
