import { createEffect, createRoot, createSignal } from "solid-js"
import { oneOf, remembered } from "./remembered.ts"

const THEMES = ["system", "light", "dark"] as const

const [theme, setTheme] = remembered<(typeof THEMES)[number]>("theme", "system", oneOf(...THEMES))

export { theme }

const system = matchMedia("(prefers-color-scheme: dark)")
const [isSystemDark, setSystemDark] = createSignal(system.matches)
system.addEventListener("change", () => setSystemDark(system.matches))

export const isDark = () => (theme() === "system" ? isSystemDark() : theme() === "dark")

export function switchTheme() {
    setTheme(THEMES[(THEMES.indexOf(theme()) + 1) % THEMES.length])
}

// All colors of style.css depend on this property.
createRoot(() =>
    createEffect(() => {
        document.documentElement.style.colorScheme = theme() === "system" ? "" : theme()
    }),
)
