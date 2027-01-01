import { createSignal } from "solid-js"
import { oneOf, remembered } from "../remembered.ts"
import { isPhone } from "./phone.ts"

export type View = "files" | "search" | "changes" | "languages"
export type Pane = "left" | "bottom" | "sai"
/** What a border can resize. */
export type Part = Pane | "commits" | "before"

type Mode = "code" | "chat" | "terminal"

const [wideMode, setWideMode] = remembered<Mode>("mode", "code", oneOf("code", "chat", "terminal"))
/** A phone has one of its own, so that of a wide page comes back with the room for it. */
const [phoneMode, setPhoneMode] = remembered<Mode>("phone-mode", "chat", oneOf("chat", "terminal"))
const mode = () => (isPhone() ? phoneMode() : wideMode())
function setMode(mode: Mode) {
    if (!isPhone()) setWideMode(mode)
    // There is no Code on a phone, and sai is what matters most there.
    else setPhoneMode(mode === "code" ? "chat" : mode)
}
const [view, setView] = remembered<View>("view", "files", oneOf("files", "search", "changes", "languages"))
const [isLeftOpen, setLeftOpen] = remembered("left", true, oneOf(true, false))
const [isSaiOpen, setSaiOpen] = remembered("sai", true, oneOf(true, false))
const [isBottomOpen, setBottomOpen] = remembered("bottom", false, oneOf(true, false))
/** The width of the left pane and the height of the one at the bottom, in pixels. */
const [lengths, setLengths] = remembered<Record<"left" | "bottom", number>>("sizes", { left: 240, bottom: 200 }, (stored) =>
    [stored?.left, stored?.bottom].every(Number.isFinite),
)
/** The height of the commits below the changes, in pixels. */
const [commits, setCommits] = remembered<number>("commits", 320, Number.isFinite)
const isPercent = (stored: unknown) => typeof stored === "number" && stored > 0 && stored <= 100
/** The width of sai in percent of the window, so that both the text and sai get narrower with it. */
const [share, setShare] = remembered<number>("share", 33, isPercent)
/** The width of the text before a change in percent of both columns of a diff. */
const [before, setBefore] = remembered<number>("before", 50, isPercent)
/** The view that the user has asked for, until it has taken the focus or the user has gone elsewhere. */
const [wanted, setWanted] = createSignal<View>()
/** The file that the tree has to show, until its row is there. */
const [sought, setSought] = createSignal<string>()
/** The part of the path above the text of a group next to which a list is open, and how far it is from the left. */
const [around, setAround] = createSignal<{ group: number; path: string; left: number }>()
/** Whether the user is opening a file by its name. */
const [showsNames, setShowsNames] = createSignal(false)
const [showsBranches, setShowsBranches] = createSignal(false)
const [showsFolders, setShowsFolders] = createSignal(false)
const [showsAgents, setShowsAgents] = createSignal(false)
const [showsShortcuts, setShowsShortcuts] = createSignal(false)
/** Whether sai has rung the bell and nobody has looked at it since. */
const [hasRung, setHasRung] = createSignal(false)

export {
    around,
    hasRung,
    mode,
    setAround,
    setBottomOpen,
    setHasRung,
    setMode,
    setShowsAgents,
    setShowsBranches,
    setShowsFolders,
    setShowsNames,
    setShowsShortcuts,
    setSought,
    setWanted,
    showsAgents,
    showsBranches,
    showsFolders,
    showsNames,
    showsShortcuts,
    sought,
    view,
    wanted,
}

export const isCode = () => mode() === "code"
export const isTerminal = () => mode() === "terminal"
export const showsLeft = () => isCode() && isLeftOpen()
export const showsBottom = () => isCode() && isBottomOpen()
export const showsShell = () => isTerminal() || showsBottom()
export const showsSai = () => (isCode() ? isSaiOpen() : mode() === "chat")
export const showsView = (name: View) => showsLeft() && view() === name

function openView(name: View) {
    setMode("code")
    setView(name)
    setLeftOpen(true)
}

/** The text that was selected in an editor when the user asked for the search, when it is a part of one line. */
export let searched = ""

/** The key for the search takes the selected text, and its icon keeps what was searched before. */
export function showView(name: View, isByKey = true) {
    const text = isByKey && document.activeElement?.closest(".cm-content") ? String(getSelection()) : ""
    searched = text.includes("\n") ? "" : text
    openView(name)
    setWanted(name)
}

/** What a click on its icon does. The icon of the view on screen closes the pane. */
export function switchView(name: View) {
    if (showsView(name)) setLeftOpen(false)
    else showView(name, false)
}

export function switchLeft() {
    if (isCode()) setLeftOpen(!isLeftOpen())
}

export const showMiddle = () => setMode("code")
export function showSai() {
    if (isTerminal()) setMode("chat")
    else setSaiOpen(true)
}

export function switchSai() {
    if (isCode()) setSaiOpen(!isSaiOpen())
}

export function switchBottom() {
    if (isCode()) setBottomOpen(!isBottomOpen())
}

export const sizes = (): Record<Part, number> => ({ ...lengths(), sai: share(), commits: commits(), before: before() })

export const percentOf = (size: number, whole: number) => Math.round((size / whole) * 10_000) / 100

/**
 * Takes sizes in pixels: that of the pane, and that of it with its neighbor.
 * A size that it already holds is not stored again, because a drag names it again and again.
 */
export function setSize(pane: Part, size: number, both: number) {
    if (pane === "sai") {
        const percent = percentOf(size, innerWidth)
        if (share() !== percent) setShare(percent)
    } else if (pane === "before") {
        const percent = percentOf(size, both)
        if (before() !== percent) setBefore(percent)
    } else if (pane === "commits") {
        const height = Math.round(size)
        if (commits() !== height) setCommits(height)
    } else {
        const length = Math.round(size)
        if (lengths()[pane] !== length) setLengths({ ...lengths(), [pane]: length })
    }
}
