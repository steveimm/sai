import { createSignal } from "solid-js"
import { oneOf, remembered } from "./remembered.ts"

export type View = "files" | "search" | "changes" | "languages"
export type Pane = "left" | "sai"

const [mode, setMode] = remembered<"code" | "chat">("mode", "code", oneOf("code", "chat"))
const [view, setView] = remembered<View>("view", "files", oneOf("files", "search", "changes", "languages"))
const [isLeftOpen, setLeftOpen] = remembered("left", true, oneOf(true, false))
const [isSaiOpen, setSaiOpen] = remembered("sai", true, oneOf(true, false))
/** In pixels. */
const [widths, setWidths] = remembered(
    "widths",
    { left: 240, sai: Math.round(globalThis.innerWidth / 3) },
    (stored) => Number.isFinite(stored?.left) && Number.isFinite(stored?.sai),
)
/** The view that the user has asked for, until it has taken the focus. */
const [wanted, setWanted] = createSignal<View>()
/** Whether the user is opening a file by its name. */
const [showsNames, setShowsNames] = createSignal(false)
const [showsBranches, setShowsBranches] = createSignal(false)
/** Whether sai has rung the bell and nobody has looked at it since. */
const [hasRung, setHasRung] = createSignal(false)

export { hasRung, mode, setHasRung, setShowsBranches, setShowsNames, setWanted, showsBranches, showsNames, view, wanted, widths }

export const isCode = () => mode() === "code"
export const showsLeft = () => isCode() && isLeftOpen()
export const showsSai = () => !isCode() || isSaiOpen()
export const showsView = (name: View) => showsLeft() && view() === name

export function showView(name: View) {
    setMode("code")
    setView(name)
    setLeftOpen(true)
    setWanted(name)
}

/** What a click on its icon does. The icon of the view on screen closes the pane. */
export function switchView(name: View) {
    if (showsView(name)) setLeftOpen(false)
    else showView(name)
}

export function switchLeft() {
    if (isCode()) setLeftOpen(!isLeftOpen())
}

export const showMiddle = () => setMode("code")
export const showSai = () => setSaiOpen(true)

export function switchSai() {
    if (isCode()) setSaiOpen(!isSaiOpen())
}

export function switchMode() {
    setMode(isCode() ? "chat" : "code")
}

export function setWidth(pane: Pane, width: number) {
    setWidths({ ...widths(), [pane]: Math.round(width) })
}
