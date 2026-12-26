import { type Language, LanguageDescription } from "@codemirror/language"
import { languages } from "@codemirror/language-data"
import DOMPurify from "dompurify"

/** What Markdown makes. Everything else in a text of the server is HTML of a library, of which only the text stays. */
const TAGS = "a blockquote br code del em h1 h2 h3 h4 h5 h6 hr li ol p pre span strong table tbody td th thead tr ul".split(" ")
const WANTED = { ALLOWED_TAGS: TAGS, ALLOWED_ATTR: ["class", "href"], ALLOW_DATA_ATTR: false, ALLOW_ARIA_ATTR: false }

function checkAttributes(element: Element) {
    // CodeMirror gives such classes to colored code. Those of the page could cover it with something else.
    const colors = [...element.classList].filter((name) => name.startsWith("ͼ"))
    if (element.hasAttribute("class")) element.setAttribute("class", colors.join(" "))
    if (!element.hasAttribute("href")) return
    if (/^https?:/.test(element.getAttribute("href") ?? "")) {
        element.setAttribute("target", "_blank")
        element.setAttribute("rel", "noreferrer")
    } else {
        element.removeAttribute("href")
    }
}

/** Cleans what comes from a language server, because it can be a text of any library. */
export function clean(html: string): string {
    DOMPurify.removeAllHooks()
    DOMPurify.addHook("afterSanitizeAttributes", checkAttributes)
    return DOMPurify.sanitize(html, WANTED)
}

/** The language of code in a text. The first time, it is still being loaded and the code stays plain. */
export function highlightLanguage(name: string): Language | null {
    const found = name ? LanguageDescription.matchLanguageName(languages, name) : null
    if (found && !found.support) found.load()
    return found?.support?.language ?? null
}
