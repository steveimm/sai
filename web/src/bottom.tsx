import X from "lucide-solid/icons/x"
import { Show } from "solid-js"
import { Dynamic } from "solid-js/web"
import { Border } from "./border.tsx"
import { Button } from "./button.tsx"
import { actions } from "./keys.ts"
import { below, places } from "./languages.ts"
import { setBottomOpen, showsBottom } from "./panes.ts"

/** The pane below the editor: the errors and warnings of the project, or the places of a name. */
export function Bottom() {
    const close = () => {
        setBottomOpen(false)
        import("./jumps.ts").then(({ shownView }) => shownView()?.focus())
    }
    return (
        <>
            <Border pane="bottom" isShown={showsBottom()} />
            <Show when={showsBottom()}>
                {/* biome-ignore lint/a11y/noStaticElementInteractions: the buttons in it have the focus */}
                <div class="bottom" onKeyDown={(event) => event.key === "Escape" && close()}>
                    <div class="title">
                        <span class="one-line">{places()?.title ?? "Errors and warnings"}</span>
                        <Button name="Close" shortcut={actions.bottom.keys[0]} icon={X} size={14} press={close} />
                    </div>
                    <Dynamic component={below()?.List} />
                </div>
            </Show>
        </>
    )
}
