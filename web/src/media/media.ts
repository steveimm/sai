import { createSignal } from "solid-js"
import { unsaved } from "../editor/unsaved.ts"
import type { Tab } from "../page/tabs.ts"

/** The files that the browser shows itself, by their ending, and the type that it needs to know.
 * It takes the videos of Apple as MP4, and shows a PDF in its own viewer. */
const TYPES = new Map(
    Object.entries({
        png: "image/png",
        jpg: "image/jpeg",
        jpeg: "image/jpeg",
        gif: "image/gif",
        webp: "image/webp",
        avif: "image/avif",
        bmp: "image/bmp",
        ico: "image/x-icon",
        svg: "image/svg+xml",
        pdf: "application/pdf",
        mp4: "video/mp4",
        m4v: "video/mp4",
        mov: "video/mp4",
        webm: "video/webm",
        ogv: "video/ogg",
        mkv: "video/x-matroska",
        mp3: "audio/mpeg",
        wav: "audio/wav",
        ogg: "audio/ogg",
        oga: "audio/ogg",
        opus: "audio/ogg",
        flac: "audio/flac",
        m4a: "audio/mp4",
        aac: "audio/aac",
    }),
)

export const typeOf = (path: string): string | undefined => TYPES.get(/\.(\w+)$/.exec(path)?.[1].toLowerCase() ?? "")

/** Whether the browser shows a file in its own PDF viewer. */
export const isPdf = (path: string) => typeOf(path) === "application/pdf"

/** Whether a file is a text as well. */
export const isTextToo = (path: string) => typeOf(path) === "image/svg+xml"

/** Which of those the user has switched to their text, or back. */
const [asText, setAsText] = createSignal<ReadonlyMap<string, boolean>>(new Map())

/** Whether a tab shows the picture, the video, the sound or the PDF itself. Unsaved text stays in view after a reload. */
export function showsMedia({ path }: Tab): boolean {
    if (isTextToo(path)) return !(asText().get(path) ?? unsaved().has(path))
    return typeOf(path) !== undefined
}

export const setText = ({ path }: Tab, isText: boolean) => setAsText(new Map(asText()).set(path, isText))

/** Shows the text of a drawing, because what is said about it is above the text. */
export const showText = (tab: Tab) => isTextToo(tab.path) && setText(tab, true)
