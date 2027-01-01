import { createMemo, createSignal, For, onCleanup, onMount, Show } from "solid-js"
import { actions, deleteKey, isMac, mod } from "./keys.ts"
import { setShowsShortcuts } from "./panes.ts"
import { hasWords } from "./words.ts"

/** What it does, and its keys. */
type Shortcut = [string, string]

const keyOf = (name: keyof typeof actions) => actions[name].keys[0].replace("arrowleft", "←").replace("arrowright", "→").replace("_", "-")
const both = (one: keyof typeof actions, other: keyof typeof actions) => `${keyOf(one)}, ${keyOf(other)}`

const GROUPS: { name: string; shortcuts: Shortcut[] }[] = [
    {
        name: "Page",
        shortcuts: [
            ["Code, Chat, Terminal", `${keyOf("codeMode")}, ${keyOf("chatMode")}, ${keyOf("terminalMode")}`],
            ["Files", keyOf("files")],
            ["Search", keyOf("search")],
            ["Changes", keyOf("changes")],
            ["Languages", keyOf("languages")],
            ["Open a file by its name", keyOf("names")],
            ["Add the selected lines to sai", keyOf("mention")],
            ["Terminal, and back", keyOf("terminal")],
            ["Left pane", keyOf("left")],
            ["Bottom pane", keyOf("bottom")],
            ["sai", keyOf("sai")],
            ["Save", keyOf("save")],
            ["Close the tab", keyOf("close")],
            ["Back, forward", both("back", "forward")],
            ["Next, previous change", both("nextChange", "previousChange")],
            ["Commit", `${mod}+enter`],
        ],
    },
    {
        name: "Tree",
        shortcuts: [
            ["Open, close a folder", "→, ←"],
            ["Rename", "f2"],
            ["Delete", deleteKey],
        ],
    },
    {
        name: "sai and terminals",
        shortcuts: [
            ["Copy, paste in a terminal", `${isMac ? "cmd" : "ctrl+shift"}+c, v`],
            ["Open a path", `${mod}+click`],
        ],
    },
    {
        name: "Editor",
        shortcuts: [
            ["Search and replace", `${mod}+f`],
            ["Next, previous match", "f3, shift+f3"],
            ["Go to a line", `${mod}+alt+g`],
            ["Word wrap", keyOf("wrap")],
            ["Cursor above, below", `${isMac ? "cmd" : "shift"}+alt+↑, ↓`],
            ["Another cursor", "alt+click"],
            ["Also select the same text", `${mod}+d`],
            ["Move lines", "alt+↑, ↓"],
            ["Copy lines", `${isMac ? "shift" : "ctrl+shift"}+alt+↑, ↓`],
            ["Comment", `${mod}+/`],
            ["Undo, redo", isMac ? "cmd+z, cmd+shift+z" : "ctrl+z, ctrl+y"],
        ],
    },
    {
        name: "Code",
        shortcuts: [
            ["Definition", `f12, ${mod}+click`],
            ["References", "shift+f12"],
            ["Rename", "f2"],
            ["Fixes", `${mod}+.`],
            ["Next, previous error", "f8, shift+f8"],
            ["Completions", "ctrl+space"],
            ["Parameters of a call", `${mod}+shift+space`],
        ],
    },
]

/** Every shortcut, over the page. Like the other lists, it closes when one of the page is pressed. */
export default function Shortcuts() {
    let dialog!: HTMLDialogElement
    let field!: HTMLInputElement
    const [typed, setTyped] = createSignal("")
    const groups = createMemo(() =>
        GROUPS.map(({ name, shortcuts }) => ({ name, shortcuts: shortcuts.filter(([action]) => hasWords(action, typed())) })).filter(
            ({ shortcuts }) => shortcuts.length > 0,
        ),
    )
    onMount(() => dialog.showModal())
    // This also gives the focus back.
    onCleanup(() => dialog.close())
    const close = () => setShowsShortcuts(false)
    return (
        // biome-ignore lint/a11y/useKeyWithClickEvents: esc closes it too
        <dialog
            class="picker shortcuts"
            ref={dialog}
            onCancel={close}
            onClick={(event) => (event.target === dialog ? close() : field.focus())}
        >
            <div class="line">
                <input
                    ref={field}
                    aria-label="Search the shortcuts"
                    placeholder="Action"
                    spellcheck={false}
                    onInput={(event) => setTyped(event.currentTarget.value)}
                />
            </div>
            <Show when={groups().length > 0} fallback={<p class="note">No shortcuts</p>}>
                <div class="groups">
                    <div>
                        <For each={groups()}>
                            {({ name, shortcuts }) => (
                                <section>
                                    <b>{name}</b>
                                    <For each={shortcuts}>
                                        {([action, keys]) => (
                                            <div class="line">
                                                <span>{action}</span>
                                                <span class="keys">{keys}</span>
                                            </div>
                                        )}
                                    </For>
                                </section>
                            )}
                        </For>
                    </div>
                </div>
            </Show>
        </dialog>
    )
}
