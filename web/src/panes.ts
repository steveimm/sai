import { createSignal } from "solid-js"
import { oneOf, remembered } from "./remembered.ts"

export type View = "files" | "search" | "changes" | "languages"
export type Pane = "left" | "bottom" | "sai"

const [mode, setMode] = remembered<"code" | "chat">("mode", "code", oneOf("code", "chat"))
const [view, setView] = remembered<View>("view", "files", oneOf("files", "search", "changes", "languages"))
const [isLeftOpen, setLeftOpen] = remembered("left", true, oneOf(true, false))
const [isSaiOpen, setSaiOpen] = remembered("sai", true, oneOf(true, false))
const [isBottomOpen, setBottomOpen] = remembered("bottom", false, oneOf(true, false))
/** The widths of the panes at the sides and the height of the one at the bottom, in pixels. */
const [sizes, setSizes] = remembered<Record<Pane, number>>(
    "sizes",
    { left: 240, bottom: 200, sai: Math.round(globalThis.innerWidth / 3) },
    (stored) => [stored?.left, stored?.bottom, stored?.sai].every(Number.isFinite),
)
/** The view that the user has asked for, until it has taken the focus. */
const [wanted, setWanted] = createSignal<View>()
/** The file that the tree has to show, or the folder that the user wants to see there, until its row is there. */
const [sought, setSought] = createSignal<{ path: string; isFolder: boolean }>()
/** Whether the user is opening a file by its name. */
const [showsNames, setShowsNames] = createSignal(false)
const [showsBranches, setShowsBranches] = createSignal(false)
const [showsFolders, setShowsFolders] = createSignal(false)
/** Whether sai has rung the bell and nobody has looked at it since. */
const [hasRung, setHasRung] = createSignal(false)

export {
    hasRung,
    mode,
    setBottomOpen,
    setHasRung,
    setMode,
    setShowsBranches,
    setShowsFolders,
    setShowsNames,
    setSought,
    setWanted,
    showsBranches,
    showsFolders,
    showsNames,
    sizes,
    sought,
    view,
    wanted,
}

export const isCode = () => mode() === "code"
export const showsLeft = () => isCode() && isLeftOpen()
export const showsBottom = () => isCode() && isBottomOpen()
export const showsSai = () => !isCode() || isSaiOpen()
export const showsView = (name: View) => showsLeft() && view() === name

function openView(name: View) {
    setMode("code")
    setView(name)
    setLeftOpen(true)
}

export function showView(name: View) {
    openView(name)
    setWanted(name)
}

export function showFolder(path: string) {
    openView("files")
    setSought({ path, isFolder: true })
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

export function switchBottom() {
    if (isCode()) setBottomOpen(!isBottomOpen())
}

export function setSize(pane: Pane, size: number) {
    setSizes({ ...sizes(), [pane]: Math.round(size) })
}
