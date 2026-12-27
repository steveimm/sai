import Code from "lucide-solid/icons/code"
import Image from "lucide-solid/icons/image"
import { Button } from "./button.tsx"
import { showsMedia, switchText } from "./media.ts"
import type { Tab } from "./tabs.ts"

/** Switches between a drawing and its text. */
export default function TextSwitch(props: { tab: Tab }) {
    const isPicture = () => showsMedia(props.tab)
    return (
        <Button
            name={isPicture() ? "Show the text" : "Show the picture"}
            icon={isPicture() ? Code : Image}
            size={14}
            press={() => switchText(props.tab)}
        />
    )
}
